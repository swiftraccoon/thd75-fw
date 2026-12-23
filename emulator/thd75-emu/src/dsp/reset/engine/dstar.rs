// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! D-STAR task 4 byte loop at `0x1180_d640`.

use super::{Cpu, fetch};
use anyhow::{Context as _, Result, ensure};

mod fill;
mod pack;
mod table;
mod zero;

#[cfg(test)]
pub(super) mod checkpoint {
    use anyhow::Result;
    use std::cell::Cell;
    use std::fmt;

    /// D-STAR task 4 location where an armed live test stops.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(in crate::dsp::reset::engine) enum Point {
        /// Task 4 handler entry before the XOR/descramble loop.
        BeforeDescramble,
        /// End of the scatter loop, before any later task 4 loop.
        AfterScatter,
        /// Before the branch at `0x1180_db18`, after the PFCS compare.
        BeforePfcsBranch,
    }

    /// Registers sampled at the PFCS compare branch for live tests.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(in crate::dsp::reset::engine) struct PfcsBranch {
        pub(in crate::dsp::reset::engine) a0: u32,
        pub(in crate::dsp::reset::engine) a3: u32,
        pub(in crate::dsp::reset::engine) a4: u32,
    }

    /// Typed data captured with a checkpoint stop.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(in crate::dsp::reset::engine) enum Payload {
        None,
        PfcsBranch(PfcsBranch),
    }

    /// One-shot stop at a selected task 4 checkpoint for live tests.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(in crate::dsp::reset::engine) struct Stop {
        pub(in crate::dsp::reset::engine) point: Point,
        pub(in crate::dsp::reset::engine) payload: Payload,
    }

    impl Stop {
        pub(in crate::dsp::reset::engine) const fn new(point: Point, payload: Payload) -> Self {
            Self { point, payload }
        }

        pub(in crate::dsp::reset::engine) const fn pfcs_branch(self) -> Option<PfcsBranch> {
            match self.payload {
                Payload::PfcsBranch(branch) => Some(branch),
                Payload::None => None,
            }
        }
    }

    impl fmt::Display for Stop {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(match self.point {
                Point::BeforeDescramble => "DSP D-STAR test checkpoint before descramble",
                Point::AfterScatter => "DSP D-STAR test checkpoint after scatter",
                Point::BeforePfcsBranch => "DSP D-STAR test checkpoint before PFCS branch",
            })
        }
    }

    impl std::error::Error for Stop {}

    thread_local! {
        static ARMED: Cell<Option<Point>> = const { Cell::new(None) };
    }

    pub(in crate::dsp::reset::engine) fn arm(point: Point) {
        ARMED.with(|armed| armed.set(Some(point)));
    }

    pub(in crate::dsp::reset::engine) fn disarm() {
        ARMED.with(|armed| armed.set(None));
    }

    pub(in crate::dsp::reset::engine) fn check(point: Point) -> Result<()> {
        check_payload(point, Payload::None)
    }

    pub(in crate::dsp::reset::engine) fn check_payload(
        point: Point,
        payload: Payload,
    ) -> Result<()> {
        ARMED.with(|armed| {
            if armed.get() == Some(point) {
                armed.set(None);
                Err(Stop::new(point, payload).into())
            } else {
                Ok(())
            }
        })
    }

    /// Arms a checkpoint until the guard is dropped.
    #[derive(Debug)]
    pub(in crate::dsp::reset::engine) struct Checkpoint;

    impl Checkpoint {
        /// Arm `point` and return a guard that disarms it on drop.
        #[must_use]
        pub(in crate::dsp::reset::engine) fn arm(point: Point) -> Self {
            arm(point);
            Self
        }
    }

    impl Drop for Checkpoint {
        fn drop(&mut self) {
            disarm();
        }
    }

    mod tests {
        use super::{
            Checkpoint, Payload, PfcsBranch, Point, Stop, arm, check, check_payload, disarm,
        };
        use anyhow::{Context as _, Result};

        #[test]
        fn checkpoint_is_inert_unarmed() -> Result<(), Box<dyn std::error::Error>> {
            disarm();
            check(Point::BeforeDescramble)?;
            check(Point::AfterScatter)?;
            check(Point::BeforePfcsBranch)?;
            Ok(())
        }

        #[test]
        fn checkpoint_stops_once_at_the_armed_point() -> Result<(), Box<dyn std::error::Error>> {
            disarm();
            arm(Point::BeforeDescramble);
            let error = check(Point::BeforeDescramble)
                .err()
                .context("armed checkpoint did not stop")?;
            if error.downcast_ref::<Stop>()
                != Some(&Stop::new(Point::BeforeDescramble, Payload::None))
            {
                return Err(format!("unexpected checkpoint error: {error:#}").into());
            }
            check(Point::BeforeDescramble)?;
            check(Point::AfterScatter)?;
            Ok(())
        }

        #[test]
        fn checkpoint_stops_at_pfcs_branch_with_register_payload()
        -> Result<(), Box<dyn std::error::Error>> {
            disarm();
            arm(Point::BeforePfcsBranch);
            let branch = PfcsBranch {
                a0: 1,
                a3: 0x27b0,
                a4: 0x27b0,
            };
            let error = check_payload(Point::BeforePfcsBranch, Payload::PfcsBranch(branch))
                .err()
                .context("armed PFCS branch checkpoint did not stop")?;
            let stop = error
                .downcast_ref::<Stop>()
                .context("PFCS branch checkpoint error is not a stop")?;
            if stop.point != Point::BeforePfcsBranch
                || stop.payload != Payload::PfcsBranch(branch)
                || stop.pfcs_branch() != Some(branch)
            {
                return Err(format!("unexpected PFCS branch stop: {stop:?}").into());
            }
            check(Point::BeforePfcsBranch)?;
            Ok(())
        }

        #[test]
        fn checkpoint_ignores_a_different_point() -> Result<(), Box<dyn std::error::Error>> {
            disarm();
            arm(Point::AfterScatter);
            check(Point::BeforeDescramble)?;
            check(Point::BeforePfcsBranch)?;
            let error = check(Point::AfterScatter)
                .err()
                .context("armed checkpoint did not stop after a different point")?;
            if error.downcast_ref::<Stop>() != Some(&Stop::new(Point::AfterScatter, Payload::None))
            {
                return Err(format!("unexpected checkpoint error: {error:#}").into());
            }
            Ok(())
        }

        #[test]
        fn checkpoint_guard_disarms_on_drop() -> Result<(), Box<dyn std::error::Error>> {
            disarm();
            {
                let _guard = Checkpoint::arm(Point::BeforeDescramble);
            }
            check(Point::BeforeDescramble)?;
            let result: Result<()> = (|| {
                let _guard = Checkpoint::arm(Point::AfterScatter);
                anyhow::bail!("guest error")
            })();
            let error = result.err().context("guest error was swallowed")?;
            if error.downcast_ref::<Stop>().is_some() {
                return Err(format!("checkpoint replaced the guest error: {error:#}").into());
            }
            if error.to_string() != "guest error" {
                return Err(format!("unexpected guest error: {error:#}").into());
            }
            check(Point::AfterScatter)?;
            Ok(())
        }
    }
}

