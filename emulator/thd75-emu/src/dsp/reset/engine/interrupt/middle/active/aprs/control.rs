// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! APRS 9600 control-call loop at 0x1181d34a.
//!
//! TI SPRUFE8B §7.5.1/§7.9.3: the SPLOOPD marker at 0x1181d34a starts an
//! II=5 loop. The setup packet loads ILC from A3 and copies B4 to A7.
//! Seven compact SPMASK instructions merge one-time pointer setup into
//! the first iteration; the remaining loads, shifts and stores repeat.
//! The body interleaves four halfwords from A and four from B into each
//! 16-byte output block.

use super::Cpu;
use crate::dsp::reset::packet::{Op, fetch, spmask};
use anyhow::{Context as _, Result, bail, ensure};

// SPLOOPD marker, end PC after the final store, and iteration interval.
const MARKER: u32 = 0x1181_d34a;
const END: u32 = 0x1181_d3d0;
const STEP: u32 = 5;

// Every instruction from the SPLOOPD marker through the parallel
// SPKERNEL and final store. Each entry names its expected PC, opcode
// bits, compact and parallel flags, and exact header. The next entry's
// PC is the expected next PC. The compact headers are exact so layout,
// expansion (including PROT), and p-bits are all checked before any
// write.
pub(super) struct ControlOp {
    pub(super) pc: u32,
    pub(super) bits: u32,
    pub(super) short: bool,
    pub(super) parallel: bool,
    pub(super) header: u32,
}

