// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

use super::*;
use crate::{DspMode, Key};

fn base() -> Vec<u8> {
    let mut bytes = vec![0xff; Radio::CONFIG_SIZE];
    for (dest, src) in bytes
        .iter_mut()
        .zip(b"TH-D75\xff\xffV1.03\xff\xff\xffTH-D75")
    {
        *dest = *src;
    }
    for x in bytes.iter_mut().skip(MESSAGE.start).take(16) {
        *x = 0;
    }
    bytes
}

#[test]
fn dr_selections_preserve_file_order_and_significant_spaces()
-> Result<(), Box<dyn std::error::Error>> {
    let mut data = base();
    for (start, call, hz, shift) in [
        (0x790, b"N0LAB  B", 438_500_000_u32, 5_000_000_u32),
        (0x7c0, b" K0ABC  ", 145_500_000, 0),
    ] {
        data.get_mut(start..start + 4)
            .context("frequency")?
            .copy_from_slice(&hz.to_le_bytes());
        data.get_mut(start + 4..start + 8)
            .context("offset")?
            .copy_from_slice(&shift.to_le_bytes());
        data.get_mut(start + 23..start + 31)
            .context("callsign")?
            .copy_from_slice(call);
    }
    assert_eq!(
        VirtualBackup::parse(data)?.dr_selections(),
        [
            Some(DrSelection {
                callsign: "N0LAB  B",
                frequency_hz: 438_500_000,
                offset_hz: 5_000_000
            }),
            Some(DrSelection {
                callsign: " K0ABC",
                frequency_hz: 145_500_000,
                offset_hz: 0
            }),
        ]
    );
    Ok(())
}

#[test]
fn invalid_dr_fields_affect_only_their_own_slot() -> Result<(), Box<dyn std::error::Error>> {
    let mut data = base();
    let hz = 145_500_000_u32;
    let expected = Some(DrSelection {
        callsign: "LAB",
        frequency_hz: hz,
        offset_hz: 0,
    });
    for start in [0x790, 0x7c0] {
        data.get_mut(start..start + 4)
            .context("frequency")?
            .copy_from_slice(&hz.to_le_bytes());
        data.get_mut(start + 4..start + 8)
            .context("offset")?
            .fill(0);
        data.get_mut(start + 23..start + 31)
            .context("callsign")?
            .copy_from_slice(b"LAB     ");
    }
    for call in [
        b"        ",
        b"LAB    \0",
        b"LAB\t    ",
        b"LAB \x7f   ",
        b"LAB \xc3\xa9  ",
    ] {
        let mut bad = data.clone();
        bad.get_mut(0x7a7..0x7af)
            .context("slot 1")?
            .copy_from_slice(call);
        assert_eq!(VirtualBackup::parse(bad)?.dr_selections(), [None, expected]);
    }
    for byte in [0, 0xff] {
        let mut bad = data.clone();
        bad.get_mut(0x7c0..0x7c4).context("slot 2")?.fill(byte);
        assert_eq!(VirtualBackup::parse(bad)?.dr_selections(), [expected, None]);
    }
    Ok(())
}

#[test]
fn startup_hints_are_not_import_rules() -> Result<(), Box<dyn std::error::Error>> {
    let mut bytes = base();
    assert!(matching_inputs(&bytes).is_empty(), "unknown marker");
    for (&letter, input) in b"95A99697204030B1".iter().zip(0_u8..) {
        *bytes.get_mut(0x81).context("marker")? = letter;
        assert!(matching_inputs(&bytes).contains(&input), "input {input}");
    }
    for (letter, inputs) in [(b'9', &[0, 3, 4, 6][..]), (b'0', &[9, 11, 13]), (b'a', &[])] {
        *bytes.get_mut(0x81).context("marker")? = letter;
        assert_eq!(matching_inputs(&bytes), inputs);
    }
    Ok(())
}

