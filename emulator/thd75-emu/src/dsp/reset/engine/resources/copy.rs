// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! One isolated guest call with a deterministic byte stream. Check every
//! load and store in the original pipeline without installing any code at
//! the destination. The fixture is active for just one SPLOOP instruction.

use super::{
    Cpu, STATUS,
    tests::{images, resource_with_footer, synthetic_payload},
};
use crate::dsp::ambe::{FOOTER, PAYLOAD_BYTES, PAYLOAD_SIZE, RESOURCE_BASE, RESOURCE_SIZE};
use crate::dsp::reset::memory::RESOURCE_DEST as DEST;
use crate::dsp::reset::prefix::Trace;
use anyhow::{Context as _, Result, ensure};
use std::io::Read as _;
use std::{env, fs::File, path::Path, path::PathBuf};

// ARM DDR source and DSP DDR destination of the 160 KiB resource copy.
const SOURCE: u32 = RESOURCE_BASE;
const SIZE: u32 = PAYLOAD_BYTES;
// DSP PC of the byte-copy SPLOOP and ARM shared-RAM address of its table.
const LOOP: u32 = 0x1182_834c;
const TABLE: u32 = 0x1183_ebbc;
const STOCK_OFFSETS: [u32; 15] = [
    0x88a0, 0x8860, 0x8740, 0x86c0, 0x8760, 0x8700, 0x8820, 0x87e0, 0x8640, 0x8680, 0x87a0, 0x85c0,
    0x8540, 0x8600, 0x8580,
];

#[derive(Clone, Default)]
pub(in crate::dsp::reset::engine) struct CopyTrace {
    reads: u32,
    writes: u32,
}

impl CopyTrace {
    // Vary the byte across 256-byte and 64 KiB boundaries as well.
    pub(super) const fn sample(offset: u32) -> u8 {
        let [lo, mid, hi, _] = offset.to_le_bytes();
        lo ^ mid ^ hi ^ 0x5a
    }

    pub(in crate::dsp::reset::engine) const fn accepts(&self, pc: u32, count: u32) -> bool {
        pc == LOOP && count == SIZE && self.reads == 0 && self.writes == 0
    }

    pub(in crate::dsp::reset::engine) fn load(
        &mut self,
        pc: u32,
        addr: u32,
        width: usize,
    ) -> Result<u64> {
        ensure!(
            pc == LOOP && width == 1 && self.reads < SIZE && addr == SOURCE + self.reads,
            "unexpected DSP resource read at {addr:#010x}/{width}"
        );
        let sample = Self::sample(self.reads);
        self.reads += 1;
        Ok(u64::from(sample))
    }

    pub(in crate::dsp::reset::engine) fn store(
        &mut self,
        pc: u32,
        addr: u32,
        width: usize,
        value: u64,
    ) -> Result<()> {
        ensure!(
            pc == LOOP
                && width == 1
                && self.writes < self.reads
                && addr == DEST + self.writes
                && value == u64::from(Self::sample(self.writes)),
            "unexpected DSP resource write at {addr:#010x}/{width}"
        );
        self.writes += 1;
        Ok(())
    }
}

#[test]
fn copy_window_rejects_out_of_order_or_wide_transfers() -> Result<(), Box<dyn std::error::Error>> {
    let mut copy = CopyTrace::default();
    assert!(!copy.accepts(LOOP, SIZE + 1));
    assert!(!copy.accepts(LOOP + 2, SIZE));
    assert!(copy.load(LOOP, SOURCE + 1, 1).is_err());
    assert!(copy.load(LOOP, SOURCE, 2).is_err());
    let first = copy.load(LOOP, SOURCE, 1)?;
    assert!(copy.store(LOOP, DEST, 1, first + 1).is_err());
    assert!(copy.store(LOOP, DEST + 1, 1, first).is_err());
    assert!(copy.store(LOOP, DEST, 2, first).is_err());
    copy.store(LOOP, DEST, 1, first)?;
    assert!(copy.store(LOOP, DEST + 1, 1, first).is_err());
    Ok(())
}