pub(super) const SCHEDULE: &[ControlOp] = &[
    ControlOp {
        pc: 0x1181_d34a,
        bits: 0x0000_0e67,
        short: true,
        parallel: true,
        header: 0xe2a0_0220,
    },
    ControlOp {
        pc: 0x1181_d34c,
        bits: 0x068c_13a2,
        short: false,
        parallel: true,
        header: 0xe2a0_0220,
    },
    ControlOp {
        pc: 0x1181_d350,
        bits: 0x0000_f246,
        short: true,
        parallel: false,
        header: 0xe2a0_0220,
    },
    ControlOp {
        pc: 0x1181_d352,
        bits: 0x0000_ac66,
        short: true,
        parallel: true,
        header: 0xe2a0_0220,
    },
    ControlOp {
        pc: 0x1181_d354,
        bits: 0x0086_09c2,
        short: false,
        parallel: true,
        header: 0xe2a0_0220,
    },
    ControlOp {
        pc: 0x1181_d358,
        bits: 0x041c_3764,
        short: false,
        parallel: false,
        header: 0xe2a0_0220,
    },
    ControlOp {
        pc: 0x1181_d360,
        bits: 0x0818_37e6,
        short: false,
        parallel: false,
        header: 0xebc0_1374,
    },
    ControlOp {
        pc: 0x1181_d364,
        bits: 0x0000_2c67,
        short: true,
        parallel: true,
        header: 0xebc0_1374,
    },
    ControlOp {
        pc: 0x1181_d366,
        bits: 0x0000_d0c6,
        short: true,
        parallel: false,
        header: 0xebc0_1374,
    },
    ControlOp {
        pc: 0x1181_d368,
        bits: 0x0000_2de7,
        short: true,
        parallel: true,
        header: 0xebc0_1374,
    },
    ControlOp {
        pc: 0x1181_d36a,
        bits: 0x0000_24c7,
        short: true,
        parallel: true,
        header: 0xebc0_1374,
    },
    ControlOp {
        pc: 0x1181_d36c,
        bits: 0x0000_90c6,
        short: true,
        parallel: true,
        header: 0xebc0_1374,
    },
    ControlOp {
        pc: 0x1181_d36e,
        bits: 0x0000_df2e,
        short: true,
        parallel: false,
        header: 0xebc0_1374,
    },
    ControlOp {
        pc: 0x1181_d370,
        bits: 0x0000_2fe7,
        short: true,
        parallel: true,
        header: 0xebc0_1374,
    },
    ControlOp {
        pc: 0x1181_d372,
        bits: 0x0000_e0c7,
        short: true,
        parallel: true,
        header: 0xebc0_1374,
    },
    ControlOp {
        pc: 0x1181_d374,
        bits: 0x0480_0e52,
        short: false,
        parallel: true,
        header: 0xebc0_1374,
    },
    ControlOp {
        pc: 0x1181_d378,
        bits: 0x0000_70c6,
        short: true,
        parallel: true,
        header: 0xebc0_1374,
    },
    ControlOp {
        pc: 0x1181_d37a,
        bits: 0x0000_d62e,
        short: true,
        parallel: false,
        header: 0xebc0_1374,
    },
    ControlOp {
        pc: 0x1181_d380,
        bits: 0x0000_2fe7,
        short: true,
        parallel: true,
        header: 0xe5e0_08ef,
    },
    ControlOp {
        pc: 0x1181_d382,
        bits: 0x0000_97af,
        short: true,
        parallel: true,
        header: 0xe5e0_08ef,
    },
    ControlOp {
        pc: 0x1181_d384,
        bits: 0x0000_80c7,
        short: true,
        parallel: true,
        header: 0xe5e0_08ef,
    },
    ControlOp {
        pc: 0x1181_d386,
        bits: 0x0000_b0c6,
        short: true,
        parallel: true,
        header: 0xe5e0_08ef,
    },
    ControlOp {
        pc: 0x1181_d388,
        bits: 0x0000_55ae,
        short: true,
        parallel: false,
        header: 0xe5e0_08ef,
    },
    ControlOp {
        pc: 0x1181_d38a,
        bits: 0x0000_2fe6,
        short: true,
        parallel: true,
        header: 0xe5e0_08ef,
    },
    ControlOp {
        pc: 0x1181_d38c,
        bits: 0x0000_04c7,
        short: true,
        parallel: true,
        header: 0xe5e0_08ef,
    },
    ControlOp {
        pc: 0x1181_d38e,
        bits: 0x0000_162f,
        short: true,
        parallel: true,
        header: 0xe5e0_08ef,
    },
    ControlOp {
        pc: 0x1181_d390,
        bits: 0x040d_1654,
        short: false,
        parallel: true,
        header: 0xe5e0_08ef,
    },
    ControlOp {
        pc: 0x1181_d394,
        bits: 0x0000_5eae,
        short: true,
        parallel: false,
        header: 0xe5e0_08ef,
    },
    ControlOp {
        pc: 0x1181_d396,
        bits: 0x0000_2e66,
        short: true,
        parallel: true,
        header: 0xe5e0_08ef,
    },
    ControlOp {
        pc: 0x1181_d398,
        bits: 0x0400_0c52,
        short: false,
        parallel: true,
        header: 0xe5e0_08ef,
    },
    ControlOp {
        pc: 0x1181_d3a0,
        bits: 0x0811_16d6,
        short: false,
        parallel: true,
        header: 0,
    },
    ControlOp {
        pc: 0x1181_d3a4,
        bits: 0x0495_1654,
        short: false,
        parallel: true,
        header: 0,
    },
    ControlOp {
        pc: 0x1181_d3a8,
        bits: 0x0422_0da0,
        short: false,
        parallel: false,
        header: 0,
    },
    ControlOp {
        pc: 0x1181_d3ac,
        bits: 0x08a1_16d6,
        short: false,
        parallel: true,
        header: 0,
    },
    ControlOp {
        pc: 0x1181_d3b0,
        bits: 0x02c2_0da2,
        short: false,
        parallel: true,
        header: 0,
    },
    ControlOp {
        pc: 0x1181_d3b4,
        bits: 0x0411_1654,
        short: false,
        parallel: true,
        header: 0,
    },
    ControlOp {
        pc: 0x1181_d3b8,
        bits: 0x0426_0da0,
        short: false,
        parallel: false,
        header: 0,
    },
    ControlOp {
        pc: 0x1181_d3bc,
        bits: 0x029d_16d6,
        short: false,
        parallel: true,
        header: 0,
    },
    ControlOp {
        pc: 0x1181_d3c0,
        bits: 0x02c6_0da2,
        short: false,
        parallel: true,
        header: 0,
    },
    ControlOp {
        pc: 0x1181_d3c4,
        bits: 0x0419_1654,
        short: false,
        parallel: false,
        header: 0,
    },
    ControlOp {
        pc: 0x1181_d3c8,
        bits: 0x0003_4000,
        short: false,
        parallel: true,
        header: 0,
    },
    ControlOp {
        pc: 0x1181_d3cc,
        bits: 0x02a5_16d6,
        short: false,
        parallel: false,
        header: 0,
    },
];

// Compact SPMASK unit bits (TI SPRUFE8B Figure H-8): D2, D1, S2, S1,
// L2, L1. The compact SPMASK instruction supports only these six units.
const MASK_D2: u32 = 1 << 15;
const MASK_D1: u32 = 1 << 14;
const MASK_S2: u32 = 1 << 9;
const MASK_S1: u32 = 1 << 8;
const MASK_L2: u32 = 1 << 7;
const MASK_L1: u32 = 1 << 0;
const MASK_UNITS: u32 = MASK_D2 | MASK_D1 | MASK_S2 | MASK_S1 | MASK_L2 | MASK_L1;

