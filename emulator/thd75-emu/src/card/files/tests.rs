// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Stock media tests exercise menus 810 and 812 and the card edge handlers.

use super::*;
use crate::card::{
    CLUSTER, DATA, FAT_SECTORS, ROOT, SECTOR, START, blank, restart_prompt, sector_mut,
};
use crate::{
    DrSelection, DspMode, MicKey, PanelKey, VirtualBackup, devices::CARD_PIN, machine::word,
};
use std::{env, path::PathBuf};

#[test]
fn long_names_preserve_data_and_reject_shadowing() -> Result<(), Box<dyn std::error::Error>> {
    let stamp = stamp("2026-12-14 13:21:58")?;
    assert_eq!(stamp, [0xbd, 0x6a, 0x8e, 0x5d]);
    let bytes = vec![0xa5; CLUSTER * 2 + 1];
    let mut disk = blank()?;
    for name in [
        "A",
        "abcdefghijklm",
        "abcdefghijklmnopqrstuvwxyz",
        "two words.txt",
    ] {
        let path = format!("/{name}");
        disk = Volume::open(&disk)?.insert(&path, &bytes, stamp)?;
        let volume = Volume::open(&disk)?;
        let entry = volume.entries("/")?.last().context("missing file")?;
        assert_eq!(entry.meta.name, name);
        let short = format!("/{}", entry.meta.alias);
        assert_eq!(volume.read(&path)?, bytes);
        assert_eq!(volume.read(&short.to_lowercase())?, bytes);
        assert!(volume.insert(&short, &[], stamp).is_err());
        assert!(
            volume
                .insert(&path.to_ascii_uppercase(), &[], stamp)
                .is_err()
        );
    }
    let empty = Volume::open(&disk)?.insert("/empty.dat", &[], stamp)?;
    assert_eq!(Volume::open(&empty)?.read("/empty.dat")?, b"");
    let invalid = [
        "/",
        "file",
        "//file",
        "/./file",
        "/../file",
        "/foo\\bar",
        "/.hide",
        "/nul\0",
        "/bad.",
        "/bar?",
        "/missing/ok",
        "/é",
    ];
    let volume = Volume::open(&disk)?;
    for path in invalid {
        assert!(
            volume.insert(path, &[], stamp).is_err(),
            "accepted {path:?}"
        );
    }
    assert!(
        volume
            .insert(&format!("/{}", "a".repeat(256)), &[], stamp)
            .is_err()
    );
    assert!(volume.insert("/too-big", &disk, stamp).is_err());
    Ok(())
}

#[test]
fn corrupt_names_and_allocations_fail_closed() -> Result<(), Box<dyn std::error::Error>> {
    let mut disk = Volume::open(&blank()?)?.insert("/name.ext", b"data", [0; 4])?;
    for (sector, index) in [
        (START, 13),     // sectors per cluster
        (ROOT, 13),      // long name checksum
        (ROOT, 0),       // long name ordinal
        (ROOT, 32 + 26), // cluster reference
        (START + 1, 4),  // first FAT only
    ] {
        *sector_mut(&mut disk, sector)?
            .get_mut(index)
            .context("bad test index")? ^= 1;
        assert!(
            Volume::open(&disk).is_err(),
            "missed sector {sector} byte {index}"
        );
        *sector_mut(&mut disk, sector)?
            .get_mut(index)
            .context("bad test index")? ^= 1;
    }
    for fat in [START + 1, START + 1 + FAT_SECTORS] {
        sector_mut(&mut disk, fat)?[6..8].copy_from_slice(&[255; 2]);
    }
    assert!(Volume::open(&disk).is_err(), "accepted orphan cluster");
    Ok(())
}

#[test]
fn directory_growth_can_split_a_long_name_over_two_clusters()
-> Result<(), Box<dyn std::error::Error>> {
    let mut disk = blank()?;
    let entry = sector_mut(&mut disk, ROOT)?;
    entry[..11].copy_from_slice(b"FOLDER     ");
    entry[11] = 16;
    entry[26] = 2;
    for fat in [START + 1, START + 1 + FAT_SECTORS] {
        sector_mut(&mut disk, fat)?[4..6].fill(255);
    }
    let data = DATA * SECTOR;
    let entries = disk
        .get_mut(data..data + CLUSTER)
        .context("test folder")?
        .as_chunks_mut::<32>()
        .0;
    for (i, row) in entries.iter_mut().take(63).enumerate() {
        row[..11].copy_from_slice(format!("F{i:07}TXT").as_bytes());
        row[11] = 32;
    }
    let path = "/folder/cross cluster boundary.bin";
    let extended = Volume::open(&disk)?.insert(path, b"hello", [0; 4])?;
    let volume = Volume::open(&extended)?;
    assert_eq!(volume.entries("/FOLDER/")?.len(), 64);
    assert_eq!(volume.read(path)?, b"hello");
    Ok(())
}

