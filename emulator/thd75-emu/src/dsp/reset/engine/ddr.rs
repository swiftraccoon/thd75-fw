// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Follow task 0's two posts to the DDR worker. The first installs a
//! callback table. The second dispatches through the table's first slot.
//! Only V1.03's known worker is executed. Other targets remain entry probes.

mod channels;
mod clear;
mod first;
mod second;
mod worker;

use super::{Cpu, fetch, post::word};
use crate::dsp::reset::memory::DDR_TABLE_PTR;
use anyhow::{Context as _, Result, ensure};

pub(super) const TABLES_RETURN: u32 = 0xc203_5b04;
const WORKER: u32 = 0xc203_7ea0;
pub(super) const WORKER_RETURN: u32 = 0xc203_5af8;

#[derive(Clone, Debug)]
pub(in crate::dsp) struct Ddr {
    pub(in crate::dsp) mailbox: u32,
    pub(in crate::dsp) receiver: usize,
    pub(in crate::dsp) ready: u32,
    pub(in crate::dsp) record: u32,
    pub(in crate::dsp) nodes: [u32; 2],
    pub(in crate::dsp) kinds: [u32; 2],
    pub(in crate::dsp) argument: u32,
    pub(in crate::dsp) table: u32,
    pub(in crate::dsp) target: u32,
}

impl Ddr {
    // Only the known callback runs to completion. An alternate slot can
    // even point directly at the return address without running the worker.
    pub(in crate::dsp) const fn returned(&self) -> bool {
        self.target == WORKER
    }
}

impl Cpu {
    // The sender writes the argument first and the type second. The
    // final 24 bytes remain from earlier stack use, including a saved
    // link on stock V1.03. Both memcpy calls must preserve this tail.
    fn ddr_message(&mut self, argument: u32) -> Result<(u32, [u8; 32])> {
        self.until(0x8000_8bd0)?;
        let record = self
            .regs
            .read(true, 15)?
            .checked_add(4)
            .context("bad DSP stack")?;
        let mut message = [0; 32];
        for (byte, addr) in message.iter_mut().zip(record..) {
            *byte = u8::try_from(self.memory.load(addr, 1)?)?;
        }
        let start = self.memory.changes.len();
        self.until(0x1182_2700)?;
        let kind = word(&self.memory, record)?;
        let writes = (record + 4..)
            .zip(argument.to_le_bytes())
            .chain((record..).zip(kind.to_le_bytes()));
        ensure!(
            kind == 6
                && self.regs.read(true, 3)? == 0x8000_8be6
                && self.memory.changes.iter().skip(start).copied().eq(writes),
            "invalid DSP table setup message"
        );
        message[..4].copy_from_slice(&kind.to_le_bytes());
        message[4..8].copy_from_slice(&argument.to_le_bytes());
        Ok((record, message))
    }

    fn install_ddr_table(&mut self, mailbox: u32) -> Result<u32> {
        let start = self.memory.changes.len();
        self.until(0x1182_5880)?;
        ensure!(
            self.regs.read(true, 4)? == 6,
            "missing DSP table setup request"
        );
        let table = self.regs.read(false, 10)?;
        self.until(0x1182_58b0)?;
        ensure!(
            (0xc200_0000..0xc20a_0000).contains(&table)
                && table.is_multiple_of(4)
                && self.regs.read(false, 3)? == DDR_TABLE_PTR
                && self.memory.changes.len() == start,
            "unexpected DSP callback table slot"
        );
        self.issue()?;
        let writes = (DDR_TABLE_PTR..).zip(table.to_le_bytes());
        ensure!(
            self.pc == 0x1182_5870
                && self.memory.changes.iter().skip(start).copied().eq(writes)
                && word(&self.memory, DDR_TABLE_PTR)? == table,
            "DSP did not install the callback table"
        );
        self.until(0x1182_1cc0)?;
        ensure!(
            self.regs.read(false, 4)? == mailbox && self.regs.read(false, 6)? == u32::MAX,
            "expected another DSP worker receive"
        );
        self.until(0x1182_5d40)?;
        self.until(0x1182_2a48)?;
        self.until(0x8000_8be6)?;
        Ok(table)
    }

