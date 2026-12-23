// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Outbound ARM commands through Home, Monitor and tuning. Each must issue
//! CHIPSIG before the DSP runs. Its IRQ 29 can publish the next command
//! in the same ARM execution window.

mod continuous;
pub use continuous::Receiver;

use std::{cell::Cell, fmt::Write as _, rc::Rc};

use anyhow::{Context as _, Result, ensure};
use unicorn_engine::{HookType, RegisterARM as Arm, UcHookId};

use crate::machine::{Cpu, current, hook, num};
use crate::peer::{STARTUP_COMMANDS, TICK_8, TX, drain_with, monitor_dma, pending, sample_startup};
use crate::{PanelKey, devices, dsp, serial};

const HOME: [u16; 4] = [0x8104, 0x8011, 0x8310, 0x8210];
const RECEIVER: [u16; 17] = [
    0x8108, 0x8300, 0x8500, 0x8510, 0x8511, 0x8300, 0x8012, 0x8300, 0x8400, 0x8410, 0x8411, 0x8501,
    0x8401, 0x8300, 0x8500, 0x8300, 0x8501,
];
const COMMANDS: usize = STARTUP_COMMANDS.len() + TICK_8.len() + HOME.len();

const SIGNAL: u64 = 0x01c1_4174;
const CLEAR: u64 = SIGNAL + 4;
const BANK: usize = 0x2_0000;
const COUNTER: u64 = TX + 0x148;
const MONITOR_A: u64 = TX + 0x479;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Idle,
    Sampled(u32),
    Published(u32),
    Consumed(u32),
}

// The command builder samples the DSP counter *before* setting the
// publication bit. Three DSP messages precede startup commands.
// Another 31 frames run between Monitor and the receiver batch, then
// 41 more before both receivers finish retuning.
// The continuous run can publish a gate command after additional
// audio blocks. Its ARM reads the current service count before each one.
fn observe_counter(cpu: &mut Cpu<'_>, phase: Rc<Cell<Phase>>) -> Result<UcHookId> {
    watch_counter(cpu, phase, None)
}

fn watch_counter(
    cpu: &mut Cpu<'_>,
    phase: Rc<Cell<Phase>>,
    active: Option<Rc<Cell<u32>>>,
) -> Result<UcHookId> {
    hook(
        cpu,
        HookType::MEM_READ,
        COUNTER,
        COUNTER + 3,
        move |cpu, _, addr, width, _| {
            let header = num(cpu, TX, 4)?;
            let sequence = header >> 16 & 0xff;
            // A wrapped sequence byte is not another startup command.
            let expected = active.as_ref().map_or_else(
                || match sequence {
                    0..=12 => 3 + sequence,
                    13..=29 => 34 + sequence,
                    _ => 75 + sequence,
                },
                |frame| frame.get(),
            );
            ensure!(
                phase.get() == Phase::Idle
                    && cpu.reg_read(Arm::PC)? == 0xc006_b56a
                    && addr == COUNTER
                    && width == 4
                    && header & 0x80 == 0
                    && num(cpu, COUNTER, 4)? == expected,
                "unexpected ARM read of the DSP service counter"
            );
            phase.set(Phase::Sampled(header));
            Ok(())
        },
    )
}

fn observe_signal(cpu: &mut Cpu<'_>, phase: Rc<Cell<Phase>>) -> Result<UcHookId> {
    watch_signal(cpu, phase, None)
}

