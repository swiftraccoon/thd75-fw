// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Follow each real IRQ 30 through its ARM mailbox acknowledgment.
//! `CHIPSIG_CLR` is written in interrupt context. Task 15 subsequently
//! returns ownership with one shared word store and reads a private copy.

use std::{cell::Cell, rc::Rc};

use anyhow::{Context as _, Result, ensure};
use unicorn_engine::{HookType, MemType, RegisterARM as Arm, UcHookId};

use super::{prepare, receive};
use crate::irq::{deliver, deliver_one};
use crate::machine::{Cpu, current, hook, num};
use crate::peer::{CONTROL, INFO, RX, STATE};

const PRIVATE: u64 = 0xc23e_457c;
const SHARED: u64 = 0x8000_0000;
const END: u64 = 0x8001_ffff;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Pending,
    Cleared,
    Copied(u32),
    Read(u32),
}

// The ARM reads the packet in two places, in the IRQ handler and again
// on task 15. Startup also reads INFO. The next handler consults the
// DSP's status word. Any additional shared input needs a DSP handoff.
fn shared_read(cpu: &Cpu<'_>, addr: u64, width: usize, sequence: u8) -> Result<()> {
    let valid = match (addr, width) {
        (0x8000_0080 | 0x8000_0084 | 0x8000_0088 | 0x8000_008c, 4) | (0x8000_0084, 1) => true,
        (0x8000_0085, 1) => matches!(sequence, 2..=8),
        (0x8000_010c | 0x8000_0110 | 0x8000_0114 | 0x8000_0118, 4) => sequence == 0,
        (0x8000_0130, 4) => sequence == 1 && cpu.reg_read(Arm::PC)? == 0xc001_d33c,
        _ => false,
    };
    ensure!(
        valid,
        "unexpected ARM shared read at {addr:#010x} during IRQ 30"
    );
    Ok(())
}