fn trace_copy(cpu: &mut Cpu) -> Result<()> {
    let start = cpu.memory.changes.len();
    cpu.until(0x1182_8340)?;
    assert_eq!(
        cpu.memory.changes.get(start..),
        Some(&[(STATUS, 0), (STATUS, 0x80)][..])
    );
    assert_eq!(cpu.regs.read(false, 4)?, DEST);
    assert_eq!(cpu.regs.read(true, 4)?, SOURCE);
    assert_eq!(cpu.regs.read(false, 6)?, SIZE);
    cpu.until(LOOP)?;
    cpu.resource_copy = Some(CopyTrace::default());
    cpu.issue()?;
    let copy = cpu.resource_copy.take().context("missing copy trace")?;
    assert_eq!((copy.reads, copy.writes), (SIZE, SIZE));
    assert_eq!(cpu.regs.read(false, 4)?, SOURCE + SIZE);
    assert_eq!(cpu.regs.read(true, 5)?, DEST + SIZE);
    assert_eq!(cpu.pc, 0x1182_8358);
    cpu.issue()?;
    assert_eq!(cpu.pc, 0x1182_8848);
    Ok(())
}

// Execute the real thunk through its table load, delay and indirect
// branch. The caller decides whether to stop at the target or enter it.
fn enter_worker_thunk(cpu: &Cpu, thunk: u32, slot: u32) -> Result<Cpu> {
    let target = u32::try_from(cpu.memory.load(TABLE + 4 * slot, 4)?)?;
    let mut probe = cpu.clone();
    probe.pc = thunk;
    probe.issue()?;
    probe.issue()?;
    probe.retire()?;
    assert_eq!(probe.pc, thunk + 8);
    assert_eq!(probe.regs.read(true, 4)?, target);
    probe.issue()?;
    probe.issue()?;
    assert_eq!(probe.pc, target, "slot {slot}");
    Ok(probe)
}

// The stock DDR worker calls these three thunks six times. For each
// distinct thunk, use the table just built by this guest and execute
// only the pointer load, delay and indirect branch. Never fetch from
// the selected target, whose contents are unknown in the copy case.
fn check_worker_thunks(cpu: &Cpu) -> Result<()> {
    cpu.check_loop_entry()?;
    for (thunk, slot) in [(0xc203_8720, 2), (0xc203_8520, 12), (0xc203_86e0, 5)] {
        let probe = enter_worker_thunk(cpu, thunk, slot)?;
        assert_eq!(probe.memory.changes, cpu.memory.changes);
    }
    Ok(())
}

fn resource_check(data: &[u8], resource: &[u8]) -> Result<Cpu> {
    ensure!(
        resource.len() == RESOURCE_SIZE,
        "unexpected AMBE resource size {}",
        resource.len()
    );
    let mut cpu = Cpu::start(
        data,
        &Trace {
            target: 0xc203_5af0,
            stack: 0x1183_6650,
            dp: 0x1183_eb20,
            ..Trace::default()
        },
    )?;
    cpu.footer = Some(
        resource
            .get(FOOTER..)
            .context("short AMBE footer")?
            .try_into()
            .map_err(|_| anyhow::anyhow!("short AMBE footer"))?,
    );
    cpu.resource = Some(resource.into());
    cpu.until(0x1181_c860)?;
    cpu.until(0x1181_e5c0)?;
    Ok(cpu)
}