fn watch_signal(
    cpu: &mut Cpu<'_>,
    phase: Rc<Cell<Phase>>,
    active: Option<Rc<Cell<u32>>>,
) -> Result<UcHookId> {
    hook(
        cpu,
        HookType::MEM_WRITE,
        SIGNAL,
        CLEAR + 3,
        move |cpu, _, addr, width, value| {
            let pc = cpu.reg_read(Arm::PC)?;
            let header = num(cpu, TX, 4)?;
            // Task 16 starts the final batch at Home. Task 15 publishes
            // the remaining commands and handles Monitor in the key IRQ.
            let sequence = header >> 16 & 0xff;
            let (sender, tick) = if let Some(count) = &active {
                let elapsed = count.get() - continuous::RETUNED_COUNT;
                (15, 110 + elapsed / dsp::Block::BLOCKS_PER_TICK)
            } else {
                match sequence {
                    0..=5 => (15, 0),
                    6 | 7 => (15, 8),
                    8 => (16, 110),
                    9..=31 => (15, 110),
                    _ => anyhow::bail!("unexpected ARM command header {header:#010x}"),
                }
            };
            ensure!(
                cpu.get_data().devices.ticks == tick,
                "unexpected ARM command tick"
            );
            let next = match (phase.get(), addr, pc, width) {
                (Phase::Sampled(prior), SIGNAL, 0xc00b_d2ca, 4)
                    if value == 8 && current(cpu)? == sender && header == prior | 0x80 =>
                {
                    // Publication precedes the final ADC completion.
                    if active.is_some() || sequence == 13 || sequence >= 30 {
                        let level = if sequence.is_multiple_of(2) {
                            0x0001_007f
                        } else {
                            0x8000
                        };
                        ensure!(
                            num(cpu, TX + 0xd30, 4)? == level && num(cpu, TX + 0x1130, 4)? == 0x7f,
                            "unexpected ARM levels at receiver publication"
                        );
                    }
                    Phase::Published(header)
                }
                (Phase::Consumed(ack), CLEAR, 0xc00b_d2ec, 4)
                    if value & 2 != 0 && header == ack =>
                {
                    Phase::Idle
                }
                _ => anyhow::bail!("unexpected ARM handshake signal at {pc:#010x}"),
            };
            phase.set(next);
            Ok(())
        },
    )
}

// The ARM is paused while the DSP executes. Its command and settings
// are the guest's actual shared bank, including writes made after the
// first CHIPSIG pulse but before return from the last sampling IRQ.
fn respond(
    cpu: &mut Cpu<'_>,
    phase: &Cell<Phase>,
    mut packet: [u8; 20],
    command: impl FnOnce(&mut [u8]) -> Result<()>,
) -> Result<()> {
    let Phase::Published(header) = phase.get() else {
        anyhow::bail!("missing ARM command signal");
    };
    ensure!(
        packet[..4] == header.to_le_bytes(),
        "ARM command changed after CHIPSIG"
    );
    let mut shared = cpu.mem_read_as_vec(TX, BANK)?;
    command(&mut shared)?;
    packet[0] &= 0x7f;
    ensure!(
        shared.starts_with(&packet),
        "DSP did not acknowledge ARM sequence {}",
        packet[2]
    );
    // Link validates the DSP-owned outputs. Both CPUs now see the same
    // bytes before IRQ 29 can run or publish another ARM command.
    cpu.mem_write(TX, &shared)?;
    phase.set(Phase::Consumed(header & !0x80));
    Ok(())
}

pub(super) fn finish(
    cpu: &mut Cpu<'_>,
    hooks: Vec<UcHookId>,
    link: &mut dsp::Link,
) -> Result<String> {
    let phase = Rc::new(Cell::new(Phase::Idle));
    let counter = observe_counter(cpu, Rc::clone(&phase))?;
    let signal = observe_signal(cpu, Rc::clone(&phase))?;
    sample_startup(cpu, hooks)?;
    let mut clear = |cpu: &mut Cpu<'_>, packet: [u8; 20]| {
        respond(cpu, &phase, packet, |shared| link.command(shared))
            .with_context(|| format!("ARM command sequence {}", packet[2]))
    };
    drain_with(cpu, &STARTUP_COMMANDS, &mut clear)?;
    devices::finish_startup_with(cpu, false, true, |cpu| drain_with(cpu, &TICK_8, &mut clear))?;
    // At tick 110 all four commands are already queued. Finish the
    // DSP batch before UART service, the normal order in irq::service.
    drain_with(cpu, &HOME, clear)?;
    serial::activate(cpu)?;
    cpu.remove_hook(signal)?;
    cpu.remove_hook(counter)?;
    let count = usize::try_from(cpu.get_data().devices.peer.sent)?;
    let services = num(cpu, COUNTER, 4)?;
    ensure!(
        phase.get() == Phase::Idle && count == COMMANDS && services == 15,
        "missing ARM IRQ 29 acknowledgment"
    );
    Ok(format!(
        "DSP firmware acknowledged {count} of {COMMANDS} ARM commands via IRQ 29\n\
        DSP INT9 queued each command, the next INT8 cleared both busy flags\n\
        ARM read the DSP service counter before each command, final value {services}\n\
        ARM commands at ticks 0, 8 and 110  {STARTUP_COMMANDS:04x?}  {TICK_8:04x?}  {HOME:04x?}"
    ))
}

