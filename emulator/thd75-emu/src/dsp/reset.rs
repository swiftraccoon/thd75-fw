// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Execute the V1.03 C674x reset path on private RAM and check each
//! initialization store against a second reading of the data records.

mod engine;
mod memory;
mod packet;
mod prefix;

use super::{COPIES, word};
use crate::images::digest;
use anyhow::{Context as _, Result, ensure};
pub(crate) use engine::builders::runtime_header;
use std::fmt::Write as _;

#[derive(Debug)]
pub(super) struct Segment {
    pub(super) base: u64,
    pub(super) records: usize,
    pub(super) bytes: usize,
    pub(super) digest: String,
}

#[derive(Debug)]
pub(super) struct Reset {
    pub(super) trace: prefix::Trace,
    pub(super) progress: engine::Progress,
    pub(super) segments: [Segment; 2],
    initializer: [u32; 3],
    pub(super) builders: Vec<engine::builders::Header>,
}

pub(super) fn inspect(data: &[u8], entry: u32, voice: &[u8], footer: [u8; 32]) -> Result<Reset> {
    let [_, _, (ddr, file, length)] = COPIES;
    let trace = prefix::run(data, entry)?;
    let start = usize::try_from(
        u64::from(trace.table)
            .checked_sub(ddr)
            .context("initializer outside DDR")?,
    )?;
    ensure!(start.is_multiple_of(8), "unaligned DSP initializer address");
    let tail = data.get(usize::try_from(file)?..).context("missing DDR")?;
    let records = tail
        .get(start..length)
        .context("invalid initializer address")?;
    ensure!(word(records, 0)? != 0, "missing DSP initialization records");
    let mut writes = Vec::new();
    let segments = initialize(data, records, &mut writes)?;
    let mut cpu = engine::Cpu::start(data, &trace)?;
    cpu.voice = Some(*voice.first_chunk().context("short voice database header")?);
    cpu.footer = Some(footer);
    cpu.until(0x1182_20c0)?;
    ensure!(
        cpu.progress.copies as usize == segments.iter().map(|s| s.records).sum::<usize>(),
        "unexpected DSP copy count"
    );
    // The four prologue pushes remain in the scratch stack. Exclude only
    // their 20 bytes when comparing payload stores against the table.
    let sp = trace.stack;
    ensure!(
        (0x1180_0018..0x1184_0000).contains(&sp),
        "invalid DSP stack"
    );
    let pushes = [(sp, 4), (sp - 8, 4), (sp - 16, 8), (sp - 24, 4)]
        .into_iter()
        .flat_map(|(address, width)| (address..).take(width))
        .zip([0; 16].into_iter().chain(trace.link.to_le_bytes()));
    ensure!(
        cpu.memory.changes.iter().take(20).copied().eq(pushes),
        "unexpected DSP prologue stores"
    );
    let actual = cpu
        .memory
        .changes
        .get(20..)
        .context("no DSP prologue stores")?;
    ensure!(
        actual == writes,
        "DSP initialization stores disagree ({} vs {} bytes, first mismatch {:?})",
        actual.len(),
        writes.len(),
        actual.iter().zip(&writes).position(|(x, y)| x != y)
    );
    Ok(Reset {
        trace,
        segments,
        initializer: [
            cpu.progress.copies,
            cpu.progress.loops,
            cpu.progress.iterations,
        ],
        progress: cpu.startup()?,
        builders: engine::builders::inspect(data)?,
    })
}

// The inferred .cinit list consists of (byte count, destination, payload)
// records aligned to eight bytes. No record can write to the DDR source.
fn initialize(
    data: &[u8],
    mut records: &[u8],
    writes: &mut Vec<(u32, u8)>,
) -> Result<[Segment; 2]> {
    let [l2, shared, _] = COPIES;
    let mut segments = [l2, shared].map(|(base, _, _)| Segment {
        base,
        records: 0,
        bytes: 0,
        digest: String::new(),
    });
    let mut memory = [
        data.get(..l2.2).context("missing L2")?.to_vec(),
        data.get(l2.2..l2.2 + shared.2)
            .context("missing shared memory")?
            .to_vec(),
    ];
    loop {
        let len = usize::try_from(word(records, 0)?)?;
        if len == 0 {
            break;
        }
        let address = u64::from(word(records, 4)?);
        let body = records.get(8..).context("missing DSP record header")?;
        let payload = body.get(..len).context("truncated DSP initializer")?;
        let (segment, destination) = segments
            .iter_mut()
            .zip(&mut memory)
            .find_map(|(segment, bytes)| {
                let offset = usize::try_from(address.checked_sub(segment.base)?).ok()?;
                Some((segment, bytes.get_mut(offset..)?.get_mut(..len)?))
            })
            .with_context(|| {
                format!("DSP initializer outside L2 and shared RAM at {address:#x}")
            })?;
        writes.extend((u32::try_from(address)?..).zip(payload.iter().copied()));
        destination.copy_from_slice(payload);
        segment.bytes += len;
        segment.records += 1;
        records = body
            .get(len.next_multiple_of(8)..)
            .context("missing DSP record alignment")?;
    }
    for (segment, bytes) in segments.iter_mut().zip(memory) {
        segment.digest = digest(&bytes);
    }
    Ok(segments)
}