fn check_matching_resource(data: &[u8], payload: &[u8]) -> Result<Cpu> {
    let resource = resource_with_footer(data, payload)?;
    let mut cpu = resource_check(data, &resource)?;
    assert_eq!(cpu.memory.load(STATUS, 1)?, 0x80);
    assert_eq!(
        cpu.memory.bytes.get(0x60000..0x88000),
        Some(payload),
        "copied AMBE payload differs"
    );
    let first = cpu.memory.changes.len();
    cpu.until(0xc203_5af4)?;
    assert_eq!(cpu.memory.changes.len() - first, 60);
    for slot in 0..15 {
        assert_eq!(
            cpu.memory.load(TABLE + 4 * slot, 4)?,
            u64::from(DEST + 64 * slot),
            "slot {slot}"
        );
    }
    check_worker_thunks(&cpu)?;
    // Both guests prepare a type 6, argument 2 message. Stop at the
    // post, before the scheduler needs other task state.
    cpu.until(0xc203_72c0)?;
    cpu.until(0x8000_8bc0)?;
    cpu.until(0x1182_2700)?;
    let record = cpu.regs.read(true, 4)?;
    assert_eq!(record, 0x1183_6624);
    assert_eq!(cpu.memory.load(record, 4)?, 6);
    assert_eq!(cpu.memory.load(record + 4, 4)?, 2);
    Ok(cpu)
}

// The first worker call selects slot 2. With a matching resource the
// isolated thunk enters the copied payload at 0xC2000080. This probe
// starts from the post-copy register state, which differs from the DDR
// worker's state at the real call; it checks the copied entry and MIN2
// decoding, not the full worker call. Issue the entry packet and its
// delay slot through the real dispatcher so the donor path is proven
// to advance into the codec rather than stopping on an unimplemented
// opcode.
fn check_donor_codec_entry(cpu: &Cpu) -> Result<()> {
    cpu.check_loop_entry()?;
    let mut probe = enter_worker_thunk(cpu, 0xc203_8720, 2)?;
    assert_eq!(probe.pc, DEST + 128);
    let op = crate::dsp::reset::packet::fetch(&probe.memory.bytes, probe.pc)?;
    assert_eq!(op.bits, 0x0318_8732);
    let shift = probe.regs.read(true, 4)?;
    let value = probe.regs.read(true, 6)?;
    let source = probe.regs.read(true, 18)?;
    probe.issue()?;
    assert_eq!(probe.pc, DEST + 0x8c, "donor entry packet");
    assert_eq!(probe.regs.read(true, 7)?, source << 16);
    assert_eq!(
        probe.regs.read(false, 3)?,
        (source.cast_signed() >> 16).cast_unsigned()
    );
    // SSHVL has one delay slot. Issue the next packet and retire it.
    probe.issue()?;
    assert_eq!(probe.pc, DEST + 0xa0, "donor delay packet");
    probe.retire()?;
    let count = shift.cast_signed().clamp(-31, 31);
    let expected = if count >= 0 {
        i32::try_from(
            (i64::from(value.cast_signed()) << count)
                .clamp(i64::from(i32::MIN), i64::from(i32::MAX)),
        )
        .context("SSHVL saturation")?
        .cast_unsigned()
    } else {
        (value.cast_signed() >> -count).cast_unsigned()
    };
    assert_eq!(probe.regs.read(true, 6)?, expected, "donor SSHVL result");
    // Continue through the copied payload to the packet containing MIN2.
    probe.until(DEST + 0x1d8)?;
    let min2 = crate::dsp::reset::packet::fetch(&probe.memory.bytes, DEST + 0x1e8)?;
    assert_eq!(min2.bits, 0x0419_0838);
    probe.issue()?;
    assert_eq!(probe.pc, DEST + 0x1f4, "donor MIN2 packet");
    Ok(())
}

fn ensure_donor_size(donor: &[u8]) -> Result<()> {
    ensure!(
        donor.len() == PAYLOAD_SIZE,
        "unexpected AMBE donor size {}",
        donor.len()
    );
    Ok(())
}