fn stock() -> Result<Radio> {
    let dir = PathBuf::from(env::var_os("THD75_SECTIONS").context("stock extraction")?);
    let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
    Radio::open(&dir, boot.as_deref(), None, DspMode::Reply, None)
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn guest_captures_survive_import_and_restart() -> Result<(), Box<dyn std::error::Error>> {
    let mut radio = stock()?;
    radio.assign_capture(MicKey::Pf1)?;
    let bmp = radio.capture(MicKey::Pf1)?;
    let folder = "/KENWOOD/TH-D75/CAPTURE";
    let files = radio.sd_entries(folder)?;
    let first = files.first().context("missing capture")?;
    assert_eq!(radio.sd_read(&format!("{folder}/{}", first.name))?, bmp);
    let start = radio.cpu.get_data().devices.ticks;
    let name = format!("{folder}/a local file.txt");
    radio.sd_import(&name, b"settings")?;
    assert_eq!(radio.cpu.get_data().devices.ticks, start + 111);
    assert!(radio.sd_import(&name, b"duplicate").is_err());
    assert_eq!(radio.cpu.get_data().devices.ticks, start + 111);
    radio.reload()?;
    assert_eq!(radio.sd_read(&name)?, b"settings");
    assert_eq!(radio.sd_read(&format!("{folder}/{}", first.alias))?, bmp);
    let _next = radio.capture(MicKey::Pf1)?;
    assert_eq!(radio.sd_entries(folder)?.len(), 3);
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn backup_on_the_inserted_card_is_visible_in_guest_menu_810()
-> Result<(), Box<dyn std::error::Error>> {
    let mut first = stock()?;
    first.tune(145_500)?;
    first.store_memory(12)?;
    let backup = first.export_config()?;
    let folder = "/KENWOOD/TH-D75/SETTINGS/DATA";
    let files = first.sd_entries(folder)?;
    let name = &files.first().context("missing guest backup")?.name;
    let path = format!("{folder}/{name}");
    drop(first);
    let mut second = stock()?;
    second.sd_import(&path, &backup)?;
    assert_eq!(second.memory_name(12)?, None);
    second.select_menu("810")?;
    second.tap(PanelKey::Digit(0))?;
    second.tap(PanelKey::Enter)?;
    assert!(
        restart_prompt(&second.cpu)?,
        "guest did not accept the imported backup"
    );
    second.tap(PanelKey::Ab)?;
    second.recall_memory(12)?;
    assert_eq!(second.frequency_hz()?, 145_500_000);
    assert_eq!(second.sd_read(&path)?, backup);
    Ok(())
}

const LIST_PATH: &str = "/KENWOOD/TH-D75/SETTINGS/RPT_LIST/TEST.tsv";
const LIST_HEADER: &str = concat!(
    "\u{feff}Wn\tWorld Region\tCn\tCountry\tGn\tGroup\tCallsign\tGateway\tLockout\t",
    "Name\tSub Name\tFrequency\tShift\tOffset\tMode\tUplink Tone\tDownlink Tone\t",
    "Position\tLat DD\tLat MM.mm\tN/S\tLon DDD\tLon MM.mm\tE/W\tTime Zone\t",
    "TH-D74A\tTH-D74E\tTH-D74\tAux 1\tAux 2\tAux 3\r\n",
);

// V1.03 expects a BOM, 31 tab-separated fields and CRLF line endings.
fn repeater_list(rows: &str) -> Vec<u8> {
    LIST_HEADER
        .encode_utf16()
        .chain(rows.encode_utf16())
        .flat_map(u16::to_le_bytes)
        .collect()
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn repeater_import_uses_the_column_for_the_startup_input() -> Result<(), Box<dyn std::error::Error>>
{
    let dir = PathBuf::from(env::var_os("THD75_SECTIONS").context("stock extraction")?);
    let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
    let mut rows = String::new();
    for (id, flags) in [
        ('A', "On\tOff\tOff"),
        ('E', "Off\tOn\tOff"),
        ('J', "Off\tOff\tOn"),
        ('Z', "On\tOn\tOn"),
    ] {
        use std::fmt::Write as _;
        write!(
            rows,
            "1\tTest\t1\tLab\t1\tBench\tN0LA{id}  B\tN0LA{id}  G\tOff\tLab{id}\tRoom1\t\
            438.5\t-\t5\tDigital\tOff\tOff\tInvalid\t0\t0\tN\t0\t0\tE\t+00:00\t{flags}\tZZZ\tLAB\t\r\n"
        )?;
    }
    let list = repeater_list(&rows);
    for (input, name) in [(0, b"LabE"), (8, b"LabA"), (9, b"LabJ")] {
        let mut radio =
            Radio::open_with_input(&dir, boot.as_deref(), None, DspMode::Reply, None, input)?;
        radio.sd_import(LIST_PATH, &list)?;
        radio.select_menu("812")?;
        for _ in 0..3 {
            radio.tap(PanelKey::Enter)?;
        }
        assert!(restart_prompt(&radio.cpu)?, "input {input}");
        radio.tap(PanelKey::Ab)?;
        let backup = radio.export_config()?;
        assert_eq!(
            backup.get(0x2_a100..0x2_a104),
            Some(name.as_slice()),
            "input {input}"
        );
        assert_eq!(backup.get(0x2_a150..0x2_a154), Some(b"LabZ".as_slice()));
        assert_eq!(backup.get(0x2_a1a0..0x2_a1a4), Some([0xff; 4].as_slice()));
    }
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn guest_imports_a_synthetic_repeater_list_at_menu_812() -> Result<(), Box<dyn std::error::Error>> {
    let list = repeater_list(concat!(
        "1\tTest\t1\tLab\t1\tBench\tN0LAB  B\tN0LAB  G\tOff\tAzureTest\tRoom1\t",
        "438.5\t-\t5\tDigital\tOff\tOff\tInvalid\t0\t0\tN\t0\t0\tE\t+00:00\tOn\tOn\tOn\tZZZ\tLAB\t\r\n",
    ));
    let dir = PathBuf::from(env::var_os("THD75_SECTIONS").context("stock extraction")?);
    let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
    let fresh = || Radio::open_with_input(&dir, boot.as_deref(), None, DspMode::Reply, None, 8);
    let mut radio = fresh()?;
    // V1.03 stores the name and subname in 16-byte fields, then two
    // eight-byte callsigns and the frequency and offset in Hz.
    let mut record = Vec::new();
    for field in [b"AzureTest".as_slice(), b"Room1"] {
        let end = record.len() + 16;
        record.extend_from_slice(field);
        record.resize(end, 0);
    }
    record.extend_from_slice(b"N0LAB  BN0LAB  G");
    let frequency = 438_500_000_u32.to_le_bytes();
    let shift = 5_000_000_u32.to_le_bytes();
    record.extend_from_slice(&frequency);
    record.extend_from_slice(&shift);
    // Locate the first record by content. The settings store can move
    // a page during writeback, so its physical offset is not stable.
    let page = |bytes: &[u8]| {
        bytes
            .as_chunks::<256>()
            .0
            .iter()
            .find(|p| p.starts_with(&record))
            .copied()
    };
    radio.sd_import(LIST_PATH, &list)?;
    assert_eq!(page(&radio.cpu.get_data().nor.data), None);
    radio.select_menu("812")?;
    for _ in 0..3 {
        radio.tap(PanelKey::Enter)?;
    }
    assert!(restart_prompt(&radio.cpu)?, "guest declined repeater list");
    let saved = page(&radio.cpu.get_data().nor.data).context("missing imported repeater")?;
    let previous = std::rc::Rc::clone(&radio.cpu.get_data().generation);
    radio.tap(PanelKey::Ab)?;
    assert!(
        !std::rc::Rc::ptr_eq(&previous, &radio.cpu.get_data().generation),
        "guest did not restart"
    );
    assert_eq!(radio.screen()?.state, View::Home);
    assert_eq!(radio.sd_read(LIST_PATH)?, list);
    assert_eq!(page(&radio.cpu.get_data().nor.data), Some(saved));
    let nor = radio.cpu.get_data().nor.data.clone();
    radio.reload()?;
    assert_eq!(radio.screen()?.state, View::Home);
    assert_eq!(radio.cpu.get_data().nor.bus_writes, 0);
    assert!(
        radio.cpu.get_data().nor.data == nor,
        "startup changed settings twice"
    );
    assert_eq!(radio.sd_read(LIST_PATH)?, list);
    let backup = radio.export_config()?;
    drop(radio);
    // Menu 800 includes a 256-byte header. At +78 and +79 of the
    // first 80-byte record this fixture exports FF FF in place of
    // the 01 00 on the NOR page. All other bytes on this page match.
    let mut expected = saved;
    let tail = expected.get_mut(78..80).context("record tail")?;
    assert_eq!(tail, [1, 0]);
    tail.fill(0xff);
    assert_eq!(backup.get(0x2_a100..0x2_a200), Some(expected.as_slice()));
    let backup = VirtualBackup::parse(backup)?;
    let selected = DrSelection {
        callsign: "N0LAB  B",
        frequency_hz: 438_500_000,
        offset_hz: 5_000_000,
    };
    assert_eq!(backup.dr_selections(), [Some(selected); 2]);
    // Menu 810 should recover the row on a second radio whose card
    // has never held the source list.
    let mut second = fresh()?;
    second.import_config(backup.bytes())?;
    assert_eq!(second.screen()?.state, View::Home);
    assert_eq!(page(&second.cpu.get_data().nor.data), Some(expected));
    let replay = second.export_config()?;
    assert!(replay == backup.bytes(), "menu 810 re-export mismatch");
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn unarmed_card_detect_restores_pre_import_state() -> Result<(), Box<dyn std::error::Error>> {
    let mut radio = stock()?;
    word(&mut radio.cpu, CARD_PIN + 12, 0)?;
    let before = radio.frame_digest()?;
    let ticks = radio.cpu.get_data().devices.ticks;
    let disk = radio.cpu.get_data().devices.card.disk.clone();
    let error = radio
        .sd_import("/new.txt", b"data")
        .err()
        .context("expected failure")?;
    assert!(error.to_string().contains("edge not armed"), "{error:#}");
    assert_eq!(radio.frame_digest()?, before);
    assert_eq!(radio.cpu.get_data().devices.ticks, ticks);
    assert!(
        radio.cpu.get_data().devices.card.disk == disk,
        "card changed"
    );
    Ok(())
}

struct TempDir(PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        drop(fs::remove_dir_all(&self.0));
    }
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn explicit_host_paths_never_replace_existing_files() -> Result<(), Box<dyn std::error::Error>> {
    let path = env::temp_dir().join(format!("thd75-card-{}", std::process::id()));
    #[cfg(unix)]
    let mut builder = fs::DirBuilder::new();
    #[cfg(not(unix))]
    let builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        let _ = builder.mode(0o700);
    }
    builder.create(&path)?;
    let folder = TempDir(path);
    let source = folder.0.join("source");
    let dest = folder.0.join("destination");
    let card = "/Local file.bin";
    fs::write(&source, b"local data")?;
    let mut radio = stock()?;
    assert!(radio.sd_import_file(card, &folder.0).is_err());
    #[cfg(unix)]
    {
        let link = folder.0.join("link");
        std::os::unix::fs::symlink(&source, &link)?;
        assert!(radio.sd_import_file(card, &link).is_err());
    }
    radio.sd_import_file(card, &source)?;
    fs::write(&source, b"new data")?;
    assert!(radio.sd_import_file(card, &source).is_err());
    assert!(radio.sd_export_file(card, &source).is_err());
    assert_eq!(fs::read(&source)?, b"new data");
    radio.sd_export_file(card, &dest)?;
    assert_eq!(fs::read(&dest)?, b"local data");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(dest.metadata()?.permissions().mode() & 0o077, 0);
    }
    Ok(())
}

#[test]
fn full_root_can_reuse_deleted_slots_without_hiding_later_files()
-> Result<(), Box<dyn std::error::Error>> {
    let mut disk = blank()?;
    let root = disk
        .get_mut(ROOT * SECTOR..DATA * SECTOR)
        .context("test root")?
        .as_chunks_mut::<32>()
        .0;
    for (n, row) in root.iter_mut().enumerate() {
        row[..11].copy_from_slice(format!("F{n:07}TXT").as_bytes());
        row[11] = 32;
    }
    assert!(
        Volume::open(&disk)?
            .insert("/one", b"data", [0; 4])
            .is_err()
    );
    let root = sector_mut(&mut disk, ROOT)?;
    root[0] = 0xe5;
    root[32] = 0xe5;
    let updated = Volume::open(&disk)?.insert("/one", b"data", [0; 4])?;
    let volume = Volume::open(&updated)?;
    assert_eq!(volume.read("/one")?, b"data");
    assert_eq!(volume.read("/F0000002.TXT")?, b"");
    assert_eq!(volume.entries("/")?.len(), 511);
    Ok(())
}
