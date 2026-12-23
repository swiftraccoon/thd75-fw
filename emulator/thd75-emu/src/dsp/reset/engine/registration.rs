// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Task 0 clears the ten audio lanes, configures `McASP`, programs EDMA
//! twice and releases the serial port. Both passes must initialize every
//! parameter field and install the callback from the caller's stack.

mod dma;
mod mcasp;
pub(super) use dma::Dma;

use super::{Cpu, fetch};
use anyhow::{Context as _, Result, ensure};

const CALLBACK: u32 = 0x1182_c670;
const REGISTER: u32 = 0x1181_6e60;
const RETURN: u32 = 0xc203_5e48;

impl Cpu {
    // Each call or return must land at its own boundary. Do not chase
    // an edited target looking for an eventual return to the task.
    fn registration_block(&mut self, start: u32, end: u32, target: u32) -> Result<()> {
        ensure!(self.pc == start, "wrong DSP registration entry");
        while (start..end).contains(&self.pc) {
            self.issue()?;
        }
        self.retire()?;
        ensure!(
            self.pc == target,
            "unexpected DSP registration target {:#010x}",
            self.pc
        );
        Ok(())
    }

    pub(super) fn configure_channels(&mut self) -> Result<()> {
        self.check_loop_entry()?;
        ensure!(
            self.regs.read(false, 4)? == 0x1182_d1b8 && self.regs.read(true, 3)? == 0xc203_5da2,
            "invalid DSP output table call"
        );
        let start = self.memory.changes.len();
        self.registration_block(0xc203_7430, 0xc203_7440, 0x1182_6900)?;
        self.registration_block(0x1182_6900, 0x1182_6924, 0x1182_6924)?;
        // SPLOOPD 10 loads the ninth pointer in the setup packet. Its
        // first use is eight slots later, after the delayed load retires.
        self.pipeline(0x1182_695a, 10, 12, &[])?;
        self.issue()?;
        self.check_loop_entry()?;
        let clear = (0..12).flat_map(|row| {
            (0..10).flat_map(move |lane| {
                let address = 0x1182_cdf8 + lane * 96 + row * 8;
                (address..address + 8).map(|a| (a, 0))
            })
        });
        ensure!(
            self.pc == 0xc203_5da2 && self.memory.changes.iter().skip(start).copied().eq(clear),
            "incorrect DSP channel clear"
        );
        Ok(())
    }

    fn completion_argument(&mut self, argument: u32, link: u32) -> Result<u32> {
        let pointer = self.regs.read(true, 26)?;
        ensure!(
            self.pc == REGISTER
                && self.regs.read(true, 3)? == link
                && self.regs.read(false, 8)? == argument
                && self.memory.load(argument, 4)? == u64::from(pointer),
            "incorrect DSP completion argument"
        );
        self.issue()?;
        self.issue()?;
        let load = fetch(&self.memory.bytes, 0x1181_6e6c)?;
        ensure!(
            self.pc == 0x1181_6e6a
                && self.regs.read(true, 7)? == argument
                && load.bits == 0x089c_02e6
                && load.parallel,
            "unexpected DSP completion pointer source"
        );
        // The four delay slots of LDW *B7,B17 overlap EDMA setup.
        self.issue()?;
        self.registration_block(0x1181_6e74, 0x1181_7198, link)?;
        ensure!(
            self.regs.read(true, 17)? == pointer
                && self.memory.load(CALLBACK, 4)? == u64::from(pointer),
            "DSP completion argument changed before registration"
        );
        Ok(pointer)
    }

