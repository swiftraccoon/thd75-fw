// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Bounded, functional issue model. All operands in one execute packet
//! use the same register snapshot. No timing claims about cache or MMIO.

pub(super) mod builders;
mod compact;
mod config;
mod control;
mod ddr;
mod decode;
mod dispatch;
mod interrupt;
mod kernels;
mod mailbox;
mod post;
mod registration;
mod resources;
mod schedule;
mod service;
mod shared;
mod tasks;
mod transfer;
mod voice;
mod wrapper;

use super::{
    memory::Memory,
    packet::{BASE, Op, fetch},
    prefix::Trace,
};
use anyhow::{Context as _, Result, bail, ensure};
use std::collections::VecDeque;

#[derive(Clone, Copy, Default)]
struct Registers {
    a: [u32; 32],
    b: [u32; 32],
    tsr: u32,
    istp: u32,
    ilc: u32,
    csr: u32,
    ier: u32,
    irp: u32,
    itsr: u32,
}

impl Registers {
    fn read(&self, b: bool, reg: u32) -> Result<u32> {
        (if b { &self.b } else { &self.a })
            .get(reg as usize)
            .copied()
            .context("bad DSP register")
    }

    fn write(&mut self, b: bool, reg: u32, v: u32) -> Result<()> {
        *(if b { &mut self.b } else { &mut self.a })
            .get_mut(reg as usize)
            .context("invalid destination")? = v;
        Ok(())
    }

    fn live(&self, pred: u32) -> Result<bool> {
        let value = match pred >> 1 {
            0 if pred == 0 => return Ok(true),
            1..=3 => self.read(true, (pred >> 1) - 1)?,
            4..=5 => self.read(false, (pred >> 1) - 3)?,
            6 => self.read(false, 0)?,
            _ => bail!("unknown predicate {pred}"),
        };
        Ok((value != 0) ^ (pred & 1 != 0))
    }
}

#[derive(Clone)]
struct Load {
    due: u32,
    bank: bool,
    reg: u32,
    pair: bool,
    value: u64,
}

// Only LDNW/STNW and LDNDW/STNDW may cross an alignment boundary.
// Ordinary byte transfers need no alignment and only LDB extends the sign.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Access {
    Aligned,
    Nonaligned,
    SignedByte,
}

#[derive(Clone, Default, Debug)]
pub(in crate::dsp) struct Progress {
    pub(in crate::dsp) compact: u32,
    pub(in crate::dsp) wide: u32,
    pub(in crate::dsp) packets: u32,
    pub(in crate::dsp) copies: u32,
    pub(in crate::dsp) loops: u32,
    pub(in crate::dsp) iterations: u32,
    pub(in crate::dsp) stores: usize,
    pub(in crate::dsp) pc: u32,
    pub(in crate::dsp) stack: u32,
    pub(in crate::dsp) filled: u32,
    pub(in crate::dsp) cleared: u32,
    pub(in crate::dsp) paired: u32,
    pub(in crate::dsp) task_bytes: u32,
    pub(in crate::dsp) callbacks: Vec<u32>,
    pub(in crate::dsp) istp: u32,
    pub(in crate::dsp) routes: [u8; 12],
    pub(in crate::dsp) cache: [u32; 3],
    pub(in crate::dsp) pages: Vec<(u8, bool)>,
    pub(in crate::dsp) reads: usize,
    pub(in crate::dsp) writes: usize,
    pub(in crate::dsp) mux: [u32; 3],
    pub(in crate::dsp) ier: u32,
    pub(in crate::dsp) tasks: Vec<tasks::Task>,
    pub(in crate::dsp) ready: u32,
    pub(in crate::dsp) handoffs: Vec<schedule::Handoff>,
    pub(in crate::dsp) config_bytes: usize,
    pub(in crate::dsp) resources: Option<resources::Resources>,
    pub(in crate::dsp) ddr: Option<ddr::Ddr>,
    pub(in crate::dsp) interrupt: Option<interrupt::Trigger>,
    pub(in crate::dsp) service: Option<service::Publication>,
    pub(in crate::dsp) post: Option<post::Post>,
    pub(in crate::dsp) headers: Option<[u8; 3]>,
}

#[derive(Clone)]
pub(super) struct Cpu {
    pub(super) memory: Memory,
    pub(super) progress: Progress,
    mailbox_only: bool,
    pub(super) footer: Option<[u8; 32]>,
    pub(super) voice: Option<[u8; 34]>,
    writebacks: u32,
    signals: Option<u8>,
    completion: Option<interrupt::Completion>,
    regs: Registers,
    next: Registers,
    clock: u32,
    pc: u32,
    wait: u32,
    branches: VecDeque<(u32, u32)>,
    loads: VecDeque<Load>,
    link: Option<bool>,
    loop_start: Option<u32>,
}

const ISSUE_LIMIT: u32 = 100_000;

const fn signed(value: u32, width: u32) -> u32 {
    ((value << (32 - width)).cast_signed() >> (32 - width)).cast_unsigned()
}