// Tap Monitor before any receiver comparisons. The key IRQ must publish
// the command and set the A gate itself, independently of ADC squelch.
pub(in crate::peer) fn monitor(cpu: &mut Cpu<'_>, link: &mut dsp::Link) -> Result<()> {
    ensure!(
        serial::active(cpu)
            && usize::try_from(cpu.get_data().devices.peer.sent)? == COMMANDS
            && num(cpu, MONITOR_A, 1)? == 0,
        "unexpected ARM state before Monitor"
    );
    let phase = Rc::new(Cell::new(Phase::Idle));
    let counter = observe_counter(cpu, Rc::clone(&phase))?;
    let signal = observe_signal(cpu, Rc::clone(&phase))?;
    let result = serial::defer(cpu, |cpu| {
        devices::scan(cpu, PanelKey::Monitor.scan()?)?;
        ensure!(num(cpu, MONITOR_A, 1)? == 1, "Monitor did not open band A");
        drain_with(cpu, &[0x8108], |cpu, packet| {
            respond(cpu, &phase, packet, |shared| link.command(shared))
        })
    });
    cpu.remove_hook(signal)?;
    cpu.remove_hook(counter)?;
    result?;
    ensure!(
        phase.get() == Phase::Idle && num(cpu, COUNTER, 4)? == 16,
        "missing Monitor acknowledgment"
    );
    Ok(())
}

// The ARM is parked between IRQ 29 deliveries. Each real INT9 and
// zero-input INT8 consumes one command and advances both EDMA banks.
pub(super) fn receiver(
    cpu: &mut Cpu<'_>,
    link: &mut dsp::Link,
    report: &mut String,
) -> Result<[u32; 2]> {
    let phase = Rc::new(Cell::new(Phase::Idle));
    let counter = observe_counter(cpu, Rc::clone(&phase))?;
    let signal = observe_signal(cpu, Rc::clone(&phase))?;
    let mut nonzero = 0;
    let mut words = 0;
    let result = super::receiver::observe(cpu, report).and_then(|levels| {
        serial::defer(cpu, |cpu| {
            drain_with(cpu, &RECEIVER, |cpu, packet| {
                respond(cpu, &phase, packet, |shared| {
                    let output = link.command_frame(shared)?;
                    nonzero += output.iter().filter(|&&sample| sample != 0).count();
                    words += output.len();
                    Ok(())
                })
                .with_context(|| format!("ARM receiver command sequence {}", packet[2]))
            })
        })?;
        Ok(levels)
    });
    cpu.remove_hook(signal)?;
    cpu.remove_hook(counter)?;
    let levels = result?;
    let services = num(cpu, COUNTER, 4)?;
    ensure!(
        phase.get() == Phase::Idle
            && services == 64
            && cpu.get_data().devices.peer.sent == 30
            && cpu.mem_read_as_vec(TX, BANK)? == link.shared()?,
        "incomplete receiver command exchange"
    );
    writeln!(
        report,
        "ARM commands 13..29 acknowledged via IRQ 29, DSP counter {services}\n\
         DSP frames +33..+49, zero input, {nonzero} nonzero of {words} TX words"
    )?;
    Ok(levels)
}

