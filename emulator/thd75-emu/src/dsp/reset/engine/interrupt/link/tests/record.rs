// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

use super::super::{command, word};
use super::home;
use anyhow::{Context as _, Result};

struct Observed {
    header: u32,
    handler: u32,
    callback: u32,
    flag: u32,
    payload: u8,
}

const COMMANDS: [Observed; 4] = [
    Observed {
        header: 0x001e_0581,
        handler: 0x8000_4be0,
        callback: 0x8000_63a0,
        flag: 0x1183_eb54,
        payload: 0,
    },
    Observed {
        header: 0x001f_0581,
        handler: 0x8000_4be0,
        callback: 0x8000_63a0,
        flag: 0x1183_eb54,
        payload: 0,
    },
    Observed {
        header: 0x011f_1481,
        handler: 0x8000_58a0,
        callback: 0x8000_6c20,
        flag: 0x1183_375f,
        payload: 1,
    },
    Observed {
        header: 0x011d_1581,
        handler: 0x8000_5860,
        callback: 0x8000_6c00,
        flag: 0x1183_3760,
        payload: 1,
    },
];

fn check(condition: bool, message: &str) -> Result<(), Box<dyn std::error::Error>> {
    if condition {
        Ok(())
    } else {
        Err(message.into())
    }
}

fn prepare(link: &mut super::super::Link, header: u32, payload: u8, received: u32) -> Result<()> {
    let cpu = &mut link.cpu;
    cpu.memory.store(0x8000_97e0, 4, u64::from(received))?;
    cpu.memory.store(0x8000_0000, 4, u64::from(header))?;
    cpu.memory.store(0x8000_0004, 1, u64::from(payload))?;
    // Menu 301 copies this shared recording enable byte to the DSP flag.
    cpu.memory.store(0x8000_0428, 1, 1)?;
    cpu.memory.store(0x1182_9c60, 4, u64::from(header))?;
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn recording_and_playback_targets_match_the_firmware_table()
-> Result<(), Box<dyn std::error::Error>> {
    let path = std::path::PathBuf::from(
        std::env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?,
    );
    let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
    for command in &COMMANDS {
        let (handler, callback) = command::targets(command.header)?;
        assert_eq!(
            (handler, callback),
            (command.handler, command.callback),
            "observed command targets for {:#010x}",
            command.header
        );
        let entry = 0x8000_9410 + 4 * ((command.header >> 8) & 0xff);
        let offset = usize::try_from(entry - 0x8000_0000 + 0x4_0000)?;
        let table = data
            .get(offset..offset + 4)
            .context("short group 1 handler table")?;
        assert_eq!(
            u32::from_le_bytes(table.try_into()?),
            handler,
            "firmware group 1 table entry at {entry:#010x}"
        );
    }
    for header in [
        0x001e_0581,
        0x001f_0581,
        0x011f_1481,
        0x011d_1581,
        0x005a_0581,
        0x015a_1481,
        0x015a_1581,
    ] {
        let (handler, callback) = command::targets(header)?;
        assert_eq!(
            command::targets(header & !0x00ff_0000)?,
            (handler, callback),
            "sequence bits changed targets for {header:#010x}"
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn recording_and_playback_targets_reject_unobserved_forms() -> Result<(), Box<dyn std::error::Error>>
{
    for header in [
        0x0100_0581,
        0x0000_1481,
        0x0000_1581,
        0x0100_0580,
        0x0100_0582,
        0x0100_1480,
        0x0100_1482,
        0x0100_1580,
        0x0100_1582,
        0x0100_0481,
    ] {
        check(
            command::targets(header).is_err(),
            "accepted unobserved command",
        )?;
    }
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn recording_and_playback_commands_dispatch_to_observed_handlers()
-> Result<(), Box<dyn std::error::Error>> {
    for command in &COMMANDS {
        let sequence = (command.header >> 16) & 0xff;
        let mut link = home()?;
        prepare(&mut link, command.header, command.payload, sequence)?;
        let post = link.post.clone();
        link.cpu
            .receive_command(&post, command.header, command.handler, command.callback)?;
        assert_eq!(
            word(&link.cpu.memory, 0x8000_98a4)?,
            command.callback,
            "handler callback for {:#010x}",
            command.header
        );
        assert_eq!(
            word(&link.cpu.memory, 0x1183_8214)?,
            command.callback,
            "stored callback for {:#010x}",
            command.header
        );
        assert_eq!(
            word(&link.cpu.memory, 0x1182_9c60)?,
            command.header,
            "command copy for {:#010x}",
            command.header
        );
        assert_eq!(
            link.cpu.memory.load(0x1182_9c64, 4)?,
            u64::from(command.payload),
            "payload copy for {:#010x}",
            command.header
        );
        assert_eq!(
            link.cpu.memory.load(command.flag, 1)?,
            1,
            "mode flag for {:#010x}",
            command.header
        );
        assert_eq!(
            word(&link.cpu.memory, 0x8000_97e0)?,
            sequence + 1,
            "command count for {:#010x}",
            command.header
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn recording_and_playback_dispatch_rejects_wrong_callback_handler_and_sequence()
-> Result<(), Box<dyn std::error::Error>> {
    for command in &COMMANDS {
        let sequence = (command.header >> 16) & 0xff;
        let mut link = home()?;
        prepare(&mut link, command.header, command.payload, sequence)?;
        let post = link.post.clone();
        let error = link
            .cpu
            .receive_command(&post, command.header, command.handler, command.callback ^ 2)
            .err()
            .context("accepted wrong callback")?;
        assert!(
            error
                .root_cause()
                .to_string()
                .contains(&format!("{:#x}", command.callback)),
            "{error:#}"
        );

        let mut link = home()?;
        prepare(&mut link, command.header, command.payload, sequence)?;
        let post = link.post.clone();
        let error = link
            .cpu
            .receive_command(&post, command.header, command.handler ^ 4, command.callback)
            .err()
            .context("accepted wrong handler")?;
        assert!(
            error
                .root_cause()
                .to_string()
                .contains("unexpected DSP command target"),
            "{error:#}"
        );

        let mut link = home()?;
        prepare(
            &mut link,
            command.header,
            command.payload,
            sequence.wrapping_add(1),
        )?;
        let post = link.post.clone();
        let error = link
            .cpu
            .receive_command(&post, command.header, command.handler, command.callback)
            .err()
            .context("accepted wrong sequence")?;
        assert!(
            error.root_cause().to_string().contains("sequence differs"),
            "{error:#}"
        );
    }
    Ok(())
}