impl Cpu {
    pub(super) fn start(data: &[u8], trace: &Trace) -> Result<Self> {
        // Unspecified registers start at zero in this model. Preserve
        // the link and pointers produced by the full-width reset stub.
        let mut regs = Registers::default();
        regs.write(true, 15, trace.stack)?;
        regs.write(true, 14, trace.dp)?;
        regs.write(true, 3, trace.link)?;
        regs.write(false, 4, trace.table)?;
        regs.write(false, 3, trace.target)?;
        Ok(Self {
            memory: Memory {
                bytes: data.to_vec(),
                changes: Vec::new(),
            },
            progress: Progress {
                // TI SPRUFK5A §7.5.3.1, INT4 through INT15.
                mux: [0x0706_0504, 0x0b0a_0908, 0x0f0e_0d0c],
                ..Progress::default()
            },
            mailbox_only: false,
            voice: None,
            footer: None,
            writebacks: 0,
            signals: None,
            completion: None,
            regs,
            next: regs,
            clock: 0,
            pc: trace.target,
            wait: 0,
            branches: VecDeque::new(),
            loads: VecDeque::new(),
            loop_start: None,
            link: None,
        })
    }

    // A load is visible five issue cycles after its source packet. Overlapping
    // iterations in the copy kernel can have several writes to one register.
    fn retire(&mut self) -> Result<()> {
        // A parallel MPYLI matures one cycle before a load even when
        // encoded second. A stall can pass both deadlines. Stable sorting
        // preserves issue order for writes due on the same cycle.
        if self.loads.len() > 1 {
            self.loads.make_contiguous().sort_by_key(|load| load.due);
        }
        while self.loads.front().is_some_and(|l| l.due <= self.clock) {
            let load = self.loads.pop_front().context("missing load")?;
            self.regs.write(
                load.bank,
                load.reg,
                u32::try_from(load.value & 0xffff_ffff)?,
            )?;
            if load.pair {
                self.regs
                    .write(load.bank, load.reg + 1, u32::try_from(load.value >> 32)?)?;
            }
        }
        Ok(())
    }

    // The target becomes visible after five delay slots. This path
    // also schedules a second branch inside the first branch's delay.
    fn branch(&mut self, target: u32) -> Result<()> {
        let due = self.clock + 6;
        ensure!(
            self.branches.back().is_none_or(|&(at, _)| at != due),
            "two active branches in a packet"
        );
        self.branches.push_back((due, target));
        Ok(())
    }

    fn access(
        &mut self,
        address: u32,
        width: usize,
        bank: bool,
        reg: u32,
        load: bool,
        mode: Access,
    ) -> Result<()> {
        // The isolated builder calls have no caller state beyond
        // the four mailbox bytes. Reject reads from unspecified RAM
        // and peripheral accesses before they can affect the result.
        if self.mailbox_only {
            ensure!(
                width == 1 && (builders::MAILBOX..builders::MAILBOX + 4).contains(&address),
                "unexpected DSP builder access at {address:#010x}"
            );
        }
        ensure!(
            mode == Access::Nonaligned || (address as usize).is_multiple_of(width),
            "misaligned DSP transfer of {width} bytes at {address:#010x}"
        );
        let reg = if width == 8 { reg & !1 } else { reg };
        if load {
            let raw = self.read_data(address, width)?;
            let value = if mode == Access::SignedByte {
                u64::from(signed(u32::try_from(raw)?, 8))
            } else {
                raw
            };
            self.loads.push_back(Load {
                due: self.clock + 5,
                bank,
                reg,
                pair: width == 8,
                value,
            });
            Ok(())
        } else {
            let mut v = u64::from(self.regs.read(bank, reg)?);
            if width == 8 {
                v |= u64::from(self.regs.read(bank, reg + 1)?) << 32;
            }
            self.write_data(address, width, v)
        }
    }

    fn operation(&mut self, insn: Op) -> Result<()> {
        let pending = self.loads.len();
        if insn.short {
            self.compact(insn)?;
        } else {
            self.wide(insn)?;
        }
        // SPRUFE8B Table 3-14. PROT delays every active load,
        // including compact pops. MPYLI also enqueues a result, but
        // its deadline is one cycle earlier and it never stalls here.
        if insn.header & 0x0010_0000 != 0
            && self.loads.len() > pending
            && self
                .loads
                .back()
                .is_some_and(|load| load.due == self.clock + 5)
        {
            self.wait = self.wait.max(4);
        }
        Ok(())
    }

    fn check_budget(&self, packets: u32) -> Result<()> {
        ensure!(
            self.progress
                .packets
                .checked_add(packets)
                .is_some_and(|total| total <= ISSUE_LIMIT),
            "DSP issue budget exhausted"
        );
        Ok(())
    }