    pub(super) fn register_completion(&mut self) -> Result<u32> {
        self.check_loop_entry()?;
        let start = self.memory.changes.len();
        let sp = self.regs.read(true, 15)?;
        let saved = self.regs.read(true, 10)?;
        ensure!(
            self.dma.is_none()
                && self.regs.read(true, 3)? == RETURN
                && sp.is_multiple_of(8)
                && (CALLBACK + 16..=0x1184_0000).contains(&sp),
            "invalid DSP completion entry"
        );
        self.dma = Some(Dma::default());
        self.registration_block(0xc203_7420, 0xc203_7430, 0x1182_2380)?;
        self.registration_block(0x1182_2380, 0x1182_238c, 0x1181_f720)?;
        self.registration_block(0x1181_f720, 0x1181_f85c, 0x1182_238c)?;
        ensure!(
            self.regs.read(true, 15)? == sp - 8 && self.regs.read(false, 0)? == RETURN,
            "invalid DSP registration frame"
        );
        let argument = sp - 4;
        self.registration_block(0x1182_238c, 0x1182_23d0, REGISTER)?;
        let pointer = self.completion_argument(argument, 0x1182_23d0)?;
        self.registration_block(0x1182_23d0, 0x1182_242a, REGISTER)?;
        let second = self.completion_argument(argument, 0x1182_242a)?;
        ensure!(pointer == second, "DSP callback changed between passes");

        // The last thunk saves B10 below the argument, then restores
        // it while branching to DDR for the clock release sequence.
        self.registration_block(0x1182_242a, 0x1182_2454, 0x1182_9820)?;
        self.registration_block(0x1182_9820, 0x1182_9838, 0xc203_56c0)?;
        self.registration_block(0xc203_56c0, 0xc203_5acc, 0x1182_2454)?;
        self.registration_block(0x1182_2454, 0x1182_2460, RETURN)?;
        self.check_loop_entry()?;
        let writes = [argument, CALLBACK, argument, CALLBACK]
            .into_iter()
            .flat_map(|addr| (addr..).zip(pointer.to_le_bytes()))
            .chain((sp - 8..).zip(saved.to_le_bytes()));
        ensure!(
            self.regs.read(true, 15)? == sp
                && self.regs.read(true, 10)? == saved
                && self.memory.changes.iter().skip(start).copied().eq(writes),
            "invalid DSP registration stores or return frame"
        );
        self.dma.as_mut().context("missing DSP EDMA state")?.arm()?;
        Ok(pointer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::reset::prefix::Trace;
    use std::{env, path::PathBuf};

    fn image() -> Result<Vec<u8>> {
        let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        Ok(std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?)
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn channel_clear_follows_all_ten_guest_pointers() -> Result<(), Box<dyn std::error::Error>> {
        let data = image()?;
        let trace = Trace {
            target: 0xc203_5d16,
            ..Trace::default()
        };
        let mut cpu = Cpu::start(&data, &trace)?;
        cpu.until(0xc203_7430)?;
        for address in (0x1182_cdf8..0x1182_d1b8).step_by(8) {
            cpu.memory.store(address, 8, u64::MAX)?;
        }
        let mut broken = cpu.clone();
        broken.memory.store(0x1182_d1d8, 4, 0x1182_cdf8)?;
        assert!(broken.configure_channels().is_err());
        cpu.configure_channels()?;
        assert_eq!(cpu.pc, 0xc203_5da2);
        // Pointer stores, thunk and loads, SPLOOPD setup, body, return.
        assert_eq!(cpu.progress.packets, 23 + 13 + 1 + 12 * 10 + 1);
        for address in (0x1182_cdf8..0x1182_d1b8).step_by(8) {
            assert_eq!(cpu.memory.load(address, 8)?, 0);
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn registration_uses_the_guest_function_pointer_in_both_passes()
    -> Result<(), Box<dyn std::error::Error>> {
        let data = image()?;
        let trace = Trace {
            target: 0xc203_7420,
            stack: 0x1183_6650,
            link: RETURN,
            ..Trace::default()
        };
        for delta in [0, 0x20_u32] {
            let mut cpu = Cpu::start(&data, &trace)?;
            // Change only the low immediate in MVK.S2 ...,B26.
            let low = cpu.memory.load(0x1182_23b0, 4)?;
            cpu.memory
                .store(0x1182_23b0, 4, low ^ u64::from(delta << 7))?;
            cpu.regs.write(true, 17, u32::MAX)?;
            cpu.regs.write(true, 10, 0xaa55_ee33)?;
            cpu.memory.changes.clear();
            let pointer = 0x1182_83a0 ^ delta;
            assert_eq!(cpu.register_completion()?, pointer);
            assert_eq!(cpu.pc, RETURN);
            assert_eq!(cpu.progress.packets, 509);
            assert_eq!(cpu.regs.read(true, 15)?, trace.stack);
            assert_eq!(cpu.regs.read(true, 17)?, pointer);
            assert_eq!(cpu.memory.changes.len(), 20);
            assert_eq!(cpu.memory.load(trace.stack - 8, 4)?, 0xaa55_ee33);
            for address in [trace.stack - 4, CALLBACK] {
                assert_eq!(cpu.memory.load(address, 4)?, u64::from(pointer));
            }
        }

        for pc in [
            0x1182_2384,
            0x1182_2388,
            0x1181_f738,
            0x1182_23c4,
            0x1182_23cc,
            0x1181_6e6c,
            0x1181_70d4,
            0x1182_23e8,
            0x1182_23f4,
            0x1182_2420,
            0x1182_2444,
            0x1182_244c,
            0x1182_2458,
        ] {
            let mut cpu = Cpu::start(&data, &trace)?;
            // Suppress the operation but preserve its parallel bit.
            let parallel = cpu.memory.load(pc, 4)? & 1;
            cpu.memory.store(pc, 4, parallel)?;
            assert!(
                cpu.register_completion().is_err(),
                "accepted missing {pc:#x}"
            );
            assert!(cpu.transfer_frame(&[0; 144]).is_err());
        }
        Ok(())
    }
}