impl Reset {
    pub(super) fn describe(&self, out: &mut String) -> Result<()> {
        let p = &self.progress;
        writeln!(
            out,
            "Startup after prefix  {} compact + {} wide operations  {} issue groups  {} RAM byte writes",
            p.compact, p.wide, p.packets, p.stores
        )?;
        writeln!(
            out,
            "  {} copy calls  {} pipelined loops  {} doubleword iterations  {} payload bytes verified in order",
            self.initializer[0],
            self.initializer[1],
            self.initializer[2],
            self.segments.iter().map(|s| s.bytes).sum::<usize>()
        )?;
        for segment in &self.segments {
            writeln!(
                out,
                "  payload only at {:#010x}  {} records  {} bytes  SHA-256 {}",
                segment.base, segment.records, segment.bytes, segment.digest
            )?;
        }
        writeln!(
            out,
            "  {} startup fill iterations  {} word clears  {} dual stores",
            p.filled, p.cleared, p.paired
        )?;
        writeln!(
            out,
            "  {} startup callback targets  {:08x?}",
            p.callbacks.len(),
            p.callbacks
        )?;
        writeln!(
            out,
            "Modeled INTMUX  {} reads  {} writes  ISTP={:#010x}  IER={:#06x}",
            p.reads, p.writes, p.istp, p.ier
        )?;
        writeln!(
            out,
            "  INT4..15 events {:?}  guest table verified",
            p.routes
        )?;
        let enabled = p
            .pages
            .iter()
            .filter_map(|&(n, on)| on.then_some(n))
            .collect::<Vec<_>>();
        writeln!(
            out,
            "  L2/L1P/L1D modes {:?}  {} MAR writes  enabled {:?}",
            p.cache,
            p.pages.len(),
            enabled
        )?;
        writeln!(
            out,
            "{} DSP task frames  {} stack bytes  ready mask {:#06x}",
            p.tasks.len(),
            p.task_bytes,
            p.ready
        )?;
        for t in &p.tasks {
            writeln!(
                out,
                "  {:#010x}  priority {}  entry={:#010x}  stack={:#010x}+{:#06x}  saved SP={:#010x}",
                t.record, t.priority, t.entry, t.base, t.size, t.sp
            )?;
        }
        self.describe_dispatch(out)
    }