    fn issue(&mut self) -> Result<()> {
        self.check_budget(1)?;
        self.retire()?;
        if self.pc == 0x1181_fdf8 {
            return self.voice_loop();
        }
        if matches!(self.pc, 0x8000_4148 | 0x8000_4248) {
            return self.wrapper_loop();
        }
        if matches!(
            self.pc,
            0x8000_2010 | 0x8000_30d6 | 0x8000_22e2 | 0x8000_2368 | 0x1182_834c
        ) {
            return self.shared_loop();
        }
        self.next = self.regs;
        self.wait = 0;
        self.progress.packets += 1;
        for _ in 0..8 {
            let pc = self.pc;
            let op = fetch(&self.memory.bytes, pc).with_context(|| format!("fetch {pc:#010x}"))?;
            self.pc = op.next;
            self.operation(op)
                .with_context(|| format!("DSP instruction at {pc:#010x} ({:#x})", op.bits))?;
            if !op.parallel {
                if let Some(bank) = self.link.take() {
                    self.next.write(bank, 3, self.pc)?;
                }
                self.clock += 1 + self.wait;
                if let Some(&(due, target)) = self.branches.front()
                    && due <= self.clock
                {
                    self.clock = due;
                    let _branch = self.branches.pop_front();
                    self.pc = target;
                    // The short-copy return matures on the SPLOOP packet.
                    self.loop_start = None;
                }
                self.regs = self.next;
                if let Some(start) = self.loop_start.take() {
                    ensure!(start == self.pc, "unexpected SPLOOP length");
                    if start == 0x1182_25c4 {
                        self.double_loop()?;
                    } else if matches!(start, 0x1181_c6a8 | 0x1182_6eb8 | 0x1182_838e) {
                        self.clear_loop()?;
                    } else {
                        self.copy_loop()?;
                    }
                }
                return Ok(());
            }
        }
        bail!("DSP execute packet too long")
    }

    pub(super) fn until(&mut self, target: u32) -> Result<()> {
        while self.pc != target {
            if self.pc == 0x1182_4ac0 {
                self.progress.copies += 1;
            }
            self.issue()?;
        }
        self.retire()?;
        Ok(())
    }

    fn start_tasks(&mut self) -> Result<()> {
        // The first read of INTMUX1 is predicated. Its parallel EXTU
        // overwrites A5, so check the address before issuing the packet.
        self.until(0x1182_0f10)?;
        // SPLOOPW 9 must cover the entire reserved startup stack
        // without gaps. Later calls can overwrite the same bytes.
        let markers = self.memory.changes.iter().filter_map(|&(address, byte)| {
            ((0x1183_d610..0x1183_e5bc).contains(&address) && byte == 0xbe).then_some(address)
        });
        ensure!(
            self.progress.filled == 4012 && markers.eq(0x1183_d610..0x1183_e5bc),
            "incomplete DSP startup stack fill"
        );
        let load = fetch(&self.memory.bytes, self.pc)?;
        ensure!(
            load.bits == 0xc314_0264
                && load.parallel
                && self.regs.live(load.bits >> 28)?
                && self.regs.read(false, 5)? == 0x0180_0104,
            "unexpected interrupt selector read"
        );
        self.until(0x1181_c7a4)?;
        for (i, v) in self.progress.routes.iter_mut().enumerate() {
            *v = u8::try_from(self.memory.load(0x1183_a12c + u32::try_from(i)?, 1)?)?;
        }
        ensure!(
            self.progress
                .mux
                .iter()
                .flat_map(|v| v.to_le_bytes())
                .eq(self.progress.routes),
            "interrupt selectors disagree with guest table"
        );
        self.until(0x1181_5920)?;
        ensure!(
            self.progress.callbacks.last() == Some(&self.pc)
                && self.regs.read(true, 3)? == 0x1181_c7a4
                && self.loads.is_empty()
                && self.branches.is_empty(),
            "incomplete DSP startup handoff"
        );
        ensure!(
            self.progress.pages.iter().map(|&(n, _)| n).eq(16..=255),
            "incomplete DSP memory attribute setup"
        );
        self.progress.tasks = tasks::inspect(&self.memory, self.progress.task_bytes)?;
        self.progress.ready = u32::try_from(self.memory.load(0x1183_a6d8, 4)?)?;
        self.progress.ier = self.regs.ier;
        self.progress.istp = self.regs.istp;
        self.schedule()
    }

    pub(super) fn startup(mut self) -> Result<Progress> {
        self.start_tasks()?;
        // Both experiments start from the resource return, with their
        // own copy of RAM. Neither can affect the uninterrupted trace.
        if let Some(post) = &self.progress.post {
            let service = self
                .clone()
                .service(post)
                .context("isolated DSP service call")?;
            if self
                .progress
                .handoffs
                .iter()
                .any(|h| h.wait.as_ref().is_some_and(|w| w.mailbox == 0x1183_a258))
            {
                if self.progress.routes.get(4) == Some(&8) {
                    self.progress.interrupt = Some(
                        self.clone()
                            .trigger(post)
                            .context("DSP completion interrupt")?,
                    );
                }
                self.progress.ddr = Some(self.ddr().context("DSP DDR dispatch")?);
            }
            self.progress.service = Some(service);
        }
        self.progress.pc = self.pc;
        self.progress.stack = self.regs.read(true, 15)?;
        self.progress.stores = self.memory.changes.len();
        Ok(self.progress)
    }
}

#[cfg(test)]
mod tests;
