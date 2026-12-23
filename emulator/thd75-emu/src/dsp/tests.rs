// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

use super::*;
use crate::{DspMode, PanelKey, Station, Tone};
use std::{env, path::PathBuf};

fn stock(mode: DspMode) -> Result<Radio> {
    let stock = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
    let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
    Radio::open(&stock, boot.as_deref(), None, mode, None)
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn handshake_requires_worker_return_and_verified_setup_calls()
-> Result<(), Box<dyn std::error::Error>> {
    let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
    let mut data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
    let voice = std::fs::read(path.join("DATA_0160_0x01600000.bin"))?;
    for offset in [
        0x97ef0, // first DDR clear kernel
        0x95af8, // first table setup call
        0x95b00, // second table setup call
    ] {
        let op = data
            .get_mut(offset..offset + 4)
            .context("missing DSP instruction")?;
        let saved: [u8; 4] = (*op).try_into()?;
        op.fill(0);
        assert!(
            interrupt_reply(&data, 0x1180_0000, &voice, &ambe::erased(), Pins::STOCK).is_err(),
            "accepted damaged startup instruction at {offset:#x}"
        );
        data.get_mut(offset..offset + 4)
            .context("lost DSP instruction")?
            .copy_from_slice(&saved);
    }
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn arm_start_and_scratch_initializer_agree_in_both_modes() -> Result<(), Box<dyn std::error::Error>>
{
    for mode in [DspMode::Reply, DspMode::Timeout] {
        let radio = stock(mode)?;
        let before = (radio.frame_digest()?, radio.telemetry());
        let report = radio.dsp_report()?;
        for anchor in [
            "Dp1.01.00R00",
            "0xc00bcdb2  [0x01c14044] = 0x11800000",
            "25 instructions  B15=0x1183e608  B14=0x1183eb20  branch=0x11820b40  A4=0xc20388c0",
            "82 records  2463 bytes  SHA-256 4c3a491f0a43826af16bde7d59cb8b83bec0d444a0c7f3e6d2e545c22582062a",
            "2 records  40 bytes  SHA-256 ed99f66c29a4f007c81c166cd1cdc0d35323e5ae4f880f1970d7417c952b0b76",
            "84 copy calls  20 pipelined loops  210 doubleword iterations  2503 payload bytes verified in order",
            "4012 startup fill iterations  14 word clears  8 dual stores",
            "12 reads  2 writes  ISTP=0x1183e800  IER=0x0303",
            "INT4..15 events [4, 5, 6, 7, 8, 67, 10, 11, 12, 13, 14, 15]",
            "L2/L1P/L1D modes [0, 4, 4]  240 MAR writes  enabled [17, 194]",
            "7 DSP task frames  12288 stack bytes  ready mask 0x001f",
            "priority 1  entry=0xc2035ae0  stack=0x11836260+0x0400  saved SP=0x11836618",
            "priority 0  entry=0x11828ce0  stack=0x11838e60+0x0400  saved SP=0x11839218",
            "7 DSP task handoffs",
            "task 2  priority 4  ready=0x001f  entry=0x1180f420  B15=0x11838258  blocked on 0x1183a200  saved SP=0x11838168",
            "task 4  priority 3  ready=0x000f  entry=0x11825540  B15=0x11838a58  blocked on 0x1183a2b0  saved SP=0x11838988",
            "task 1  priority 2  ready=0x0007  entry=0x11825840  B15=0x11837e58  blocked on 0x1183a258  saved SP=0x11837d70",
            "task 0  priority 1  ready=0x0003  entry=0xc2035ae0  B15=0x11836658",
            "8 records  42 configuration byte writes verified",
            "2018 additional configuration byte writes verified",
            "DSP mailbox 0x1183a200  24 bytes from 0x118365fc via node 0x11839260",
            "resumed task 2  ready=0x0013  ring=0x80009800  pending=1",
            "queued builder=0x800055e0  payload=[00, 00, 00, 00, 00, 00, 00, 00, 00, 00, 00, 00, 00, 00, 00, 00]",
            "DATA_0160  voice status=0x00  prompt count=749",
            "AMBE footer  modeled erased NOR  0x80000118=0x01  ready bit clear",
            "DDR mailbox 0x1183a258  two 32-byte posts from 0x11836624 via nodes [0x118394e0, 0x11839508]",
            "task 1  ready=0x0007  types [6, 0]  argument=2  table=0xc2039fd0  entry=0xc2037ea0",
            "4 × 512 Q15 values  SHA-256 e99ae7cedd2ed94fdd004f9d64dc6dcab425fd9255df0b57275d861897dd9de1",
            "18 × 40 cosine window  SHA-256 4aea4da5c7367aa0b345f4c4f8119ae76d4a840bed2d1f34cbdf755651912079",
            "PINMUX10=0x11441448  DIR01=0x1bfff7d6  OUT_DATA01=0x00000001",
            "McASP started  2 EDMA passes  20 GPIO serial words  7201238 folded delay groups",
            "Startup stopped at 0x80008d10  B15=0x11839238  IDLE before the first synthetic frame",
            "vector=0x1183e900  completion callback=0x118283a0  software interrupt=0x118149a0",
            "6 supplied EDMA completions  countdown [5, 4, 3, 2, 1, 0]  links [4420, 4400, 4420, 4400, 4420, 4400]  24 x 6 words from 0x1182cbb8",
            "TX links [4460, 4440, 4460, 4440, 4460, 4440]  576 words drained  0 nonzero",
            "firmware reached 0x11814c18  nodes [0x11839280, 0x118392a0]  callbacks [0x80005b20, 0x800069c0]",
            "task 2 deferred at 0x11814c1c  four audio calls returned",
            "audio notification node=0x118392c0  callback=0x80006820",
            "three messages consumed  two ring entries pending  task 6 restored via IRP",
            "INT8 publication [80, 80, 00, 01,",
            "INFO [44, 70, 31, 2e, 30, 31, 2e, 30, 30, 52, 30, 30, 01, 00, 00, 00]",
            "Isolated service call at 0x11814c18",
            "0x80000080  [80, 80, 00, 01, 00, 00, 00, 00, 00, 00, 00, 00, 00, 00, 00, 00, 00, 00, 00, 00]  matches modeled ARM startup packet",
            "CHIPSIG bit 2 set then cleared  0x80000118 unchanged at 0x01  no ARM delivery",
            "0x800055e0  group=0x00  command=0x80  length=1",
            "0x80005b20  group=0x00  command=0x90  length=1",
            "0x80005b60  group=0x00  command=0x92  length=2",
            "0x80005560  group=0x01  command=0x90  length=1",
            "0x80006820  group=0x01  command=0xa0  length=2",
            "0x80006760  group=0x03  command=0x91  length=4",
            "0x80006560  group=0x04  command=0x90  length=1",
            "0x800066a0  group=0x05  command=0x90  length=1",
            "0x800060a0  group=0x04  command=0xa0  length=1",
            "0x800060e0  group=0x05  command=0xa0  length=1",
            "0x80005ce0  group=0x04  command=0xa2  length=0",
            "0x80005d20  group=0x05  command=0xa2  length=0",
            "0x80005e60  group=0x04  command=0xa4  length=1",
            "0x80005ea0  group=0x05  command=0xa4  length=1",
            "154/154",
        ] {
            assert!(report.contains(anchor), "missing {anchor}");
        }
        assert_eq!(before, (radio.frame_digest()?, radio.telemetry()));
        reject_malformed_startup(&radio)?;
    }
    Ok(())
}

fn reject_malformed_startup(radio: &Radio) -> Result<()> {
    let mut changed = radio.images.dsp.clone();
    for (offset, replacement) in [
        (0, 0_u32),
        (0x40, 0),
        (0x20b40, 0), // compact stack pushes
        (0x20ba8, 0), // backward BNOP
        (0x24b40, 0), // pipelined copy
        (0x25f98, 0), // stack fill kernel
        (0x20f10, 0), // INTMUX access
        (0x26f94, 0), // memory attribute write
        (0x26eb8, 0), // task stack fill
        (0x27ca4, 0), // entry omitted from saved frame
        (0x27228, 0), // ready queue links
        (0x25d40, 0), // context save
        (0x28a94, 0), // branch to the selected task
        (0x4202a, 0), // first shared loop terminator
        (0x430ec, 0), // second shared loop mask
        (0x43130, 0), // first mailbox flag store, even when zero
        (0x434f4, 0), // masked configuration halfword
        (0x42a14, 0), // halfword store into a configuration record
        (0x23a90, 0), // semaphore result for the resumed waiter
        (0x0f9a4, 0), // queued builder pointer
        (0x14c18, 0), // service call
        (0x0f874, 0), // sequence store, even when zero
        (0x0f8c0, 0), // chip signal
        (0x45604, 0), // queued builder command store
        (0x988c0, 0),
        (0x988c0, u32::MAX),
        (0x988c4, 0x1183_ffff),
        (0x988c4, 0xc203_88c0),
    ] {
        let slot = changed
            .get_mut(offset..offset + 4)
            .context("short DSP fixture")?;
        let old = slot.to_vec();
        slot.copy_from_slice(&replacement.to_le_bytes());
        assert!(
            reset::inspect(&changed, 0x1180_0000, &radio.images.data, &ambe::erased()).is_err(),
            "accepted {offset:#x}"
        );
        changed
            .get_mut(offset..offset + 4)
            .context("short DSP fixture")?
            .copy_from_slice(&old);
    }
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn all_stock_tones_round_trip_and_select_real_arm_gates() -> Result<(), Box<dyn std::error::Error>>
{
    let mut radio = stock(DspMode::Reply)?;
    for index in 0..50_u8 {
        let tenths =
            u16::from_le_bytes(field(&radio.images.dsp, 0x48fe0 + usize::from(index) * 2)?);
        assert_eq!(radio.test_ctcss(tenths)?, Tone::Ctcss(index));
    }
    for index in 0..104_u8 {
        let code = u16::try_from(word(&radio.images.dsp, 0x48e40 + usize::from(index) * 4)? & 511)?;
        assert_eq!(radio.test_dcs(code)?, Tone::Dcs(index));
    }
    assert_eq!(radio.tone_label(Tone::Ctcss(8))?, "88.5 Hz");
    assert_eq!(radio.tone_label(Tone::Dcs(0))?, "023");
    assert!(
        radio.tone_label(Tone::Dcs(104)).is_err(),
        "out-of-bounds DCS label"
    );
    assert!(radio.test_dcs(0).is_err(), "accepted code 000");
    assert_eq!(radio.test_ctcss(900)?, Tone::Off);
    assert_eq!(radio.test_ctcss(600)?, Tone::Off);
    let mut station = Station {
        name: String::new(),
        hz: 144_000_000,
        level: 128,
        tone: radio.test_ctcss(885)?,
    };
    radio.set_station(station.clone())?;
    radio.tap(PanelKey::Digit(8))?;
    radio.tap(PanelKey::Digit(8))?;
    radio.advance(10)?;
    assert_eq!(radio.tone_matches()?, [Some(true), None]);
    station.tone = radio.test_ctcss(915)?;
    radio.set_station(station.clone())?;
    assert_eq!(radio.tone_matches()?, [Some(false), None]);
    station.tone = radio.test_dcs(0o023)?;
    radio.set_station(station)?;
    radio.tap(PanelKey::Digit(8))?;
    radio.advance(10)?;
    assert_eq!(radio.tone_matches()?, [Some(true), None]);
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn probe_and_tone_model_follow_local_edits_across_reload() -> Result<(), Box<dyn std::error::Error>>
{
    let stock = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
    let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
    let mut images = crate::Images::load(&stock, boot.as_deref())?;
    // Use a different CTCSS frequency at index 8 without relabeling it
    // in ARM code. Also change one byte in the first .cinit payload.
    images
        .dsp
        .get_mut(0x48ff0..0x48ff2)
        .context("CTCSS #8")?
        .copy_from_slice(&900_u16.to_le_bytes());
    *images.dsp.get_mut(0x988c8).context("initializer payload")? ^= 1;
    let mut radio = Radio::with_dsp(images, DspMode::Reply)?;
    let report = radio.dsp_report()?;
    assert!(report.contains("153/154"), "mismatch went unnoticed");
    assert!(
        report.contains("CTCSS #8 expects \"90.0  Hz\" at FIRMWARE +0x5138"),
        "wrong label location"
    );
    assert!(
        report.contains("891e27e91f6bd573b721473a799497881d3161e14eebac2c273cd5fbb4d5e21e"),
        "initializer edit missing in modeled L2"
    );
    assert!(
        report.contains("85073c543efe11c4bcd54028d3ae89dcb8c27d41423f132c80b27cfc74cfec35"),
        "tone edit missing in modeled shared RAM"
    );
    assert_eq!(radio.tone_label(Tone::Ctcss(8))?, "90.0 Hz");
    assert_eq!(radio.test_ctcss(885)?, Tone::Off);
    assert_eq!(radio.test_ctcss(900)?, Tone::Ctcss(8));
    let home = radio.frame_digest()?;
    radio.reload()?;
    assert_eq!(radio.dsp_report()?, report);
    assert_eq!(radio.frame_digest()?, home);
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn startup_uses_edited_interrupt_and_task_descriptors() -> Result<(), Box<dyn std::error::Error>> {
    let radio = stock(DspMode::Reply)?;
    let mut edited = radio.images.dsp.clone();
    // Event 8 belongs to the separate interrupt experiment. Rerouting
    // INT8 must leave both uninterrupted dispatch and the unlocked
    // service call usable, even with an invalid vector instruction.
    *edited.get_mut(0x98980).context("missing INT8")? = 9;
    edited
        .get_mut(0x3e908..0x3e90c)
        .context("INT8 vector")?
        .fill(0);
    let rerouted = reset::inspect(&edited, 0x1180_0000, &radio.images.data, &ambe::erased())?;
    let mut report = String::new();
    rerouted.describe(&mut report)?;
    assert!(report.contains("Isolated INT8 experiment skipped  event 8 rerouted"));
    assert!(report.contains("Startup stopped at 0x80008d10"));
    assert!(report.contains("matches modeled ARM startup packet"));
    assert!(rerouted.progress.interrupt.is_none());
    edited.clone_from(&radio.images.dsp);
    // Edit the INT9 selector in the 0x1183A128 record. Swap the
    // first two task entries, moving one target between DDR and L2.
    *edited.get_mut(0x98981).context("missing INT9")? = 66;
    for (offset, entry) in [(0x98d28, 0x1182_5840_u32), (0x98d74, 0xc203_5ae0)] {
        edited
            .get_mut(offset..offset + 4)
            .context("missing task")?
            .copy_from_slice(&entry.to_le_bytes());
    }
    let reset = reset::inspect(&edited, 0x1180_0000, &radio.images.data, &ambe::erased())?;
    assert_eq!(
        reset.progress.routes,
        [4, 5, 6, 7, 8, 66, 10, 11, 12, 13, 14, 15]
    );
    let order = reset
        .progress
        .handoffs
        .iter()
        .map(|h| h.index)
        .collect::<Vec<_>>();
    assert_eq!(order, [2, 4, 1]);
    assert_eq!(reset.progress.pc, 0xc203_5af4);
    assert!(reset.progress.ddr.is_none());
    assert!(reset.progress.interrupt.is_none());
    let tasks = reset.progress.tasks;
    assert_eq!(tasks.first().context("first task")?.entry, 0x1182_5840);
    assert_eq!(tasks.get(1).context("second task")?.entry, 0xc203_5ae0);
    assert_eq!(word(&radio.images.dsp, 0x98d28)?, 0xc203_5ae0);
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn mailbox_setup_and_isolated_builders_follow_edited_bytes()
-> Result<(), Box<dyn std::error::Error>> {
    let sections = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
    let mut data = std::fs::read(sections.join("DATA_00E0_0x00E00000.bin"))?;
    let voice = std::fs::read(sections.join("DATA_0160_0x01600000.bin"))?;
    *data.get_mut(0x40000).context("input byte")? = 0xa5;
    *data.get_mut(0x40080).context("output byte")? = 0x6f;
    *data.get_mut(0x29c60).context("local byte")? = 0xcd;
    for (byte, value) in data
        .get_mut(0x40100..0x40150)
        .context("configuration")?
        .iter_mut()
        .zip(0x80..=0xcf)
    {
        *byte = value;
    }
    // MVK.L2 1,B5 supplies a nonzero status at the start of the wrapper.
    *data.get_mut(0x423a7).context("status operand")? = 0x26;
    // Exchange only the two compact MVK operands of the channel builder.
    let replacement = field::<4>(&data, 0x455ec)?;
    data.get_mut(0x45b6c..0x45b70)
        .context("header operands")?
        .copy_from_slice(&replacement);
    let reset = reset::inspect(&data, 0x1180_0000, &voice, &ambe::erased())?;
    assert_eq!(reset.progress.headers, Some([0xa5, 0x6f, 0xcd]));
    let header = reset
        .builders
        .iter()
        .find(|h| h.pc == 0x8000_5b60)
        .context("missing builder")?;
    assert_eq!((header.group, header.command, header.length), (0, 0x80, 1));
    let post = reset.progress.post.context("no DSP post")?;
    assert_eq!(post.payload.first(), Some(&1));
    let service = reset.progress.service.context("no DSP service")?;
    assert_eq!(service.packet.first_chunk(), Some(&[0xe0, 0x80, 0, 1, 1]));
    assert_ne!(service.packet, crate::peer::STARTUP_PACKET);
    let irq = reset
        .progress
        .interrupt
        .context("no interrupt publication")?;
    assert_eq!(irq.publication.packet, service.packet);
    assert_eq!(irq.info[12], service.ready);
    // Redirect the wrapper to the status builder without touching the
    // original callback again. Both the ring and the packet must follow.
    data.get_mut(0x44198..0x4419c)
        .context("wrapper pointer")?
        .copy_from_slice(&0x022d_902a_u32.to_le_bytes());
    let changed = reset::inspect(&data, 0x1180_0000, &voice, &ambe::erased())?.progress;
    assert_eq!(changed.post.context("missing post")?.builder, 0x8000_5b20);
    assert_eq!(
        changed
            .service
            .context("missing service")?
            .packet
            .first_chunk(),
        Some(&[0xe0, 0x90, 0, 1, 1])
    );
    Ok(())
}