// Check the path before opening so a named pipe present at the metadata
// check is rejected without a blocking open. Re-check the opened handle
// and cap the read at one byte beyond the exact payload. A path replaced
// by a FIFO after the metadata check can still block in open, but a
// replaced regular file cannot make the read unbounded.
fn read_donor(path: &Path) -> Result<Vec<u8>> {
    let metadata = std::fs::metadata(path)
        .with_context(|| format!("reading AMBE donor metadata {}", path.display()))?;
    ensure!(
        metadata.is_file(),
        "AMBE donor is not a regular file: {}",
        path.display()
    );
    ensure!(
        metadata.len() == u64::try_from(PAYLOAD_SIZE)?,
        "unexpected AMBE donor size {}",
        metadata.len()
    );
    let file =
        File::open(path).with_context(|| format!("opening AMBE donor {}", path.display()))?;
    let opened = file
        .metadata()
        .with_context(|| format!("reading AMBE donor handle metadata {}", path.display()))?;
    ensure!(
        opened.is_file(),
        "AMBE donor handle is not a regular file: {}",
        path.display()
    );
    ensure!(
        opened.len() == u64::try_from(PAYLOAD_SIZE)?,
        "unexpected AMBE donor handle size {}",
        opened.len()
    );
    let limit = u64::try_from(PAYLOAD_SIZE)?
        .checked_add(1)
        .context("AMBE donor read limit overflow")?;
    let mut donor = Vec::with_capacity(PAYLOAD_SIZE);
    let read = file
        .take(limit)
        .read_to_end(&mut donor)
        .with_context(|| format!("reading AMBE donor {}", path.display()))?;
    ensure!(read == PAYLOAD_SIZE, "short AMBE donor read {read} bytes");
    Ok(donor)
}

fn donor_payload() -> Result<Option<Vec<u8>>> {
    let Some(path) = env::var_os("THD75_AMBE_DONOR") else {
        return Ok(None);
    };
    read_donor(&PathBuf::from(path)).map(Some)
}

#[test]
fn donor_size_requires_the_exact_payload() -> Result<(), Box<dyn std::error::Error>> {
    let exact = vec![0; PAYLOAD_SIZE];
    ensure_donor_size(&exact)?;
    for len in [0, 1, PAYLOAD_SIZE - 1, PAYLOAD_SIZE + 1] {
        let donor = vec![0; len];
        assert!(
            ensure_donor_size(&donor).is_err(),
            "accepted donor length {len}"
        );
    }
    Ok(())
}

#[test]
fn donor_read_requires_a_bounded_regular_file_of_exact_size()
-> Result<(), Box<dyn std::error::Error>> {
    let root = env::temp_dir().join(format!("thd75-ambe-donor-{}", std::process::id()));
    std::fs::create_dir_all(&root)?;
    let exact = root.join("exact.bin");
    let payload = vec![0x5a; PAYLOAD_SIZE];
    std::fs::write(&exact, &payload)?;
    assert_eq!(read_donor(&exact)?, payload, "exact donor payload");
    for (name, len) in [
        ("empty.bin", 0),
        ("short.bin", PAYLOAD_SIZE - 1),
        ("long.bin", PAYLOAD_SIZE + 1),
    ] {
        let path = root.join(name);
        std::fs::write(&path, vec![0; len])?;
        assert!(read_donor(&path).is_err(), "accepted donor length {len}");
    }
    assert!(
        read_donor(&root).is_err(),
        "accepted directory as AMBE donor"
    );
    std::fs::remove_dir_all(&root)?;
    Ok(())
}