    fn describe_dispatch(&self, out: &mut String) -> Result<()> {
        let p = &self.progress;
        writeln!(
            out,
            "{} DSP task handoffs (first entries)  restored registers and queues verified",
            p.handoffs.len()
        )?;
        for handoff in &p.handoffs {
            let index = handoff.index;
            let task = p.tasks.get(index).context("missing dispatched task")?;
            write!(
                out,
                "  task {index}  priority {}  ready={:#06x}  entry={:#010x}  B15={:#010x}",
                task.priority, handoff.ready, task.entry, handoff.stack
            )?;
            if let Some(wait) = &handoff.wait {
                write!(
                    out,
                    "  blocked on {:#010x}  saved SP={:#010x}",
                    wait.mailbox, wait.saved
                )?;
            }
            writeln!(out)?;
        }
        if let Some(flags) = p.headers {
            writeln!(
                out,
                "Shared startup  8 records  42 configuration byte writes verified"
            )?;
            writeln!(
                out,
                "  0x80000000 / 0x80000080 / 0x11829c60  flags {flags:02x?} -> {:02x?}",
                flags.map(|byte| byte & 0x7f)
            )?;
        }
        let reason = if let Some(post) = &p.post {
            writeln!(
                out,
                "  {} additional configuration byte writes verified (excluding stack saves)",
                p.config_bytes
            )?;
            writeln!(
                out,
                "DSP mailbox {:#010x}  24 bytes from {:#010x} via node {:#010x}",
                post.mailbox, post.record, post.node
            )?;
            writeln!(
                out,
                "  resumed task {}  ready={:#06x}  ring={:#010x}  pending={}",
                post.receiver, post.ready, post.ring, post.count
            )?;
            writeln!(
                out,
                "  queued builder={:#010x}  payload={:02x?}",
                post.builder, post.payload
            )?;
            let resources = p
                .resources
                .as_ref()
                .context("missing DSP resource checks")?;
            writeln!(
                out,
                "  DATA_0160  voice status={:#04x}  prompt count={}",
                resources.voice_status, resources.prompts
            )?;
            writeln!(
                out,
                "  AMBE footer  modeled erased NOR  0x80000118={:#04x}  ready bit clear",
                resources.ambe_status
            )?;
            if let Some(ddr) = &p.ddr {
                writeln!(
                    out,
                    "DDR mailbox {:#010x}  two 32-byte posts from {:#010x} via nodes [0x{:08x}, 0x{:08x}]",
                    ddr.mailbox, ddr.record, ddr.nodes[0], ddr.nodes[1]
                )?;
                writeln!(
                    out,
                    "  task {}  ready={:#06x}  types {:?}  argument={}  table={:#010x}  entry={:#010x}",
                    ddr.receiver, ddr.ready, ddr.kinds, ddr.argument, ddr.table, ddr.target
                )?;
                "at DDR callback entry"
            } else {
                "no waiting DDR worker"
            }
        } else {
            "at unmodeled task entry"
        };
        writeln!(
            out,
            "Startup stopped at {:#010x}  B15={:#010x}  {reason}",
            p.pc, p.stack
        )?;
        self.describe_interrupt(out)?;
        self.describe_service(out)
    }

    fn describe_interrupt(&self, out: &mut String) -> Result<()> {
        if let Some(irq) = &self.progress.interrupt {
            writeln!(
                out,
                "Isolated INT8 experiment  partial setup  {} issue groups",
                irq.groups
            )?;
            writeln!(
                out,
                "  vector={:#010x}  completion callback={:#010x}  software interrupt=0x118149a0",
                irq.vector, irq.callback
            )?;
            writeln!(
                out,
                "  {} supplied EDMA completions  countdown {:?}  link={:#06x}  24 x 6 words from {:#010x}",
                irq.countdown.len(),
                irq.countdown,
                irq.link,
                irq.source
            )?;
            writeln!(
                out,
                "  firmware reached 0x11814c18  nodes [0x{:08x}, 0x{:08x}]  callbacks [0x{:08x}, 0x{:08x}]",
                irq.nodes[0], irq.nodes[1], irq.builders[0], irq.builders[1]
            )?;
            writeln!(
                out,
                "  stopped at 0x11814c1c  receiver ready under task lock  no publication"
            )?;
        } else if self.progress.ddr.is_some() {
            writeln!(out, "Isolated INT8 experiment skipped  event 8 rerouted")?;
        }
        Ok(())
    }

    fn describe_service(&self, out: &mut String) -> Result<()> {
        if let Some(service) = &self.progress.service {
            let comparison = if service.packet == crate::peer::STARTUP_PACKET {
                "matches"
            } else {
                "differs from"
            };
            writeln!(
                out,
                "Isolated service call at 0x11814c18  {} issue groups  supplied trigger",
                service.groups
            )?;
            writeln!(
                out,
                "  0x80000080  {:02x?}  {comparison} modeled ARM startup packet",
                service.packet
            )?;
            writeln!(
                out,
                "  CHIPSIG bit 2 set then cleared  0x80000118 unchanged at {:#04x}  no ARM delivery",
                service.ready
            )?;
        }
        writeln!(
            out,
            "Isolated DSP header builders  separate calls outside startup"
        )?;
        for h in &self.builders {
            writeln!(
                out,
                "  {:#010x}  group={:#04x}  command={:#04x}  length={}",
                h.pc, h.group, h.command, h.length
            )?;
        }
        writeln!(
            out,
            "  No sequence, payload or publication observed in these calls."
        )?;
        Ok(())
    }
}