    fn ddr_callback(&mut self, table: u32, argument: u32) -> Result<u32> {
        let sp = self.regs.read(true, 15)?;
        let payload = sp.checked_add(8).context("bad DSP argument address")?;
        self.until(0x1182_5880)?;
        ensure!(
            self.regs.read(true, 4)? == 0,
            "missing DSP dispatch request"
        );
        self.until(0x1182_97a0)?;
        ensure!(
            self.regs.read(false, 4)? == 0
                && self.regs.read(true, 4)? == payload
                && word(&self.memory, payload)? == argument,
            "unexpected DSP dispatch arguments"
        );
        self.until(0xc203_84a8)?;
        ensure!(
            self.regs.read(false, 3)? == DDR_TABLE_PTR
                && word(&self.memory, DDR_TABLE_PTR)? == table,
            "DSP callback table pointer changed"
        );
        self.until(0xc203_84b0)?;
        ensure!(
            self.regs.read(false, 3)? == table,
            "wrong DSP callback table"
        );
        let target = word(&self.memory, table)?;
        self.until(0xc203_84b8)?;
        ensure!(
            self.regs.read(false, 3)? == target,
            "wrong DSP callback slot"
        );
        self.issue()?; // B A3
        self.issue()?; // NOP 5
        self.retire()?;
        ensure!(
            self.pc == target
                && (0xc200_0000..0xc20a_0000).contains(&target)
                && self.regs.read(false, 4)? == payload
                && self.regs.read(true, 15)? == sp
                && self.regs.read(true, 3)? == 0x1182_58bc
                && self.loads.is_empty()
                && self.branches.is_empty(),
            "invalid DSP DDR callback entry"
        );
        let _entry = fetch(&self.memory.bytes, target).context("invalid DSP callback target")?;
        Ok(target)
    }

