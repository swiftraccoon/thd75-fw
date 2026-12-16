// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Execute only the full-width subset reached by the V1.03 reset stub.
//! End at the first compact packet. No memory stores or I/O are modeled.

use super::word;
use anyhow::{Context as _, Result, bail, ensure};

const BASE: u32 = 0x1180_0000;

#[derive(Debug, Clone, Copy, Default)]
struct Registers {
    a0: Option<bool>,
    a3: Option<u32>,
    a4: Option<u32>,
    b0: Option<u32>,
    b3: Option<u32>,
    b4: Option<u32>,
    b14: Option<u32>,
    b15: Option<u32>,
}

#[derive(Debug, Default)]
pub(in crate::dsp) struct Trace {
    pub(in crate::dsp) stack: u32,
    pub(super) link: u32,
    pub(in crate::dsp) dp: u32,
    pub(in crate::dsp) target: u32,
    pub(in crate::dsp) table: u32,
    pub(in crate::dsp) executed: u32,
}

impl Registers {
    fn predicate(self, code: u32) -> Result<bool> {
        match code {
            0 => Ok(true),
            12 | 13 => Ok(self.a0.context("missing DSP predicate A0")? == (code == 12)),
            _ => bail!("unsupported DSP predicate {code}"),
        }
    }

    fn load(&mut self, opcode: u32) -> Result<()> {
        // Both halves must name the same side and destination. A low
        // half alone sign extends, while MVKH preserves the low bits.
        let dest = match (opcode >> 23, opcode & 2) {
            (3, 0) => &mut self.a3,
            (4, 0) => &mut self.a4,
            (14, 2) => &mut self.b14,
            (15, 2) => &mut self.b15,
            _ => bail!("unmodeled DSP register in {opcode:#010x}"),
        };
        let high = (opcode << 9) & 0xffff_0000;
        *dest = Some(if opcode & 0x40 == 0 {
            (high.cast_signed() >> 16).cast_unsigned()
        } else {
            high | (dest.context("MVKH before MVK")? & 0xffff)
        });
        Ok(())
    }
}

#[derive(Debug, Default)]
struct Packet {
    branch: Option<u32>,
    nops: u32,
    executed: u32,
}

impl Packet {
    fn instruction(&mut self, opcode: u32, base: u32, regs: &mut Registers) -> Result<()> {
        self.executed += 1;
        match opcode {
            0xa35a => regs.b0 = Some(0), // ZERO.L2
            0x0200_a35a => regs.b4 = Some(0),
            // MVC writes are sinks. No later instruction in this prefix
            // reads a control register. Require a defined zero source.
            0x0200_03a2 | 0x0080_03a2 => ensure!(regs.b0 == Some(0), "expected B0=0"),
            0x0910_03a2 | 0x0a10_03a2 => ensure!(regs.b4 == Some(0), "expected B4=0"),
            0x07bf_09f2 => regs.b15 = Some(regs.b15.context("missing B15")? & !7),
            0x000c_2a58 => regs.a0 = Some(regs.a3.context("missing A3")? == 1),
            0x2000 => self.nops = 1, // NOP 2
            0x000c_1362 => self.branch = Some(regs.a3.context("missing A3 branch target")?),
            0x008c_a362 => {
                self.branch = Some(regs.b3.context("missing B3 return")?);
                self.nops = 5; // BNOP B3,5
            }
            op if op & 0x3c == 0x28 => regs.load(op)?,
            // Only positive packet-relative displacements occur here.
            op if op & 0x0800_007e == 0x12 => self.branch = Some(base + ((op >> 7) * 4)),
            op if op & 0x0fc0_1ffe == 0x0180_0162 => {
                regs.b3 = Some(base + ((op >> 16) & 63) * 4);
                self.nops = (op >> 13) & 7; // ADDKPC B3
            }
            _ => bail!("unsupported DSP instruction {opcode:#010x}"),
        }
        Ok(())
    }
}

// In both parallel packets only one operation can be live on the stock
// path. Stop on any true parallel dependency instead of serializing it.
fn issue(data: &[u8], pc: &mut u32, regs: &mut Registers) -> Result<Packet> {
    let base = *pc & !31;
    // All predicates in one packet see the previous register state.
    let before = *regs;
    let mut packet = Packet::default();
    for _ in 0..2 {
        ensure!(
            *pc < BASE + 0x40000,
            "DSP issue packet crosses the L2 boundary"
        );
        let instruction = word(data, (*pc - BASE) as usize)?;
        if before.predicate(instruction >> 28)? {
            ensure!(packet.executed == 0, "unsupported parallel DSP operations");
            packet.instruction(instruction & 0x0fff_fffe, base, regs)?;
        }
        *pc += 4;
        if instruction & 1 == 0 {
            return Ok(packet);
        }
    }
    bail!("unsupported DSP packet width")
}

pub(super) fn run(data: &[u8], entry: u32) -> Result<Trace> {
    ensure!(entry == BASE, "unsupported DSP entry {entry:#x}");
    let mut pc = entry;
    let mut regs = Registers::default();
    let mut delayed: Option<(u32, u32)> = None;
    let mut executed = 0;
    for _ in 0..64 {
        ensure!(
            (BASE..BASE + 0x40000).contains(&pc) && pc.is_multiple_of(4),
            "DSP reset left L2 at {pc:#x}"
        );
        let header = word(data, ((pc - BASE) | 0x1c) as usize)?;
        if header >> 28 == 14 {
            ensure!(
                delayed.is_none() && pc == 0x1182_0b40 && header == 0xe160_0080,
                "unsupported DSP packet at {pc:#x}"
            );
            return Ok(Trace {
                target: pc,
                link: regs.b3.context("missing DSP link")?,
                executed,
                stack: regs.b15.context("missing DSP stack")?,
                dp: regs.b14.context("missing DSP data pointer")?,
                table: regs.a4.context("missing DSP initializer pointer")?,
            });
        }
        let packet = issue(data, &mut pc, &mut regs)?;
        executed += packet.executed;
        // The transfer occurs after five delay slots. NOP counts on
        // ADDKPC and BNOP consume those slots without fetching words.
        if let Some(target) = packet.branch {
            ensure!(delayed.is_none(), "overlapping DSP reset branches");
            delayed = Some((target, 6));
        }
        if let Some((target, remaining)) = delayed {
            let left = remaining
                .checked_sub(packet.nops + 1)
                .context("DSP branch crossed in packet")?;
            if left == 0 {
                pc = target;
                delayed = None;
            } else {
                delayed = Some((target, left));
            }
        }
    }
    bail!("DSP reset exceeded 64 issue packets")
}