// Observe the DSP only after the ARM has returned from the matching
// IRQ 29. The caller can probe copies without advancing the paired DSP.
pub(super) fn carrier_cycle(
    cpu: &mut Cpu<'_>,
    link: &mut dsp::Link,
    mut observe: impl FnMut(&dsp::Link, bool) -> Result<()>,
) -> Result<String> {
    ensure!(
        serial::active(cpu)
            && !pending(cpu)?
            && cpu.get_data().devices.peer.sent == 30
            && num(cpu, COUNTER, 4)? == 105
            && cpu.mem_read_as_vec(TX, BANK)? == link.shared()?,
        "expected completed receiver retune"
    );
    let phase = Rc::new(Cell::new(Phase::Idle));
    let counter = observe_counter(cpu, Rc::clone(&phase))?;
    let signal = observe_signal(cpu, Rc::clone(&phase))?;
    let dma = monitor_dma(cpu)?;
    let mut report = String::new();
    let result = serial::defer_dsp(cpu, |cpu| {
        for (open, action) in [(false, "removed"), (true, "restored")] {
            let sequence = 30 + u32::from(open);
            let frame = 91 + u32::from(open);
            let (publication, level) = super::receiver::transition(cpu, open)?;
            drain_with(cpu, &[0x8108], |cpu, packet| {
                respond(cpu, &phase, packet, |shared| {
                    let _output = link.command_frame(shared)?;
                    Ok(())
                })
            })?;
            ensure!(
                phase.get() == Phase::Idle
                    && num(cpu, COUNTER, 4)? == 15 + frame
                    && cpu.get_data().devices.peer.sent == sequence + 1
                    && cpu.mem_read_as_vec(TX, BANK)? == link.shared()?,
                "incomplete ARM carrier command {sequence}"
            );
            observe(link, open)?;
            writeln!(
                report,
                "ARM carrier {action}, 0x8108 sequence {sequence} at ADC {publication}, level A {level:#010x} at ADC {}, IRQ 29 at +{frame}",
                publication + 1
            )?;
        }
        Ok(())
    });
    cpu.remove_hook(dma)?;
    cpu.remove_hook(signal)?;
    cpu.remove_hook(counter)?;
    result?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::create;
    use crate::nor::{CAPACITY, Nor};
    use crate::peer::{CONTROL, QUEUE, RX, bridge};
    use crate::{Images, startup};
    use std::{env, path::PathBuf};
    use unicorn_engine::Prot;

    fn receiver_guest() -> Result<(Cpu<'static>, dsp::Link)> {
        let dir = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
        let images = Images::load(&dir, boot.as_deref())?;
        let (mut cpu, _guard) = startup::waiting_for_dsp(&images, startup::defaults(&images)?)?;
        let (mut link, _startup) = bridge::through_home(&mut cpu, |_| Ok(()))?;
        monitor(&mut cpu, &mut link)?;
        Ok((cpu, link))
    }

    // Start from the real +90 bank. No synthetic command may advance
    // the DSP before the following ARM-generated close and reopen.
    fn reject_changed_close(link: &mut dsp::Link) -> Result<()> {
        let original = link.shared()?.to_vec();
        let mut close = original.clone();
        close
            .first_chunk_mut::<4>()
            .context("short TX")?
            .copy_from_slice(&[0x81, 8, 30, 0]);
        *close.get_mut(0x479).context("missing A gate")? = 0;
        close
            .get_mut(0xd30..0xd34)
            .context("missing A level")?
            .copy_from_slice(&0x7f_u32.to_le_bytes());
        // +D32 restores the old decision at publication. The remaining
        // changes test the gate, channel B, the counter and shared code.
        for offset in [0xd32, 0x479, 0x1130, 0x148, 0x3000] {
            let mut invalid = close.clone();
            *invalid.get_mut(offset).context("short shared bank")? ^= 1;
            assert!(
                link.command(&mut invalid).is_err(),
                "accepted invalid close at +{offset:#x}"
            );
            assert_eq!(link.shared()?, original);
        }
        Ok(())
    }

    #[test]
    #[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
    fn carrier_cycle_waits_for_adc_and_two_real_acknowledgments()
    -> Result<(), Box<dyn std::error::Error>> {
        let (mut cpu, mut link) = receiver_guest()?;
        let mut report = bridge::status::receive(&mut cpu, &mut link)?;
        let _levels = receiver(&mut cpu, &mut link, &mut report)?;
        let _retune = bridge::status::retune(&mut cpu, &mut link)?;
        reject_changed_close(&mut link)?;
        let mut seen = Vec::new();
        let cycle = carrier_cycle(&mut cpu, &mut link, |link, open| {
            let bank = link.shared()?;
            let level: u32 = if open { 0x0001_8000 } else { 0x7f };
            assert_eq!(bank.get(0x479), Some(&u8::from(open)));
            assert_eq!(bank.get(0xd30..0xd34), Some(level.to_le_bytes().as_slice()));
            assert_eq!(bank.get(0x148), Some(&(106 + u8::from(open))));
            assert!(bank.starts_with(&[1, 8, 30 + u8::from(open), 0]), "TX busy");
            seen.push(open);
            Ok(())
        })?;
        assert_eq!(seen, [false, true]);
        assert!(
            cycle.contains("sequence 30 at ADC 8, level A 0x0000007f at ADC 9"),
            "{cycle}"
        );
        assert!(
            cycle.contains("sequence 31 at ADC 4, level A 0x00018000 at ADC 5"),
            "{cycle}"
        );
        assert_eq!(num(&cpu, CONTROL, 4)?, 0x08ff_0920);
        assert_eq!(num(&cpu, RX, 4)?, 0x0208_9200);
        assert_eq!(num(&cpu, TX, 4)?, 0x001f_0801);
        let devices = &cpu.get_data().devices;
        assert_eq!(devices.ticks, 110);
        assert_eq!(devices.irq_counts.get(&76), Some(&47));
        assert_eq!(devices.irq_counts.get(&29), Some(&32));
        assert_eq!(devices.irq_counts.get(&30), Some(&9));
        assert!(serial::modeled_dsp(&cpu), "DSP service still deferred");
        assert!(
            carrier_cycle(&mut cpu, &mut link, |_, _| Ok(())).is_err(),
            "accepted duplicate cycle"
        );
        Ok(())
    }

    #[test]
    #[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
    fn receiver_commands_drain_after_both_status_interrupts()
    -> Result<(), Box<dyn std::error::Error>> {
        let (mut cpu, mut link) = receiver_guest()?;
        let mut report = bridge::status::receive(&mut cpu, &mut link)?;
        let levels = receiver(&mut cpu, &mut link, &mut report)?;
        assert_eq!(levels, [0x0001_8000, 0x7f]);
        assert_eq!(num(&cpu, TX, 4)?, 0x001d_0105);
        assert_eq!(num(&cpu, RX, 4)?, 0x0204_9200);
        assert_eq!(num(&cpu, CONTROL, 4)?, 0x04ff_051e);
        assert_eq!(num(&cpu, QUEUE, 2)?, 0);
        assert_eq!(num(&cpu, TX + 0x97d0, 4)?, 0x0001_01ad);
        assert!(!pending(&cpu)?, "ARM mailbox left busy");
        let devices = &cpu.get_data().devices;
        assert_eq!(devices.irq_counts.get(&29), Some(&30));
        assert_eq!(devices.irq_counts.get(&30), Some(&5));
        assert_eq!(devices.ticks, 110);
        assert!(
            report.contains("zero input, 0 nonzero of 1632 TX words"),
            "{report}"
        );
        Ok(())
    }

    #[test]
    #[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
    fn receiver_commands_reject_stale_levels_and_changed_settings_before_int9()
    -> Result<(), Box<dyn std::error::Error>> {
        let (mut cpu, mut link) = receiver_guest()?;
        let mut report = bridge::status::receive(&mut cpu, &mut link)?;
        let original = link.shared()?.to_vec();
        let _levels = bridge::receiver::observe(&mut cpu, &mut report)?;
        let mut published = cpu.mem_read_as_vec(TX, BANK)?;
        // Toggling +D32 restores the stale A level seen at publication.
        for offset in [1, 2, 3, 4, 0x479, 0xc01, 0xd32, 0x1009, 0x1134, 0x3000] {
            let mut invalid = published.clone();
            *invalid.get_mut(offset).context("short shared bank")? ^= 1;
            assert!(
                link.command(&mut invalid).is_err(),
                "accepted invalid receiver command at +{offset:#x}"
            );
            assert_eq!(link.shared()?, original);
        }
        link.command(&mut published)?;
        assert!(published.starts_with(&[1, 8, 13, 0]), "missing DSP clear");
        assert!(pending(&cpu)?, "unearned ARM IRQ 29");
        Ok(())
    }

    #[test]
    fn dsp_command_handoff_requires_a_matching_clear() -> Result<(), Box<dyn std::error::Error>> {
        let mut cpu = create(Nor::new(&[], vec![0xff; CAPACITY])?)?;
        cpu.mem_map(TX, BANK as u64, Prot::READ | Prot::WRITE)?;
        let mut packet = [0; 20];
        packet[..4].copy_from_slice(&[0x81, 0x07, 2, 0]);
        cpu.mem_write(TX, &packet)?;
        let phase = Cell::new(Phase::Idle);
        assert!(
            respond(&mut cpu, &phase, packet, |_| Ok(())).is_err(),
            "missing CHIPSIG accepted"
        );
        phase.set(Phase::Published(0x0002_0781));
        for changed in [0, 1, 2, 3, 4, 19] {
            let result = respond(&mut cpu, &phase, packet, |shared| {
                *shared.first_mut().context("short mailbox")? &= 0x7f;
                *shared.get_mut(changed).context("short packet")? ^= 0x80;
                Ok(())
            });
            assert!(
                result.is_err(),
                "accepted changed acknowledgment at offset {changed}"
            );
            assert_eq!(cpu.mem_read_as_vec(TX, 20)?, packet);
        }
        respond(&mut cpu, &phase, packet, |shared| {
            *shared.first_mut().context("short mailbox")? &= 0x7f;
            *shared.get_mut(0x148).context("short bank")? = 0x3c;
            Ok(())
        })?;
        assert!(
            phase.get() == Phase::Consumed(0x0002_0701),
            "lost acknowledgment"
        );
        assert_eq!(num(&cpu, TX, 4)?, 0x0002_0701);
        assert_eq!(num(&cpu, TX + 0x148, 4)?, 0x3c);
        assert!(
            respond(&mut cpu, &phase, packet, |_| Ok(())).is_err(),
            "consumed twice"
        );
        Ok(())
    }
}