// Restrict the entire shared bank while the ARM runs. Any additional
// guest writes would have to reach the DSP before it can resume.
fn acknowledge(
    cpu: &mut Cpu<'_>,
    mut packet: [u8; 20],
    reader: u64,
    interrupt: impl FnOnce(&mut Cpu<'_>) -> Result<()>,
) -> Result<u32> {
    ensure!(
        cpu.mem_read_as_vec(RX, 20)? == packet,
        "DSP packet changed before IRQ 30"
    );
    // The task zeroes its private slot and copies exactly the advertised
    // payload. Padding bytes in shared RAM may still belong to the DSP.
    packet[0] &= 0x7f;
    let mut private = packet;
    private
        .get_mut(4 + usize::from(packet[3])..)
        .context("oversized DSP payload")?
        .fill(0);
    let phase = Rc::new(Cell::new(Phase::Pending));
    let signal = Rc::clone(&phase);
    let clear = hook(
        cpu,
        HookType::MEM_WRITE,
        0x01c1_4178,
        0x01c1_417b,
        move |cpu, _, addr, width, value| {
            ensure!(
                signal.get() == Phase::Pending
                    && cpu.reg_read(Arm::PC)? == 0xc00b_d2dc
                    && addr == 0x01c1_4178
                    && width == 4
                    && value & 4 != 0,
                "unexpected ARM CHIPSIG clear"
            );
            signal.set(Phase::Cleared);
            Ok(())
        },
    )?;
    let mailbox = Rc::clone(&phase);
    let shared = hook(
        cpu,
        HookType::MEM_READ | HookType::MEM_WRITE,
        SHARED,
        END,
        move |cpu, kind, addr, width, value| {
            if kind == MemType::READ {
                return shared_read(cpu, addr, width, packet[2]);
            }
            let header = u32::try_from(value)?;
            ensure!(
                mailbox.get() == Phase::Cleared
                    && current(cpu)? == 15
                    && cpu.reg_read(Arm::PC)? == 0xc00b_d20c
                    && addr == RX
                    && width == 4
                    && num(cpu, RX, 4)? == header | 0x80
                    && header.to_le_bytes() == packet[..4]
                    && cpu.mem_read_as_vec(PRIVATE, 20)? == private,
                "unexpected ARM shared write at {addr:#010x} during IRQ 30"
            );
            mailbox.set(Phase::Copied(header));
            Ok(())
        },
    )?;
    let copied = Rc::clone(&phase);
    let read = hook(
        cpu,
        HookType::MEM_READ,
        PRIVATE + 4,
        PRIVATE + 4,
        move |cpu, _, addr, width, _| {
            let Phase::Copied(header) = copied.get() else {
                anyhow::bail!("out-of-order ARM DSP payload read");
            };
            ensure!(
                current(cpu)? == 15
                    && cpu.reg_read(Arm::PC)? == reader
                    && width == 1
                    && num(cpu, addr, width)? == u32::from(packet[4]),
                "unexpected task 15 DSP payload read"
            );
            copied.set(Phase::Read(header));
            Ok(())
        },
    )?;
    let outcome = interrupt(cpu);
    for id in [read, shared, clear] {
        cpu.remove_hook(id)?;
    }
    outcome?;
    let Phase::Read(header) = phase.get() else {
        anyhow::bail!("ARM did not consume the DSP packet");
    };
    ensure!(
        cpu.mem_read_as_vec(RX, 20)? == packet,
        "ARM changed DSP packet"
    );
    Ok(header)
}

pub(super) fn startup(
    cpu: &mut Cpu<'_>,
    packet: [u8; 20],
    info: [u8; 16],
    before_irq: impl FnOnce(&mut Cpu<'_>) -> Result<()>,
) -> Result<(u32, Vec<UcHookId>)> {
    let expected = if packet[4] == 0 && info[12] & 0x80 != 0 {
        0
    } else {
        127
    };
    // Only these two channel words are refreshed by the modeled
    // setup transfers before IRQ 30. No ARM command is posted yet.
    let setup = hook(
        cpu,
        HookType::MEM_READ | HookType::MEM_WRITE,
        SHARED,
        END,
        |cpu, kind, address, width, _| {
            let pc = if kind == MemType::READ {
                0xc001_d33c
            } else {
                0xc001_d33e
            };
            ensure!(
                matches!(address, 0x8000_0d30 | 0x8000_1130)
                    && current(cpu)? == 15
                    && cpu.reg_read(Arm::PC)? == pc
                    && width == 4,
                "unexpected ARM shared access before DSP startup"
            );
            Ok(())
        },
    )?;
    let hooks = prepare(cpu, expected)?;
    cpu.remove_hook(setup)?;
    cpu.mem_write(INFO, &info)?;
    cpu.mem_write(RX, &packet)?;
    before_irq(cpu)?;
    let word = acknowledge(cpu, packet, 0xc00d_5896, |cpu| {
        receive(cpu, packet, expected)
    })?;
    Ok((word, hooks))
}

// State 2, before the sixteen samples. Both follow-ups reach distinct
// task 15 handlers. Acknowledgment alone would miss a dropped callback.
pub(super) fn next(cpu: &mut Cpu<'_>, packet: [u8; 20]) -> Result<u32> {
    let reader = match packet[..4] {
        [0x80, 0x90, 1, 1] => 0xc00a_2b62,
        [0x81, 0xa0, 2, 2] => 0xc00d_70ae,
        _ => anyhow::bail!("unexpected DSP follow-up envelope {:02x?}", &packet[..4]),
    };
    let sequence = u32::from(packet[2]);
    ensure!(
        num(cpu, STATE, 2)? == 2
            && num(cpu, RX, 1)? & 0x80 == 0
            && num(cpu, CONTROL + 1, 1)? == sequence
            && num(cpu, CONTROL + 3, 1)? == sequence - 1
            && cpu.get_data().devices.peer.replies == sequence
            && cpu.get_data().devices.peer.samples == 0,
        "ARM not ready for DSP follow-up {sequence}"
    );
    cpu.mem_write(RX, &packet)?;
    let word = acknowledge(cpu, packet, reader, |cpu| deliver(cpu, 30))?;
    ensure!(
        num(cpu, STATE, 2)? == 2
            && num(cpu, CONTROL + 1, 1)? == sequence + 1
            && num(cpu, CONTROL + 3, 1)? == sequence,
        "ARM did not advance DSP sequence {sequence}"
    );
    cpu.get_data_mut().devices.peer.replies = sequence + 1;
    Ok(word)
}

// Task 15 reads the channel number from its private copy. The first
// pair arrives B then A. Both retune pairs arrive A then B. Only the
// ownership word returns to the DSP before the next audio interrupt.
pub(super) fn channel(cpu: &mut Cpu<'_>, packet: [u8; 20]) -> Result<u32> {
    let sequence = u32::from(packet[2]);
    let state = if sequence <= 4 { 4 } else { 6 };
    ensure!(
        matches!(
            packet[..6],
            [0x80, 0x92, 3 | 6 | 8, 2, 1, 3] | [0x80, 0x92, 4 | 5 | 7, 2, 0, 3]
        ) && packet[6..] == [0; 14]
            && num(cpu, STATE, 2)? == state
            && num(cpu, CONTROL + 1, 1)? == sequence
            && num(cpu, CONTROL + 3, 1)? == sequence - 1
            && cpu.get_data().devices.peer.replies == sequence,
        "unexpected DSP channel status or ARM sequence {sequence}"
    );
    let word = acknowledge(cpu, packet, 0xc00d_6f0a, |cpu| deliver_one(cpu, 30))?;
    ensure!(
        num(cpu, STATE, 2)? == state
            && num(cpu, CONTROL + 1, 1)? == sequence + 1
            && num(cpu, CONTROL + 3, 1)? == sequence,
        "ARM did not consume DSP channel status {sequence}"
    );
    cpu.get_data_mut().devices.peer.replies = sequence + 1;
    Ok(word)
}

#[cfg(test)]
mod tests {
    use std::{env, path::PathBuf};

    use super::*;
    use crate::peer::{STARTUP_PACKET, finish_exchange};
    use crate::{Images, startup as guest};

    fn followups() -> [[u8; 20]; 2] {
        let mut status = [0; 20];
        let mut audio = [0; 20];
        status[..4].copy_from_slice(&[0x80, 0x90, 1, 1]);
        audio[..4].copy_from_slice(&[0x81, 0xa0, 2, 2]);
        [status, audio]
    }

    #[test]
    #[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
    fn dsp_acks_keep_the_header_and_reject_replays() -> Result<(), Box<dyn std::error::Error>> {
        let dir = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
        let images = Images::load(&dir, boot.as_deref())?;
        let (mut cpu, _guard) = guest::waiting_for_dsp(&images, guest::defaults(&images)?)?;
        // Test the ARM independently of the DSP interpreter. The erased
        // AMBE status leaves the ready flag clear on this path.
        let mut info = [0; 16];
        info[12] = 1;
        let (word, hooks) = startup(&mut cpu, STARTUP_PACKET, info, |_| Ok(()))?;
        assert_eq!(word, 0x0100_8000);
        assert_eq!(num(&cpu, CONTROL, 4)?, 0x00ff_0100);
        let [mut status, audio] = followups();
        // Only one payload byte belongs in the private status copy.
        status[5..].fill(0xa5);
        let mut bad = status;
        bad[3] = 2;
        for wrong in [audio, bad] {
            assert!(next(&mut cpu, wrong).is_err(), "accepted wrong follow-up");
            assert_eq!(num(&cpu, RX, 4)?, word);
        }
        assert_eq!(next(&mut cpu, status)?, 0x0101_9000);
        assert_eq!(num(&cpu, CONTROL, 4)?, 0x01ff_0200);
        assert!(
            next(&mut cpu, status).is_err(),
            "accepted replayed sequence"
        );
        assert_eq!(next(&mut cpu, audio)?, 0x0202_a001);
        assert_eq!(num(&cpu, CONTROL, 4)?, 0x02ff_0300);
        assert_eq!(cpu.get_data().devices.irq_counts.get(&30), Some(&3));
        assert_eq!(cpu.get_data().devices.peer.samples, 0);
        finish_exchange(&mut cpu, hooks)?;
        Ok(())
    }
}
