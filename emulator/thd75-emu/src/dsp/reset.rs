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
pub(crate) use engine::{Link, Pins, builders::runtime_header};
pub(crate) use memory::{APRS_RING, APRS_RING_BYTES};
#[cfg(test)]
pub(crate) use memory::{
    PLAYBACK, PLAYBACK_BUFFER_BYTES, RECORDING_BUFFER_BYTES, RECORDING_BYTES, RECORDING_DDR,
};
use std::fmt::Write as _;

// The DSP writes received AX.25 frames into this ring. The live peer
// reads the private copy only when a group 3 command 0x91 is handled.
pub(crate) fn aprs_ring(link: &Link) -> Result<&[u8]> {
    link.aprs_ring()
}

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

pub(super) fn inspect(data: &[u8], entry: u32, voice: &[u8], resource: &[u8]) -> Result<Reset> {
    let (cpu, trace, segments) = initialized(data, entry, voice, resource)?;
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

pub(crate) fn handshake(
    data: &[u8],
    entry: u32,
    voice: &[u8],
    resource: &[u8],
    pins: Pins,
) -> Result<Link> {
    let (cpu, _, _) = initialized(data, entry, voice, resource)?;
    cpu.handshake(pins)
}

pub(crate) fn stream(
    data: &[u8],
    entry: u32,
    voice: &[u8],
    resource: &[u8],
    pins: Pins,
) -> Result<String> {
    let (cpu, _, _) = initialized(data, entry, voice, resource)?;
    cpu.stream(pins)
}

fn initialized(
    data: &[u8],
    entry: u32,
    voice: &[u8],
    resource: &[u8],
) -> Result<(engine::Cpu, prefix::Trace, [Segment; 2])> {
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
    ensure!(
        resource.len() == crate::dsp::ambe::RESOURCE_SIZE,
        "unexpected AMBE resource size {}",
        resource.len()
    );
    cpu.footer = Some(
        resource
            .get(crate::dsp::ambe::FOOTER..)
            .context("short AMBE footer")?
            .try_into()
            .map_err(|_| anyhow::anyhow!("short AMBE footer"))?,
    );
    cpu.resource = Some(std::rc::Rc::from(resource));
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
    Ok((cpu, trace, segments))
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
        self.describe_startup(out)
    }

    fn describe_startup(&self, out: &mut String) -> Result<()> {
        let p = &self.progress;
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
            let ready = resources.ambe_status & 0x80 != 0;
            writeln!(
                out,
                "  AMBE footer  {}  0x80000118={:#04x}  ready bit {}",
                if ready {
                    "matching resource"
                } else {
                    "modeled erased NOR"
                },
                resources.ambe_status,
                if ready { "set" } else { "clear" }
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
                if let Some([angles, window]) = &p.tables {
                    writeln!(out, "  4 × 512 Q15 values  SHA-256 {angles}")?;
                    writeln!(out, "  18 × 40 cosine window  SHA-256 {window}")?;
                    self.describe_devices(out)?;
                    "IDLE before the first synthetic frame"
                } else {
                    "at DDR callback entry"
                }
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

    fn describe_devices(&self, out: &mut String) -> Result<()> {
        let progress = &self.progress;
        let (pins, groups) = progress.devices.context("missing DSP device setup")?;
        writeln!(
            out,
            "  PINMUX10={:#010x}  DIR01={:#010x}  OUT_DATA01={:#010x}",
            pins.pinmux, pins.direction, pins.output
        )?;
        writeln!(
            out,
            "  McASP started  2 EDMA passes  {} GPIO serial words  {groups} folded delay groups",
            progress.serial.len()
        )?;
        for words in progress.serial.chunks(5) {
            writeln!(out, "    {words:08x?}")?;
        }
        Ok(())
    }

    fn describe_interrupt(&self, out: &mut String) -> Result<()> {
        if let Some(result) = &self.progress.interrupt {
            let irq = &result.deferred;
            writeln!(
                out,
                "Isolated INT8 experiment  {} issue groups to deferred posts",
                irq.groups
            )?;
            writeln!(
                out,
                "  vector={:#010x}  completion callback={:#010x}  software interrupt=0x118149a0",
                irq.vector, irq.callback
            )?;
            writeln!(
                out,
                "  {} supplied EDMA completions  countdown {:?}  links {:04x?}  24 x 6 words from {:#010x}",
                irq.countdown.len(),
                irq.countdown,
                irq.links,
                irq.source
            )?;
            writeln!(
                out,
                "  TX links {:04x?}  {} words drained  {} nonzero",
                irq.tx_links,
                irq.tx_links.len() * 96,
                irq.nonzero
            )?;
            writeln!(
                out,
                "  firmware reached 0x11814c18  nodes [0x{:08x}, 0x{:08x}]  callbacks [0x{:08x}, 0x{:08x}]",
                irq.nodes[0], irq.nodes[1], irq.builders[0], irq.builders[1]
            )?;
            writeln!(
                out,
                "  task 2 deferred at 0x11814c1c  four audio calls returned  24 x 4 words to {:#010x}",
                result.output
            )?;
            writeln!(
                out,
                "  audio notification node={:#010x}  callback={:#010x}",
                result.notification[0], result.notification[1]
            )?;
            writeln!(
                out,
                "  {} issue groups to next receive  task 2 published first ring entry",
                result.publication.groups
            )?;
            writeln!(
                out,
                "  three messages consumed  two ring entries pending  task 6 restored via IRP at 0x80008d14, back at IDLE"
            )?;
            writeln!(
                out,
                "  INT8 publication {:02x?}  CHIPSIG bit 2 set then cleared  INFO {:02x?}",
                result.publication.packet, result.info
            )?;
        } else if let Some(ddr) = &self.progress.ddr {
            let reason = if ddr.returned() {
                "event 8 rerouted"
            } else {
                "alternate DDR callback"
            };
            writeln!(out, "Isolated INT8 experiment skipped  {reason}")?;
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