const ENTRY: u32 = 0x1180_d640;
const END: u32 = 0x1180_d674;
const STEP: u32 = 7;
const COUNT: u32 = 8;
const RAM_START: u32 = 0x1180_0000;
const RAM_END: u32 = 0x1184_0000;

// The SPLOOPD marker, its parallel setup packet, the body through the
// parallel SPKERNEL, and the final store. The three SPMASK markers mask
// one L2, one L1 and one L2 setup instruction.
const SCHEDULE: &[(u32, u32, bool, bool)] = &[
    (0x1180_d640, 0x0f67, true, true),
    (0x1180_d642, 0xdb6f, true, true),
    (0x1180_d644, 0x0344_e078, false, true),
    (0x1180_d648, 0xf247, true, false),
    (0x1180_d64a, 0x1fcd, true, false),
    (0x1180_d64c, 0x2ce6, true, true),
    (0x1180_d64e, 0xf761, true, false),
    (0x1180_d650, 0x0298_3496, false, false),
    (0x1180_d654, 0x0c6e, true, false),
    (0x1180_d656, 0x2c67, true, true),
    (0x1180_d658, 0x01c0_e078, false, false),
    (0x1180_d660, 0x0c6e, true, false),
    (0x1180_d662, 0x2ce6, true, true),
    (0x1180_d664, 0x040c_1fda, false, false),
    (0x1180_d668, 0x0210_adfa, false, false),
    (0x1180_d66c, 0x0003_4000, false, true),
    (0x1180_d670, 0x0220_36b6, false, false),
];

const MASKED: &[(u32, u32)] = &[
    (0x1180_d64c, 0x2ce6),
    (0x1180_d64e, 0xf761),
    (0x1180_d656, 0x2c67),
    (0x1180_d658, 0x01c0_e078),
    (0x1180_d662, 0x2ce6),
    (0x1180_d664, 0x040c_1fda),
];