const fn is_mask(op: Op) -> bool {
    op.short && spmask(op.bits)
}

const fn is_kernel(op: Op) -> bool {
    !op.short && op.bits == 0x0003_4000
}

// Return the compact SPMASK unit bit for the instruction's functional
// unit. SPMASK and SPKERNEL have no unit. The exact schedule table
// above fixes each opcode, so this only classifies the verified forms.
fn unit_bit(op: Op) -> Result<Option<u32>> {
    if is_mask(op) || is_kernel(op) {
        return Ok(None);
    }
    if op.short {
        if op.bits & 0x26 == 6 && op.bits & 0x18 != 0x18 {
            // Compact MV (Figure G-1/G-2): unit in bits 4:3, side in bit 0.
            let unit = (op.bits >> 3) & 3;
            let side = op.bits & 1;
            let bit = match (unit, side) {
                (0, 0) => MASK_L1,
                (0, 1) => MASK_L2,
                (1, 0) => MASK_S1,
                (1, 1) => MASK_S2,
                (2, 0) => MASK_D1,
                (2, 1) => MASK_D2,
                _ => bail!("unknown compact MV unit at {:#010x}", op.pc),
            };
            return Ok(Some(bit));
        }
        if op.bits & 0x47e == 0x42e {
            // Compact Sx5 ADDK (Figure F-30): .S unit, side in bit 0.
            return Ok(Some(if op.bits & 1 == 0 { MASK_S1 } else { MASK_S2 }));
        }
        bail!("unknown compact instruction unit at {:#010x}", op.pc);
    }
    if op.bits & 0x7c == 0x40 {
        // C-1 .D unit 1/2 sources (Figure C-1): side in bit 1.
        return Ok(Some(if op.bits & 2 == 0 { MASK_D1 } else { MASK_D2 }));
    }
    if op.bits & 0xc == 4 {
        // C-4 load/store (Figure C-4): .D unit selected by y (bit 7).
        return Ok(Some(if op.bits & 0x80 == 0 {
            MASK_D1
        } else {
            MASK_D2
        }));
    }
    if op.bits & 0x3c == 0x20 {
        // F-1 .S unit 1/2 sources (Figure F-1): side in bit 1.
        return Ok(Some(if op.bits & 2 == 0 { MASK_S1 } else { MASK_S2 }));
    }
    if op.bits & 0x7c == 0x50 {
        // F-3 ADDK (Figure F-3): .S unit, side in bit 1.
        return Ok(Some(if op.bits & 2 == 0 { MASK_S1 } else { MASK_S2 }));
    }
    bail!("unknown wide instruction unit at {:#010x}", op.pc);
}

fn readable(address: u32, width: usize) -> bool {
    crate::dsp::COPIES.iter().any(|&(base, _, size)| {
        let Some(relative) = u64::from(address).checked_sub(base) else {
            return false;
        };
        let Ok(relative) = usize::try_from(relative) else {
            return false;
        };
        relative.checked_add(width).is_some_and(|end| end <= size)
    })
}

fn writable(address: u32, width: usize) -> bool {
    crate::dsp::COPIES.iter().take(2).any(|&(base, _, size)| {
        let Some(relative) = u64::from(address).checked_sub(base) else {
            return false;
        };
        let Ok(relative) = usize::try_from(relative) else {
            return false;
        };
        relative.checked_add(width).is_some_and(|end| end <= size)
    })
}

