// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Isolate the first completion callback registration. The caller stages
//! its function pointer on the stack. The callee loads it into B17 before
//! programming the DMA controller and stores B17 in RAM partway through.
//! Only the pointer path is executed. The skipped setup is assumed to
//! preserve B17 as it does in V1.03.

use super::{Cpu, fetch};
use anyhow::{Result, ensure};

const CALLBACK: u32 = 0x1182_c670;

impl Cpu {
    // These three instructions share packets with unrelated peripheral
    // writes. Issue just the address calculation and the callback store.
    fn store_completion(&mut self) -> Result<()> {
        self.check_budget(3)?;
        for (pc, bits, parallel) in [
            (0x1181_70bc, 0x0463_382a, false), // MVK 0xc670,B8
            (0x1181_70cc, 0x0408_c16a, false), // MVKH 0x1182,B8
            (0x1181_70d4, 0x08a0_02f6, true),  // STW B17,*B8
        ] {
            let op = fetch(&self.memory.bytes, pc)?;
            ensure!(
                !op.short && op.bits == bits && op.parallel == parallel,
                "unexpected DSP callback instruction at {pc:#010x}"
            );
            self.shared_packet([op])?;
        }
        Ok(())
    }

    fn completion_argument(&mut self) -> Result<u32> {
        let start = self.memory.changes.len();
        let sp = self.regs.read(true, 15)?;
        ensure!(
            sp.is_multiple_of(8) && (CALLBACK + 8..=0x1184_0000).contains(&sp),
            "invalid DSP completion stack"
        );
        let argument = sp - 4;
        // The frame allocation runs in parallel with a call to the
        // preceding initializer. Omit that call, then resume at its link.
        let frame = fetch(&self.memory.bytes, 0x1182_2388)?;
        ensure!(
            frame.bits == 0x07bf_005a && !frame.parallel,
            "unexpected DSP callback frame"
        );
        self.check_budget(1)?;
        self.shared_packet([frame])?;
        self.pc = frame.next;
        // Stay within the caller until CALLP transfers control. An
        // edited target must not run arbitrary code in the probe.
        while (frame.next..=0x1182_23c4).contains(&self.pc) {
            self.issue()?;
        }
        let pointer = self.regs.read(true, 26)?;
        ensure!(
            self.pc == 0x1181_6e60
                && self.regs.read(true, 3)? == 0x1182_23d0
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
        self.issue()?;
        // LDW *B7,B17 issued one cycle ago. The skipped MMIO setup
        // would have covered its remaining four delay slots.
        let [load] = self.loads.make_contiguous() else {
            anyhow::bail!("expected one pending DSP completion load");
        };
        ensure!(
            self.pc == 0x1181_6e74
                && load.bank
                && load.reg == 17
                && !load.pair
                && load.due == self.clock + 4,
            "unexpected DSP completion load"
        );
        self.clock = load.due;
        self.retire()?;
        ensure!(
            self.regs.read(true, 17)? == pointer,
            "DSP completion argument changed before registration"
        );
        self.store_completion()?;
        let writes = [argument, CALLBACK]
            .into_iter()
            .flat_map(|addr| (addr..).zip(pointer.to_le_bytes()));
        ensure!(
            self.memory.changes.iter().skip(start).copied().eq(writes),
            "unexpected DSP completion stores"
        );
        Ok(u32::try_from(self.memory.load(CALLBACK, 4)?)?)
    }

    /// Retain the two guest stores and execution counts. Restore the
    /// caller's registers and PC before the separate completion probe.
    pub(super) fn register_completion(&mut self) -> Result<u32> {
        self.check_loop_entry()?;
        let caller = (self.pc, self.regs, self.next, self.wait);
        let result = self.completion_argument();
        (self.pc, self.regs, self.next, self.wait) = caller;
        let pointer = result?;
        self.check_loop_entry()?;
        Ok(pointer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::reset::prefix::Trace;
    use anyhow::Context as _;
    use std::{env, path::PathBuf};

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn registration_uses_the_guest_function_pointer_and_both_stores() -> Result<()> {
        let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
        let trace = Trace {
            target: 0xc203_5af4,
            stack: 0x1183_6650,
            ..Trace::default()
        };
        for delta in [0, 0x20_u32] {
            let mut cpu = Cpu::start(&data, &trace)?;
            // Change only the low immediate in MVK.S2 ...,B26.
            let low = cpu.memory.load(0x1182_23b0, 4)?;
            cpu.memory
                .store(0x1182_23b0, 4, low ^ u64::from(delta << 7))?;
            cpu.regs.write(true, 17, u32::MAX)?;
            cpu.memory.changes.clear();
            let pointer = 0x1182_83a0 ^ delta;
            assert_eq!(cpu.register_completion()?, pointer);
            assert_eq!(cpu.pc, trace.target);
            assert_eq!(cpu.regs.read(true, 15)?, trace.stack);
            assert_eq!(cpu.regs.read(true, 17)?, u32::MAX);
            assert_eq!(cpu.memory.changes.len(), 8);
            for address in [trace.stack - 4, CALLBACK] {
                assert_eq!(cpu.memory.load(address, 4)?, u64::from(pointer));
            }
        }

        for pc in [0x1182_23c4, 0x1182_23cc, 0x1181_6e6c, 0x1181_70d4] {
            let mut cpu = Cpu::start(&data, &trace)?;
            // Suppress the data operation but preserve its parallel bit.
            let parallel = cpu.memory.load(pc, 4)? & 1;
            cpu.memory.store(pc, 4, parallel)?;
            let initial = cpu.memory.load(CALLBACK, 4)?;
            assert!(
                cpu.register_completion().is_err(),
                "accepted missing {pc:#x}"
            );
            assert_eq!(cpu.memory.load(CALLBACK, 4)?, initial);
        }
        Ok(())
    }
}
