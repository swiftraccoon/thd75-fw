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
mod dstar;
mod equalizer;
mod float;
mod interrupt;
pub(crate) use interrupt::Link;
mod kernels;
mod mailbox;
mod pins;
mod pipeline;
pub(crate) use pins::Pins;
mod post;
mod power;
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
    memory::{APRS_RING_END, Memory},
    packet::{BASE, Op, fetch},
    prefix::Trace,
};
use anyhow::{Context as _, Result, bail, ensure};
use std::collections::VecDeque;

#[derive(Clone, Copy, Default)]
struct Registers {
    a: [u32; 32],
    b: [u32; 32],
    // The packet's write mask, A0..A31 followed by B0..B31.
    changed: u64,
    tsr: u32,
    istp: u32,
    ilc: u32,
    fadcr: u32,
    csr: u32,
    ier: u32,
    irp: u32,
    itsr: u32,
}

impl Registers {
    const fn copy_control(&mut self, source: &Self) {
        self.tsr = source.tsr;
        self.istp = source.istp;
        self.ilc = source.ilc;
        self.fadcr = source.fadcr;
        self.csr = source.csr;
        self.ier = source.ier;
        self.irp = source.irp;
        self.itsr = source.itsr;
    }

    #[inline]
    fn read(&self, b: bool, reg: u32) -> Result<u32> {
        (if b { &self.b } else { &self.a })
            .get(reg as usize)
            .copied()
            .context("bad DSP register")
    }

    #[inline]
    fn write(&mut self, b: bool, reg: u32, v: u32) -> Result<()> {
        *(if b { &mut self.b } else { &mut self.a })
            .get_mut(reg as usize)
            .context("invalid destination")? = v;
        self.changed |= 1 << (u32::from(b) * 32 + reg);
        Ok(())
    }

    #[inline]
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

// A parallel MPYLI matures one cycle before a load even when encoded
// second. Most deadlines arrive in order, so only insert on an inversion.
// Keep ties in issue order.
#[derive(Default, Clone)]
struct Pending {
    ordered: VecDeque<Load>,
}

impl Pending {
    #[inline]
    fn push_back(&mut self, load: Load) {
        if self
            .ordered
            .back()
            .is_some_and(|entry| entry.due > load.due)
        {
            let index = self.ordered.partition_point(|entry| entry.due <= load.due);
            self.ordered.insert(index, load);
        } else {
            self.ordered.push_back(load);
        }
    }

    fn iter(&self) -> impl Iterator<Item = &Load> {
        self.ordered.iter()
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.ordered.len()
    }

    fn is_empty(&self) -> bool {
        self.ordered.is_empty()
    }
}

// Saturating instructions set CSR.SAT one cycle after writing their
// result. Keep each pending set in deadline order, preserving issue
// order for equal deadlines, so an MVC clear sees the same-cycle set.
#[derive(Default, Clone)]
struct Saturations {
    ordered: VecDeque<u32>,
}

impl Saturations {
    const LIMIT: usize = 64;

    fn push_back(&mut self, due: u32) -> Result<()> {
        ensure!(
            self.ordered.len() < Self::LIMIT,
            "DSP saturation queue overflow"
        );
        if self.ordered.back().is_some_and(|&last| last > due) {
            let index = self.ordered.partition_point(|&entry| entry <= due);
            self.ordered.insert(index, due);
        } else {
            self.ordered.push_back(due);
        }
        Ok(())
    }

    fn retire(&mut self, clock: u32) -> bool {
        let mut set = false;
        while self.ordered.front().is_some_and(|&due| due <= clock) {
            let _ = self.ordered.pop_front();
            set = true;
        }
        set
    }

    fn flush(&mut self) -> bool {
        let set = !self.ordered.is_empty();
        self.ordered.clear();
        set
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.ordered.len()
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
// Ordinary byte transfers need no alignment. LDB and LDH sign extend.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Access {
    Aligned,
    Nonaligned,
    SignedByte,
    SignedHalfword,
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
    pub(in crate::dsp) tables: Option<[String; 2]>,
    pub(in crate::dsp) serial: Vec<u32>,
    pub(in crate::dsp) devices: Option<(Pins, u32)>,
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
    dma: Option<registration::Dma>,
    tail: Option<interrupt::tail::Tail>,
    delay_groups: u32,
    exited: Vec<usize>,
    port: pins::Port,
    ddr_scratch: bool,
    pub(super) footer: Option<[u8; 32]>,
    pub(super) resource: Option<std::rc::Rc<[u8]>>,
    #[cfg(test)]
    resource_copy: Option<resources::CopyTrace>,
    pub(super) voice: Option<[u8; 34]>,
    // Independent copies of the guest's unconsumed service rows. A later
    // interrupt must publish exactly the bytes the receiver enqueued.
    unconsumed: VecDeque<[u8; 20]>,
    writebacks: u32,
    saver_writebacks: u32,
    signals: Option<u8>,
    command_signal: Option<interrupt::Signal>,
    completion: Option<interrupt::Completion>,
    regs: Registers,
    next: Registers,
    clock: u32,
    pc: u32,
    wait: u32,
    protect_load: bool,
    branches: VecDeque<(u32, u32)>,
    loads: Pending,
    saturations: Saturations,
    link: Option<bool>,
    loop_start: Option<u32>,
}

// Bound the entire path including startup, the tagged receive run,
// both retune countdowns and 32 open-channel audio interrupts.
const ISSUE_LIMIT: u32 = 1_250_000;

const fn signed(value: u32, width: u32) -> u32 {
    ((value << (32 - width)).cast_signed() >> (32 - width)).cast_unsigned()
}

const CSR_SAT: u32 = 1 << 9;

impl Cpu {
    // All instructions in a packet read regs and stage writes in next.
    // A register that was not written by this packet can stay in place.
    const fn begin_writes(&mut self) {
        self.next.changed = 0;
        self.next.copy_control(&self.regs);
    }