    pub(super) fn ddr(&mut self) -> Result<Ddr> {
        ensure!(self.pc == 0xc203_5af4, "unexpected DSP DDR startup entry");
        let before = self.memory.changes.len();
        self.until(0xc203_72c0)?;
        self.until(0x8000_8bc0)?;
        let argument = self.regs.read(false, 4)?;
        let (record, mut message) = self.ddr_message(argument)?;
        let mailbox = self.regs.read(false, 4)?;
        let setup = word(&self.memory, record)?;
        let (first, receiver, ready) = self.deliver(mailbox, record, &message)?;
        let table = self.install_ddr_table(mailbox)?;

        // The second post reuses the same buffer. Only the first word
        // should change, even though the second call also copies 32 bytes.
        let start = self.memory.changes.len();
        self.until(0x1182_2700)?;
        let dispatch = word(&self.memory, record)?;
        ensure!(
            dispatch == 0
                && self.regs.read(true, 3)? == 0x8000_8bf8
                && self
                    .memory
                    .changes
                    .iter()
                    .skip(start)
                    .copied()
                    .eq((record..).zip([0; 4])),
            "invalid DSP callback dispatch message"
        );
        message[..4].fill(0);
        let (second, next, mask) = self.deliver(mailbox, record, &message)?;
        ensure!(
            first != second && next == receiver && mask == ready,
            "unexpected DSP callback delivery"
        );
        let target = self.ddr_callback(table, argument)?;
        // These two messages stay on the DSP. In particular, they must
        // leave the outgoing ring and ARM-facing mailbox undisturbed.
        let external = self
            .memory
            .changes
            .iter()
            .skip(before)
            .copied()
            .filter(|(address, _)| *address >= 0x8000_0000);
        ensure!(
            external.eq((DDR_TABLE_PTR..).zip(table.to_le_bytes())),
            "unexpected shared or DDR writes during DSP dispatch"
        );
        if target == WORKER {
            self.finish_ddr(mailbox)?;
        }
        Ok(Ddr {
            mailbox,
            receiver,
            ready,
            record,
            nodes: [first, second],
            kinds: [setup, dispatch],
            argument,
            table,
            target,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::reset::{engine::BASE, inspect, prefix::Trace};
    use std::{env, path::PathBuf};

    #[test]
    fn compact_sender_stores_use_opposite_banks_and_keep_the_tail()
    -> Result<(), Box<dyn std::error::Error>> {
        // STW A4,*+B15[2] then STW B4,*+B15[1]. Use distinct bytes
        // and nonzero stack data to expose a wrong width or offset.
        let mut cpu = Cpu::start(
            &[0xab; 96],
            &Trace {
                target: BASE,
                stack: BASE + 32,
                ..Trace::default()
            },
        )?;
        cpu.memory.store(BASE, 4, 0xbc45_cc45)?;
        cpu.memory.store(BASE + 28, 4, 0xe020_0000)?;
        cpu.regs.write(false, 4, 0x1234_5678)?;
        cpu.regs.write(true, 4, 0x8765_4321)?;
        cpu.issue()?;
        assert_eq!(cpu.memory.load(BASE + 36, 8)?, 0x1234_5678_abab_abab);
        cpu.issue()?;
        assert_eq!(cpu.memory.load(BASE + 36, 8)?, 0x1234_5678_8765_4321);
        assert_eq!(cpu.memory.load(BASE + 32, 4)?, 0xabab_abab);
        assert_eq!(cpu.memory.load(BASE + 44, 8)?, 0xabab_abab_abab_abab);
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn worker_rejects_changed_kernels_stubs_and_math_entry()
    -> Result<(), Box<dyn std::error::Error>> {
        let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let mut data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
        let voice = std::fs::read(path.join("DATA_0160_0x01600000.bin"))?;
        // A pre-cleared image cannot stand in for actual zero stores.
        let reset = inspect(&data, BASE, &voice, &crate::dsp::ambe::erased())?;
        assert_eq!(reset.progress.pc, 0x8000_8d10);
        assert_eq!(reset.progress.stack, 0x1183_9238);

        // Change one bit in the low half of the full angle increment.
        // The Q15 tables must change independently of the cosine window.
        let [angles, window] = reset.progress.tables.context("missing DSP tables")?;
        let mut edited = data.clone();
        *edited
            .get_mut(0x96ba5)
            .context("missing DSP angle increment")? ^= 0x80;
        let [changed, unchanged] = inspect(&edited, BASE, &voice, &crate::dsp::ambe::erased())?
            .progress
            .tables
            .context("missing edited tables")?;
        assert_ne!(angles, changed);
        assert_eq!(window, unchanged);
        for off in [
            0x97ef0, // 24-byte records
            0x97f50, // five doublewords
            0x97fc4, // first 40-byte bank
            0x98014, // second 40-byte bank
            0x98540, // BNOP B3,4
            0x217c4, // first MPYSP
            0x492d4, // indirect channel callback
            0x95ba8, // first pinmux read
            0x95cc4, // first doubleword TX clear
            0x95d0c, // second pair of RX clears
            0x95dc0, // initial EDMA reset write
            0x22420, // second EDMA registration call
            0x95e48, // GPIO serial setup
        ] {
            let op = data
                .get_mut(off..off + 4)
                .context("missing DSP instruction")?;
            let saved: [u8; 4] = (*op).try_into()?;
            op.fill(0);
            assert!(
                inspect(&data, BASE, &voice, &crate::dsp::ambe::erased()).is_err(),
                "accepted missing DSP instruction at {off:#x}"
            );
            data.get_mut(off..off + 4)
                .context("lost DSP instruction")?
                .copy_from_slice(&saved);
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn indirect_branch_follows_the_first_ddr_slot_and_stops_before_execution()
    -> Result<(), Box<dyn std::error::Error>> {
        let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let mut data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
        let voice = std::fs::read(path.join("DATA_0160_0x01600000.bin"))?;
        // Change slot zero to the second callback, then to an invalid
        // halfword address. The interpreter must never run the payload.
        let table = data
            .get_mut(0x99fd0..0x99fd8)
            .context("missing DDR table")?;
        table.copy_within(4..8, 0);
        let reset = inspect(&data, BASE, &voice, &crate::dsp::ambe::erased())?;
        assert_eq!(reset.progress.pc, 0xc203_79e0);
        assert_eq!(reset.progress.stack, 0x1183_7e20);
        assert!(reset.progress.interrupt.is_none());
        data.get_mut(0x99fd0..0x99fd4)
            .context("missing callback")?
            .copy_from_slice(&WORKER_RETURN.to_le_bytes());
        let reset = inspect(&data, BASE, &voice, &crate::dsp::ambe::erased())?;
        assert_eq!(reset.progress.pc, WORKER_RETURN);
        assert!(reset.progress.interrupt.is_none());
        assert!(
            crate::dsp::interrupt_reply(
                &data,
                BASE,
                &voice,
                &crate::dsp::ambe::erased(),
                crate::dsp::Pins::STOCK
            )
            .is_err()
        );
        *data.get_mut(0x99fd0).context("missing callback")? |= 1;
        assert!(
            inspect(&data, BASE, &voice, &crate::dsp::ambe::erased()).is_err(),
            "misaligned callback"
        );
        Ok(())
    }
}