impl Cpu {
    // The guest computes A6 = A17 + A7, B7 = A4, B6 = A6 + 7,
    // A3 = A16 + A7 and B8 = A3. SPLOOPD ii=7 adds one iteration to
    // ILC = B6, so the eight-byte block is read from both ends and
    // XORed into the destination. Check the complete schedule and the
    // pointer ranges before the first store.
    pub(super) fn dstar_loop(&mut self) -> Result<()> {
        ensure!(
            self.pc == ENTRY,
            "unexpected DSP D-STAR loop at {:#010x}",
            self.pc
        );
        #[cfg(test)]
        checkpoint::check(checkpoint::Point::BeforeDescramble)?;
        for (index, &(address, bits, short, parallel)) in SCHEDULE.iter().enumerate() {
            let op = fetch(&self.memory.bytes, address)?;
            let next = SCHEDULE.get(index + 1).map_or(END, |&(next, ..)| next);
            ensure!(
                op.pc == address
                    && op.bits == bits
                    && op.short == short
                    && op.parallel == parallel
                    && op.next == next,
                "unexpected DSP D-STAR op at {address:#010x}"
            );
        }
        let count = self.regs.read(true, 6)?;
        ensure!(
            count == COUNT - 1,
            "unexpected DSP D-STAR loop count {count}"
        );
        let offset = self.regs.read(false, 7)?;
        ensure!(
            offset.is_multiple_of(8),
            "unaligned DSP D-STAR outer offset {offset:#010x}"
        );
        let source = self.regs.read(false, 4)?;
        let reverse = self
            .regs
            .read(false, 17)?
            .checked_add(offset)
            .context("DSP D-STAR reverse pointer overflow")?;
        let destination = self
            .regs
            .read(false, 16)?
            .checked_add(offset)
            .context("DSP D-STAR destination pointer overflow")?;
        for (base, name) in [
            (source, "source"),
            (reverse, "reverse"),
            (destination, "destination"),
        ] {
            ensure!(
                base >= RAM_START && base.checked_add(8).is_some_and(|end| end <= RAM_END),
                "unexpected DSP D-STAR {name} range {base:#010x}"
            );
        }
        self.pipeline(END, STEP, COUNT, MASKED)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Cpu, END, ENTRY, SCHEDULE,
        checkpoint::{self, Checkpoint, Payload, Point, Stop},
    };
    use crate::dsp::reset::{engine::ISSUE_LIMIT, prefix::Trace};
    use anyhow::{Context as _, Result};

    const SOURCE: u32 = 0x1182_0000;
    const REVERSE: u32 = 0x1183_0000;
    const DESTINATION: u32 = 0x1182_1000;

    fn cpu() -> Result<Cpu> {
        let mut data = vec![0; 0x3_0010];
        for (address, word) in [
            (0x1180_d640_u32, 0xdb6f_0f67_u32),
            (0x1180_d644, 0x0344_e079),
            (0x1180_d648, 0x1fcd_f247),
            (0x1180_d64c, 0xf761_2ce6),
            (0x1180_d650, 0x0298_3496),
            (0x1180_d654, 0x2c67_0c6e),
            (0x1180_d658, 0x01c0_e078),
            (0x1180_d65c, 0xe5a0_0843),
            (0x1180_d660, 0x2ce6_0c6e),
            (0x1180_d664, 0x040c_1fda),
            (0x1180_d668, 0x0210_adfa),
            (0x1180_d66c, 0x0003_4001),
            (0x1180_d670, 0x0220_36b6),
            (0x1180_d674, 0xec01_2c6e),
            (0x1180_d678, 0x2f90_6120),
            (0x1180_d67c, 0xe420_0002),
        ] {
            let offset = usize::try_from(address - 0x1180_0000)?;
            data.get_mut(offset..offset + 4)
                .context("short D-STAR image")?
                .copy_from_slice(&word.to_le_bytes());
        }
        let mut cpu = Cpu::start(
            &data,
            &Trace {
                target: ENTRY,
                ..Trace::default()
            },
        )?;
        cpu.regs.write(false, 4, SOURCE)?;
        cpu.regs.write(false, 16, DESTINATION)?;
        cpu.regs.write(false, 17, REVERSE)?;
        cpu.regs.write(false, 7, 0)?;
        cpu.regs.write(true, 6, 7)?;
        cpu.regs.ilc = 0x1234;
        cpu.memory.changes.clear();
        Ok(cpu)
    }