#[test]
fn selective_page_boundaries_and_conflicts() -> Result<(), Box<dyn std::error::Error>> {
    let old = VirtualBackup::parse(base())?;
    let mut data = base();
    for n in [0, 5, 6, 12, 999] {
        let [dir, fields, name] = ranges(n);
        data.get_mut(dir)
            .context("flags")?
            .copy_from_slice(&[0, 1, 3, 0xff]);
        data.get_mut(fields).context("record")?.fill(8);
        data.get_mut(name).context("label")?.fill(b'X');
    }
    *data.get_mut(LINKS.start + 29).context("link")? = 29;
    *data.get_mut(MESSAGE.start).context("message")? = b'A';
    let from = VirtualBackup::parse(data)?;
    let mut selection = BackupSelection {
        channels: [5, 6, 999].into(),
        ..BackupSelection::default()
    };
    let new = old.merge(&from, &selection)?;
    assert_eq!(new.changed_channels(&old), selection.channels);
    assert_eq!(new.channels().len(), 3);
    assert_eq!(new.message(), "");
    assert_eq!(new.compare(&old)?.payload_changed, 3 * (3 + 40 + 16));
    assert_eq!(new.compare(&old)?.header_changed, 0);
    assert!(
        new.merge(&from, &selection).is_err(),
        "overwritten occupied slots"
    );
    selection.replace = true;
    selection.message = true;
    selection.links = true;
    let replaced = new.merge(&from, &selection)?;
    assert_eq!(replaced.links().last(), Some(Some(29)));
    assert_eq!(replaced.message(), "A");
    assert_eq!(replaced.changed_pages(&new).collect::<Vec<_>>(), [0x10]);
    assert!(selection.channels.insert(1000));
    assert!(
        new.merge(&from, &selection).is_err(),
        "invalid channel accepted"
    );
    assert!(
        new.merge(&old, &BackupSelection::default()).is_err(),
        "empty merge"
    );
    assert!(
        VirtualBackup::parse(vec![0; Radio::CONFIG_SIZE]).is_err(),
        "malformed model"
    );
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn virtual_merge_restores_and_reexports() -> Result<(), Box<dyn std::error::Error>> {
    let sections = std::env::var_os("THD75_SECTIONS").context("set THD75_SECTIONS")?;
    let boot = std::env::var_os("THD75_BOOT");
    let mut radio = Radio::open(
        Path::new(&sections),
        boot.as_deref().map(Path::new),
        None,
        DspMode::Reply,
        None,
    )?;
    radio.store_memory(5)?;
    let base = VirtualBackup::parse(radio.export_config()?)?;
    radio.tune(145_500)?;
    radio.store_memory(12)?;
    radio.rename_memory(12, "Ridge")?;
    radio.set_memory_group(12, 2)?;
    radio.set_memory_lockout(12, true)?;
    radio.set_group_link(0, Some(2))?;
    radio.select_menu("903")?;
    radio.press(Key::Enter)?;
    radio.set_message_draft("Welcome 75")?;
    radio.save_edit()?;
    radio.press(Key::Menu)?;
    let source = VirtualBackup::parse(radio.export_config()?)?;
    assert_eq!(source.channels(), radio.memory_channels()?);
    let merged = base.merge(
        &source,
        &BackupSelection {
            channels: [12].into(),
            links: true,
            message: true,
            replace: false,
        },
    )?;
    assert_eq!(merged.message(), "Welcome 75");
    assert_eq!(merged.links().next(), Some(Some(2)));
    assert_eq!(merged.changed_channels(&base), [12].into());
    assert_eq!(
        merged.bytes().get(0x400..0x404),
        base.bytes().get(0x400..0x404)
    );
    radio.import_config(merged.bytes())?;
    assert_eq!(radio.memory_channels()?, merged.channels());
    assert!(
        radio.export_config()? == merged.bytes(),
        "merged backup changed on export"
    );
    radio.recall_memory(12)?;
    assert_eq!(radio.frequency_hz()?, 145_500_000);
    Ok(())
}

fn guest(input: u8) -> Result<Radio> {
    let sections = std::env::var_os("THD75_SECTIONS").context("set THD75_SECTIONS")?;
    let boot = std::env::var_os("THD75_BOOT");
    Radio::open_with_input(
        Path::new(&sections),
        boot.as_deref().map(Path::new),
        None,
        DspMode::Reply,
        None,
        input,
    )
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn alternate_keypad_and_store_list_round_trip() -> Result<(), Box<dyn std::error::Error>> {
    let mut radio = guest(9)?;
    radio.tune(145_500)?;
    radio.store_memory(12)?;
    radio.rename_memory(12, "Ridge")?;
    radio.store_priority()?;
    radio.store_program_limit(49, true)?;
    assert_eq!(radio.program_limits(49)?.1, Some(145_500_000));
    radio.select_menu("903")?;
    radio.press(Key::Enter)?;
    radio.set_message_draft("Hello")?;
    radio.save_edit()?;
    radio.press(Key::Menu)?;
    let file = VirtualBackup::parse(radio.export_config()?)?;
    assert_eq!(file.matching_inputs(), [9, 11, 13]);
    assert_eq!(file.tuning_hz(), [145_500_000, 433_000_000]);
    assert_eq!(file.priority_frequency_hz(), Some(145_500_000));
    assert_eq!(file.channels().first().context("memory")?.name, "Ridge");
    assert_eq!(file.message(), "Hello");
    assert_eq!(file.round_trip(&mut radio)?, BackupTrial::Exported(file));
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn startup_input_restore_is_directional() -> Result<(), Box<dyn std::error::Error>> {
    let mut zero = guest(0)?;
    zero.tune(145_500)?;
    zero.store_memory(12)?;
    let backup = VirtualBackup::parse(zero.export_config()?)?;
    let mut two = guest(2)?;
    let result = backup.round_trip(&mut two)?;
    let BackupTrial::Exported(replay) = result else {
        return Err(anyhow::anyhow!("unexpected result {result:?}").into());
    };
    let report = backup.compare(&replay)?;
    assert_eq!(report.header_changed, 1);
    assert_eq!(report.payload_changed, 0);
    assert_eq!(backup.bytes().get(0x81), Some(&b'9'));
    assert_eq!(replay.bytes().get(0x81), Some(&b'A'));
    assert!(
        two.memory_channels()?.is_empty(),
        "trial changed live radio"
    );
    assert_eq!(replay.round_trip(&mut zero)?, BackupTrial::RequiresMcp);
    assert_eq!(backup.round_trip(&mut guest(8)?)?, BackupTrial::Invalid);
    assert_eq!(zero.memory_channels()?, backup.channels());
    Ok(())
}