    fn commit(&mut self) -> Result<()> {
        // TI SPRUFE8B Table 2-9: MVC can clear CSR.SAT but cannot set it;
        // only a functional unit sets it. Retired SAT updates live in regs.
        let sat = self.regs.csr & self.next.csr & CSR_SAT;
        self.regs.copy_control(&self.next);
        self.regs.csr = (self.regs.csr & !CSR_SAT) | sat;
        let mut writes = self.next.changed;
        while writes != 0 {
            let bit = writes.trailing_zeros();
            let (b, reg) = (bit >= 32, bit & 31);
            self.regs.write(b, reg, self.next.read(b, reg)?)?;
            writes &= writes - 1;
        }
        Ok(())
    }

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
                bytes: {
                    let mut bytes = data.to_vec();
                    if bytes.len() < APRS_RING_END {
                        bytes.resize(APRS_RING_END, 0);
                    }
                    bytes
                },
                changes: Vec::new(),
            },
            progress: Progress {
                // TI SPRUFK5A §7.5.3.1, INT4 through INT15.
                mux: [0x0706_0504, 0x0b0a_0908, 0x0f0e_0d0c],
                ..Progress::default()
            },
            mailbox_only: false,
            dma: None,
            tail: None,
            delay_groups: 0,
            exited: Vec::new(),
            port: pins::Port::new(Pins::STOCK),
            ddr_scratch: false,
            voice: None,
            footer: None,
            resource: None,
            #[cfg(test)]
            resource_copy: None,
            unconsumed: VecDeque::new(),
            writebacks: 0,
            saver_writebacks: 0,
            signals: None,
            command_signal: None,
            completion: None,
            regs,
            next: regs,
            clock: 0,
            pc: trace.target,
            wait: 0,
            protect_load: false,
            branches: VecDeque::new(),
            loads: Pending::default(),
            saturations: Saturations::default(),
            loop_start: None,
            link: None,
        })
    }

    // A load is visible five issue cycles after its source packet. Overlapping
    // iterations in the copy kernel can have several writes to one register.
    #[inline]
    fn retire(&mut self) -> Result<()> {
        while self
            .loads
            .ordered
            .front()
            .is_some_and(|l| l.due <= self.clock)
        {
            let load = self.loads.ordered.pop_front().context("missing load")?;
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
        if self.saturations.retire(self.clock) {
            self.regs.csr |= CSR_SAT;
        }
        Ok(())
    }

    fn schedule_saturation(&mut self, due: u32) -> Result<()> {
        self.saturations.push_back(due)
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
            // SPRUFE8B Table 3-14. Only an executed memory load (including
            // a compact pop) incurs the PROT stall. A delayed arithmetic
            // result such as INTDP's high word can have the same deadline.
            if self.protect_load {
                self.wait = self.wait.max(4);
            }
            let value = match mode {
                Access::SignedByte => u64::from(signed(u32::try_from(raw)?, 8)),
                Access::SignedHalfword => u64::from(signed(u32::try_from(raw)?, 16)),
                Access::Aligned | Access::Nonaligned => raw,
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

    #[inline]
    fn operation(&mut self, insn: Op) -> Result<()> {
        self.protect_load = insn.header & 0x0010_0000 != 0;
        if insn.short {
            self.compact(insn)
        } else {
            self.wide(insn)
        }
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

    // At IDLE the pipeline has no outstanding timestamp. Rebase its
    // local issue clock and per-block accounting without changing guest
    // registers, IRQ state, DMA descriptors or the service counter.
    fn begin_live_block(&mut self) -> Result<()> {
        self.check_loop_entry()?;
        ensure!(
            self.completion.is_none() && self.command_signal.is_none(),
            "unfinished DSP interrupt"
        );
        // IDLE drains the pipeline before the next block. Any pending
        // saturation has occurred by then, so set it before rebasing.
        if self.saturations.flush() {
            self.regs.csr |= CSR_SAT;
        }
        self.clock = 0;
        self.progress.packets = 0;
        self.progress.compact = 0;
        self.progress.wide = 0;
        self.progress.loops = 0;
        self.progress.iterations = 0;
        self.progress.copies = 0;
        self.memory.changes.clear();
        Ok(())
    }

    fn issue(&mut self) -> Result<()> {
        self.check_budget(1)?;
        self.retire()?;
        #[cfg(test)]
        if self.pc == 0x1180_db18 {
            dstar::checkpoint::check_payload(
                dstar::checkpoint::Point::BeforePfcsBranch,
                dstar::checkpoint::Payload::PfcsBranch(dstar::checkpoint::PfcsBranch {
                    a0: self.regs.read(false, 0)?,
                    a3: self.regs.read(false, 3)?,
                    a4: self.regs.read(false, 4)?,
                }),
            )?;
        }
        if self.pc == 0x1181_d34a {
            return self.aprs_control_loop();
        }
        if self.pc == 0x1180_db60 {
            return self.dstar_pack_loop();
        }
        if self.pc == 0x1180_d640 {
            return self.dstar_loop();
        }
        if self.pc == 0x1180_d6e2 {
            return self.dstar_table_loop();
        }
        if matches!(
            self.pc,
            0x1180_d716 | 0x1180_d76a | 0x1180_d7ba | 0x1180_d80c
        ) {
            return self.dstar_zero_loop();
        }
        if matches!(self.pc, 0x1180_d73a | 0x1180_d78e | 0x1180_d7e2) {
            return self.dstar_fill_loop();
        }
        if self.pc == 0x1181_fdf8 {
            return self.voice_loop();
        }
        if matches!(
            self.pc,
            0x1181_2d88 | 0x1181_3b54 | 0x1181_48f4 | 0x1181_4934
        ) {
            return self.skip_even_sample();
        }
        if wrapper::is_wrapper_pc(self.pc) {
            return self.wrapper_loop();
        }
        if matches!(
            self.pc,
            0x8000_2010 | 0x8000_30d6 | 0x8000_22e2 | 0x8000_2368 | 0x1182_834c
        ) {
            return self.shared_loop();
        }
        self.begin_writes();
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
                self.commit()?;
                if let Some(start) = self.loop_start.take() {
                    ensure!(
                        start == self.pc,
                        "unexpected SPLOOP length {start:#x}, pc {:#x} ilc {}",
                        self.pc,
                        self.regs.ilc
                    );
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
            self.issue()
                .with_context(|| format!("running DSP to {target:#010x}"))?;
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

    fn has_worker(&self) -> bool {
        self.progress
            .handoffs
            .iter()
            .any(|h| h.wait.as_ref().is_some_and(|w| w.mailbox == 0x1183_a258))
    }

    fn start_probe(&mut self, pins: Pins) -> Result<post::Post> {
        self.port = pins::Port::new(pins);
        self.start_tasks()?;
        ensure!(
            self.has_worker() && self.progress.routes.get(4) == Some(&8),
            "no DSP completion interrupt"
        );
        let post = self
            .progress
            .post
            .clone()
            .context("no DSP startup message")?;
        let worker = self.ddr().context("DSP DDR dispatch")?;
        ensure!(worker.returned(), "unsupported DSP DDR callback");
        self.table_setup()?;
        self.audio_startup()?;
        self.idle_task()?;
        Ok(post)
    }

    pub(super) fn stream(mut self, pins: Pins) -> Result<String> {
        let control = self.clone();
        let post = self.start_probe(pins)?;
        let mut report = self.stream_report(&post)?;
        report.push_str(&control.loopback(pins)?);
        Ok(report)
    }

    pub(super) fn handshake(mut self, pins: Pins) -> Result<Link> {
        let post = self.start_probe(pins)?;
        let irq = self.trigger(&post).context("DSP completion interrupt")?;
        Ok(Link::new(self, post, irq))
    }

    pub(super) fn startup(mut self) -> Result<Progress> {
        self.start_tasks()?;
        if let Some(post) = self.progress.post.clone() {
            // The unlocked control runs before the DDR dispatch. The
            // interrupt probe uses the snapshot at the first idle instruction.
            self.progress.service = Some(
                self.clone()
                    .service(&post)
                    .context("isolated DSP service call")?,
            );
            if self.has_worker() {
                let worker = self.ddr().context("DSP DDR dispatch")?;
                if worker.returned() {
                    self.table_setup()?;
                    let table = |range| {
                        self.memory
                            .bytes
                            .get(range)
                            .map(crate::images::digest)
                            .context("short DSP table")
                    };
                    self.progress.tables =
                        Some([table(0x2b370..0x2c370)?, table(0x2a7e8..0x2b328)?]);
                    self.audio_startup()?;
                    self.idle_task()?;
                    if self.progress.routes.get(4) == Some(&8) {
                        self.progress.interrupt = Some(
                            self.clone()
                                .trigger(&post)
                                .context("DSP completion interrupt")?,
                        );
                    }
                }
                self.progress.ddr = Some(worker);
            }
        }
        self.progress.pc = self.pc;
        self.progress.stack = self.regs.read(true, 15)?;
        self.progress.stores = self.memory.changes.len();
        Ok(self.progress)
    }
}

#[cfg(test)]
mod saturation;
#[cfg(test)]
mod tests;