    #[test]
    fn dstar_loop_reads_both_ends_and_stores_the_xor() -> Result<(), Box<dyn std::error::Error>> {
        let mut cpu = cpu()?;
        for i in 0..8_u32 {
            cpu.memory.store(SOURCE + i, 1, u64::from(0x10 + 3 * i))?;
            cpu.memory.store(REVERSE + i, 1, u64::from(0x80 + 5 * i))?;
        }
        cpu.memory.changes.clear();
        cpu.dstar_loop()?;
        assert_eq!(cpu.pc, END, "wrong D-STAR return PC");
        assert_eq!(cpu.regs.ilc, 0, "ILC not cleared");
        assert_eq!(cpu.clock, 59, "wrong D-STAR loop cycles");
        assert_eq!(cpu.progress.packets, 59, "wrong D-STAR packet count");
        assert_eq!(
            cpu.regs.read(true, 7)?,
            SOURCE + 8,
            "source pointer did not advance"
        );
        assert_eq!(
            cpu.regs.read(true, 6)?,
            REVERSE - 1,
            "reverse pointer did not decrement"
        );
        assert_eq!(
            cpu.regs.read(true, 8)?,
            DESTINATION + 8,
            "destination pointer did not advance"
        );
        assert_eq!(cpu.regs.read(false, 6)?, REVERSE, "wrong reverse base");
        assert_eq!(
            cpu.regs.read(false, 3)?,
            DESTINATION,
            "wrong destination base"
        );
        for i in 0..8_u32 {
            assert_eq!(
                cpu.memory.load(DESTINATION + i, 1)?,
                u64::from((0x10 + 3 * i) ^ (0x80 + 5 * (7 - i))),
                "wrong D-STAR byte {i}"
            );
        }
        assert_eq!(
            cpu.regs.read(true, 4)?,
            (0x10 + 3 * 7) ^ 0x80,
            "wrong final XOR"
        );
        Ok(())
    }

    #[test]
    fn dstar_loop_rejects_changed_instructions_and_bad_operands()
    -> Result<(), Box<dyn std::error::Error>> {
        for (mutation, &(address, _, short, _)) in SCHEDULE.iter().enumerate() {
            let mut cpu = cpu()?;
            let width = if short { 2 } else { 4 };
            let current = cpu.memory.load(address, width)?;
            cpu.memory.store(address, width, current ^ 2)?;
            cpu.memory.changes.clear();
            assert!(
                cpu.dstar_loop().is_err(),
                "accepted changed D-STAR op {mutation}"
            );
            assert!(
                cpu.memory.changes.is_empty(),
                "changed D-STAR op {mutation} wrote memory"
            );
        }
        for mutation in 0..6 {
            let mut cpu = cpu()?;
            match mutation {
                0 => cpu.regs.write(true, 6, 6)?,
                1 => cpu.regs.write(false, 7, 4)?,
                2 => cpu.regs.write(false, 4, 0x1183_fffc)?,
                3 => cpu.regs.write(false, 16, 0x1183_fffc)?,
                4 => cpu.regs.write(false, 17, 0x1183_fffc)?,
                _ => cpu.progress.packets = ISSUE_LIMIT - 58,
            }
            cpu.memory.changes.clear();
            assert!(
                cpu.dstar_loop().is_err(),
                "accepted bad D-STAR operand {mutation}"
            );
            assert!(
                cpu.memory.changes.is_empty(),
                "bad D-STAR operand {mutation} wrote memory"
            );
        }
        Ok(())
    }

    #[test]
    fn dstar_loop_checkpoint_ignores_other_point_and_preserves_errors()
    -> Result<(), Box<dyn std::error::Error>> {
        checkpoint::disarm();
        let mut valid = cpu()?;
        {
            let _armed = Checkpoint::arm(Point::AfterScatter);
            valid.dstar_loop()?;
            let error = checkpoint::check(Point::AfterScatter)
                .err()
                .context("after-scatter checkpoint did not remain armed")?;
            if error.downcast_ref::<Stop>() != Some(&Stop::new(Point::AfterScatter, Payload::None))
            {
                return Err(format!("unexpected checkpoint error: {error:#}").into());
            }
        }
        checkpoint::check(Point::AfterScatter)?;

        let mut changed = cpu()?;
        let &(address, _, short, _) = SCHEDULE.first().context("missing D-STAR schedule")?;
        let width = if short { 2 } else { 4 };
        let current = changed.memory.load(address, width)?;
        changed.memory.store(address, width, current ^ 2)?;
        changed.memory.changes.clear();
        {
            let _armed = Checkpoint::arm(Point::AfterScatter);
            let error = changed
                .dstar_loop()
                .err()
                .context("changed D-STAR op did not fail")?;
            if error.downcast_ref::<Stop>().is_some() {
                return Err(format!("checkpoint masked the D-STAR op error: {error:#}").into());
            }
            if !changed.memory.changes.is_empty() {
                return Err("failed D-STAR loop wrote memory".into());
            }
        }
        checkpoint::check(Point::AfterScatter)?;
        Ok(())
    }
}