// Derive the SPMASK one-shot list from the unit masks. Each compact
// SPMASK must be first in its execute packet, and every unit bit it
// names must select an instruction in that packet.
fn control_masked(ops: &[Op]) -> Result<Vec<(u32, u32)>> {
    let mut masked = Vec::new();
    let mut start = 0;
    while start < ops.len() {
        let mut end = start;
        while ops
            .get(end)
            .context("short DSP APRS control packet")?
            .parallel
        {
            end += 1;
            ensure!(end < ops.len(), "unterminated DSP APRS control packet");
        }
        let packet = ops
            .get(start..=end)
            .context("short DSP APRS control packet")?;
        let masks: Vec<Op> = packet.iter().copied().filter(|op| is_mask(*op)).collect();
        ensure!(masks.len() <= 1, "multiple DSP APRS control SPMASK");
        if let Some(&mask_op) = masks.first() {
            ensure!(
                packet.first().is_some_and(|op| op.pc == mask_op.pc),
                "DSP APRS control SPMASK is not first"
            );
            ensure!(
                !packet.iter().any(|op| is_kernel(*op)),
                "DSP APRS control SPMASK with SPKERNEL"
            );
            let mask_bits = mask_op.bits & MASK_UNITS;
            let mut present = 0_u32;
            for &op in packet {
                if op.pc == mask_op.pc {
                    continue;
                }
                if let Some(bit) = unit_bit(op)? {
                    present |= bit;
                }
            }
            ensure!(
                mask_bits & !present == 0,
                "unused DSP APRS control SPMASK unit at {:#010x}",
                mask_op.pc
            );
            masked.push((mask_op.pc, mask_op.bits));
            for &op in packet {
                if op.pc == mask_op.pc {
                    continue;
                }
                if let Some(bit) = unit_bit(op)?
                    && mask_bits & bit != 0
                {
                    masked.push((op.pc, op.bits));
                }
            }
        }
        start = end + 1;
    }
    Ok(masked)
}

impl Cpu {
    fn control_schedule(&self) -> Result<Vec<Op>> {
        let mut ops = Vec::with_capacity(SCHEDULE.len());
        for (index, entry) in SCHEDULE.iter().enumerate() {
            let op = fetch(&self.memory.bytes, entry.pc)?;
            let next = SCHEDULE.get(index + 1).map_or(END, |next| next.pc);
            ensure!(
                op.pc == entry.pc
                    && op.bits == entry.bits
                    && op.short == entry.short
                    && op.parallel == entry.parallel
                    && op.header == entry.header
                    && op.next == next,
                "unexpected DSP APRS control op at {:#010x}",
                entry.pc
            );
            ensure!(
                op.header & 0x0010_0000 == 0,
                "unexpected DSP APRS control PROT at {:#010x}",
                entry.pc
            );
            ops.push(op);
        }
        Ok(ops)
    }

    fn control_guards(&self, count: u32) -> Result<()> {
        let b4 = self.regs.read(true, 4)?;
        let b6 = self.regs.read(true, 6)?;
        let b1 = self.regs.read(true, 1)?;
        ensure!(
            b4.is_multiple_of(8) && b6.is_multiple_of(8),
            "misaligned DSP APRS control source {b4:#010x}/{b6:#010x}"
        );
        ensure!(
            b1.is_multiple_of(2) && b1.checked_sub(16).is_some(),
            "misaligned DSP APRS control destination {b1:#010x}"
        );
        let source_bytes = count
            .checked_mul(8)
            .context("DSP APRS control source size overflow")?;
        ensure!(
            b4.checked_add(source_bytes).is_some() && b6.checked_add(source_bytes).is_some(),
            "DSP APRS control source overflow"
        );
        for k in 0..count {
            let offset = k
                .checked_mul(8)
                .context("DSP APRS control source offset overflow")?;
            ensure!(
                readable(b4.wrapping_add(offset), 8) && readable(b6.wrapping_add(offset), 8),
                "unmapped DSP APRS control source"
            );
        }
        let destination_bytes = count
            .checked_mul(16)
            .context("DSP APRS control destination size overflow")?;
        for delta in [0_u32, 2, 4, 6, 8, 10, 12, 14] {
            let base = b1
                .checked_add(delta)
                .context("DSP APRS control destination overflow")?;
            ensure!(
                base.checked_add(destination_bytes).is_some(),
                "DSP APRS control destination overflow"
            );
            for k in 0..count {
                let offset = k
                    .checked_mul(16)
                    .context("DSP APRS control destination offset overflow")?;
                ensure!(
                    writable(base.wrapping_add(offset), 2),
                    "unmapped DSP APRS control destination"
                );
            }
        }
        Ok(())
    }

    // The guest reaches the SPLOOPD marker at 0x1181d34a. Verify the
    // complete schedule, the SPMASK unit masks, the count and the
    // source/destination ranges before the setup packet or body writes.
    pub(in crate::dsp::reset::engine) fn aprs_control_loop(&mut self) -> Result<()> {
        ensure!(self.pc == MARKER, "unexpected DSP APRS control loop entry");
        self.check_loop_entry()?;
        let ops = self.control_schedule()?;
        let masked = control_masked(&ops)?;
        let a3 = self.regs.read(false, 3)?;
        ensure!(a3 == 5, "unexpected DSP APRS control loop count {a3}");
        let count = a3
            .checked_add(1)
            .context("DSP APRS control loop count overflow")?;
        self.control_guards(count)?;
        self.pipeline(END, STEP, count, &masked)
    }
}