#[cfg(unix)]
#[test]
fn donor_read_rejects_a_named_pipe_without_blocking() -> Result<(), Box<dyn std::error::Error>> {
    let root = env::temp_dir().join(format!("thd75-ambe-fifo-{}", std::process::id()));
    std::fs::create_dir_all(&root)?;
    let fifo = root.join("donor.fifo");
    let status = std::process::Command::new("mkfifo").arg(&fifo).status()?;
    if !status.success() {
        return Err(format!("mkfifo failed with {status}").into());
    }
    let (sender, receiver) = std::sync::mpsc::channel();
    let path = fifo;
    let _reader = std::thread::spawn(move || {
        let _ = sender.send(read_donor(&path).is_err());
    });
    let rejected = receiver
        .recv_timeout(std::time::Duration::from_secs(2))
        .context("donor read blocked on a named pipe")?;
    assert!(rejected, "accepted named pipe as AMBE donor");
    std::fs::remove_dir_all(&root)?;
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn resource_copy_switches_fifteen_pointers_before_the_ddr_post()
-> Result<(), Box<dyn std::error::Error>> {
    let (data, _) = images()?;
    // Task 15 initially loads all zeros at the destination. The 192 KiB
    // resource source is a separate window absent from the updater.
    let window = data
        .get(0x60000..0x88000)
        .context("truncated DSP destination")?;
    assert!(window.iter().all(|&byte| byte == 0));
    let erased = crate::dsp::ambe::erased();
    let matching = resource_with_footer(
        &data,
        erased.get(..PAYLOAD_SIZE).context("short AMBE payload")?,
    )?;
    for (resource, status) in [(erased, 1), (matching, 0x80)] {
        // Begin at the caller. A direct entry at 0x1181C860 would miss
        // the real return link and the subsequent pointer selection.
        let mut cpu = Cpu::start(
            &data,
            &Trace {
                target: 0xc203_5af0,
                stack: 0x1183_6650,
                dp: 0x1183_eb20,
                ..Trace::default()
            },
        )?;
        cpu.footer = Some(
            resource
                .get(FOOTER..)
                .context("short AMBE footer")?
                .try_into()
                .map_err(|_| anyhow::anyhow!("short AMBE footer"))?,
        );
        cpu.resource = Some(resource.into());
        cpu.until(0x1181_c860)?;
        assert_eq!(cpu.regs.read(true, 3)?, 0x1182_8848);
        if status == 0x80 {
            trace_copy(&mut cpu)?;
        }
        cpu.until(0x1181_e5c0)?;
        assert_eq!(cpu.memory.load(STATUS, 1)?, status);
        let first = cpu.memory.changes.len();
        cpu.until(0xc203_5af4)?;
        assert_eq!(cpu.memory.changes.len() - first, 60);
        for (slot, offset) in (0..).zip(STOCK_OFFSETS) {
            let pointer = if status == 0x80 {
                DEST + 64 * slot
            } else {
                0xc203_0000 + offset
            };
            assert_eq!(
                cpu.memory.load(TABLE + 4 * slot, 4)?,
                u64::from(pointer),
                "slot {slot}"
            );
        }
        check_worker_thunks(&cpu)?;
        // The original guests both prepare a type 6, argument 2 message.
        // Stop at the post, before the scheduler needs other task state.
        cpu.until(0xc203_72c0)?;
        cpu.until(0x8000_8bc0)?;
        cpu.until(0x1182_2700)?;
        let record = cpu.regs.read(true, 4)?;
        assert_eq!(record, 0x1183_6624);
        assert_eq!(cpu.memory.load(record, 4)?, 6);
        assert_eq!(cpu.memory.load(record + 4, 4)?, 2);
    }
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn erased_resource_skips_copy_and_keeps_stock_pointers() -> Result<(), Box<dyn std::error::Error>> {
    let (data, _) = images()?;
    let resource = crate::dsp::ambe::erased();
    let mut cpu = resource_check(&data, &resource)?;
    assert_eq!(cpu.memory.load(STATUS, 1)?, 1);
    assert_eq!(
        cpu.memory.bytes.get(0x60000..0x88000),
        data.get(0x60000..0x88000),
        "erased resource changed the destination"
    );
    let first = cpu.memory.changes.len();
    cpu.until(0xc203_5af4)?;
    assert_eq!(cpu.memory.changes.len() - first, 60);
    for (slot, offset) in (0..).zip(STOCK_OFFSETS) {
        assert_eq!(
            cpu.memory.load(TABLE + 4 * slot, 4)?,
            u64::from(0xc203_0000 + offset),
            "slot {slot}"
        );
    }
    check_worker_thunks(&cpu)?;
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn malformed_resource_skips_copy() -> Result<(), Box<dyn std::error::Error>> {
    let (data, _) = images()?;
    let erased = crate::dsp::ambe::erased();
    let matching = resource_with_footer(
        &data,
        erased.get(..PAYLOAD_SIZE).context("short AMBE payload")?,
    )?;
    for (offset, label, status) in [(FOOTER, "version", 2), (FOOTER + 16, "identity", 1)] {
        let mut malformed = matching.clone();
        let byte = malformed.get_mut(offset).context("short AMBE footer")?;
        *byte ^= 1;
        let mut cpu = resource_check(&data, &malformed)?;
        assert_eq!(cpu.memory.load(STATUS, 1)?, status, "{label} mismatch");
        assert_eq!(
            cpu.memory.bytes.get(0x60000..0x88000),
            data.get(0x60000..0x88000),
            "{label} mismatch changed the destination"
        );
        let first = cpu.memory.changes.len();
        cpu.until(0xc203_5af4)?;
        assert_eq!(cpu.memory.changes.len() - first, 60, "{label} mismatch");
        for (slot, offset) in (0..).zip(STOCK_OFFSETS) {
            assert_eq!(
                cpu.memory.load(TABLE + 4 * slot, 4)?,
                u64::from(0xc203_0000 + offset),
                "{label} slot {slot}"
            );
        }
        check_worker_thunks(&cpu)?;
    }
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn resource_copies_and_sets_ready() -> Result<(), Box<dyn std::error::Error>> {
    let (data, _) = images()?;
    let payload = synthetic_payload()?;
    drop(check_matching_resource(&data, &payload)?);
    if let Some(donor) = donor_payload()? {
        let cpu = check_matching_resource(&data, &donor)?;
        check_donor_codec_entry(&cpu)?;
    }
    Ok(())
}

// Run the same initialization and startup-task path as reset::inspect,
// stopping at the DDR worker entry before the worker dereferences A7 at
// the real codec call. The synthetic payload and optional donor payload
// must both reach that entry with the AMBE status ready, the copied bytes,
// and the table installed. Register state at this entry is not asserted:
// it need not match the state at the later null access.
#[test]
#[ignore = "requires local V1.03 sections"]
fn reset_inspect_path_reaches_ddr_worker_with_matching_footer()
-> Result<(), Box<dyn std::error::Error>> {
    let (data, voice) = images()?;
    let mut payloads = vec![synthetic_payload()?];
    if let Some(donor) = donor_payload()? {
        payloads.push(donor);
    }
    for payload in payloads {
        let resource = resource_with_footer(&data, &payload)?;
        let (mut cpu, _trace, _segments) =
            crate::dsp::reset::initialized(&data, 0x1180_0000, &voice, &resource)?;
        cpu.start_tasks()?;
        assert_eq!(cpu.pc, 0xc203_5af4, "resource return");
        cpu.until(0xc203_7ea0)?;
        assert_eq!(cpu.pc, 0xc203_7ea0, "DDR worker entry");
        assert_eq!(
            cpu.progress
                .resources
                .as_ref()
                .context("missing resources")?
                .ambe_status,
            0x80,
            "AMBE status"
        );
        assert_eq!(cpu.memory.load(STATUS, 1)?, 0x80, "AMBE ready bit");
        assert_eq!(
            cpu.memory.bytes.get(0x60000..0x88000),
            Some(payload.as_slice()),
            "copied AMBE payload differs"
        );
        for slot in 0..15 {
            assert_eq!(
                cpu.memory.load(TABLE + 4 * slot, 4)?,
                u64::from(DEST + 64 * slot),
                "slot {slot}"
            );
        }
    }
    Ok(())
}
