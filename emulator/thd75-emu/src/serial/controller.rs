// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! A local UART2 fixture for the V1.03 Home status indicator. The guest
//! sends H4 packets through DMA channel 31 and consumes replies on IRQ 61.
//! No host Bluetooth stack, discovery, pairing or application data.

use anyhow::{Result, bail, ensure};

use super::input::controller as send;
use crate::irq;
use crate::machine::{Cpu, num};

// Menu 930 commits its On/Off choice here before enabling the port.
fn enabled(cpu: &Cpu<'_>) -> Result<bool> {
    Ok(num(cpu, 0xc0c0_1078, 1)? == 1)
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum State {
    #[default]
    Off,
    Ready,
    Connecting,
    Connected,
}

impl crate::Radio {
    /// Request one synthetic inbound serial connection. First enable menu
    /// 930, return Home and allow 400 ticks for controller initialization.
    /// The firmware draws the indicator. Reboot discards the connection.
    ///
    /// # Errors
    ///
    /// Requires DSP service and a ready, idle controller. Fails if the
    /// guest does not complete the modeled serial negotiation.
    pub fn connect_virtual_peer(&mut self) -> Result<()> {
        let cpu = &mut self.cpu;
        ensure!(
            super::active(cpu) && enabled(cpu)? && cpu.get_data().output.controller == State::Ready,
            "serial peer requires idle controller (enable 930, return Home and wait:400)"
        );
        cpu.get_data_mut().output.controller = State::Connecting;
        // Connection Request, synthetic address 06:05:04:03:02:01.
        send(cpu, &[4, 4, 10, 1, 2, 3, 4, 5, 6, 0x0c, 2, 0x5a, 1])?;
        irq::service(cpu)?;
        ensure!(
            cpu.get_data().output.controller == State::Connected,
            "guest did not open the simulated serial channel"
        );
        Ok(())
    }
}

pub(super) fn respond(cpu: &mut Cpu<'_>, packet: &[u8]) -> Result<()> {
    match packet {
        [1, lo, hi, len, params @ ..] if usize::from(*len) == params.len() => {
            command(cpu, u16::from_le_bytes([*lo, *hi]), params)
        }
        [2, 1, 0x20, total, 0, len, 0, cid, 0, data @ ..]
            if usize::from(*total) == data.len() + 4 && usize::from(*len) == data.len() =>
        {
            ensure!(
                matches!(
                    cpu.get_data().output.controller,
                    State::Connecting | State::Connected
                ),
                "no virtual peer for controller data"
            );
            match cid {
                1 => signal(cpu, data)?,
                0x44 => serial(cpu, data)?,
                _ => bail!("unexpected serial channel"),
            }
            // One completed ACL packet on connection handle 1.
            send(cpu, &[4, 0x13, 5, 1, 1, 0, 1, 0])
        }
        _ => bail!("unexpected UART2 packet"),
    }
}

fn command(cpu: &mut Cpu<'_>, op: u16, params: &[u8]) -> Result<()> {
    let [lo, hi] = op.to_le_bytes();
    if op == 0x0406 && params == [1, 0, 0x13] {
        // Disconnect after closing both RFCOMM channels and L2CAP.
        send(cpu, &[4, 0x0f, 4, 0, 1, lo, hi])?;
        cpu.get_data_mut().output.controller = State::Off;
        return send(cpu, &[4, 5, 4, 0, 1, 0, 0x16]);
    }
    if matches!(op, 0x0409 | 0x040f | 0x0419 | 0x041b)
        && cpu.get_data().output.controller == State::Connecting
    {
        // Asynchronous link commands receive Command Status first.
        send(cpu, &[4, 0x0f, 4, 0, 1, lo, hi])?;
        return link(cpu, op, params);
    }
    let mut response = vec![4, 14, 4, 1, lo, hi, 0];
    match op {
        0xff36 | 0x0c03 => cpu.get_data_mut().output.controller = State::Off,
        0xff22 | 0x1003 => response.extend([0; 8]),
        0x1005 => response.extend([0xe0, 0, 0, 4, 0, 0, 0]),
        0x1004 => response.extend([1, 1, 0, 0, 0, 0, 0, 0, 0, 0]),
        0x0c17 | 0x0c44 => response.push(1),
        0x1001 => response.extend([2, 1, 0, 2, 13, 0, 0, 0]),
        0x1009 => response.extend([8, 9, 10, 11, 12, 13]),
        0x1002 => response.extend([0; 64]),
        0x080d => response.extend([1, 0]),
        0x0c24 if params == [4, 2, 0x62] => cpu.get_data_mut().output.controller = State::Ready,
        // Acknowledge the stock initialization writes. The fixture does
        // not install or execute the controller's vendor-specific data.
        0x080f | 0x0c01 | 0x0c13 | 0x0c18 | 0x0c1a | 0x0c24 | 0x0c33 | 0x0c45 | 0xfd06 | 0xfd0f
        | 0xfd1c | 0xfd76 | 0xfd80 | 0xfd82 | 0xfd87 | 0xfd93 | 0xfd97 | 0xfddc | 0xfe37
        | 0xfe38 | 0xff01 | 0xff05 | 0xff83 => {}
        // Unknown HCI command.
        _ => return send(cpu, &[4, 14, 4, 1, lo, hi, 1]),
    }
    let len = u8::try_from(response.len() - 3)?;
    if let [_, _, size, ..] = response.as_mut_slice() {
        *size = len;
    }
    send(cpu, &response)
}

fn link(cpu: &mut Cpu<'_>, op: u16, params: &[u8]) -> Result<()> {
    match (op, params) {
        (0x0409, [1, 2, 3, 4, 5, 6, 1]) => send(cpu, &[4, 3, 11, 0, 1, 0, 1, 2, 3, 4, 5, 6, 1, 0]),
        (0x040f, [1, 0, a, b]) => send(cpu, &[4, 0x1d, 5, 0, 1, 0, *a, *b]),
        (0x041b, [1, 0]) => send(cpu, &[4, 11, 11, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
        (0x0419, [1, 2, 3, 4, 5, 6, ..]) => {
            let mut name = vec![4, 7, 255, 0, 1, 2, 3, 4, 5, 6];
            name.extend(b"Virtual");
            name.resize(258, 0);
            send(cpu, &name)
        }
        _ => bail!("unexpected serial link request"),
    }
}

fn acl(cpu: &mut Cpu<'_>, cid: u8, data: &[u8]) -> Result<()> {
    let len = u8::try_from(data.len())?;
    let mut reply = vec![2, 1, 0x20, len + 4, 0, len, 0, cid, 0];
    reply.extend_from_slice(data);
    send(cpu, &reply)
}

// L2CAP signaling. Guest CID 0x40, peer CID 0x44, RFCOMM PSM 3.
fn signal(cpu: &mut Cpu<'_>, data: &[u8]) -> Result<()> {
    match data {
        [10, id, 2, 0, a, b] => {
            acl(cpu, 1, &[11, *id, 4, 0, *a, *b, 1, 0])?;
            acl(cpu, 1, &[2, 6, 4, 0, 3, 0, 0x44, 0])
        }
        [3, 6, 8, 0, 0x40, 0, 0x44, 0, 1, 0, ..] => Ok(()),
        [3, 6, 8, 0, 0x40, 0, 0x44, 0, 0, 0, 0, 0] => acl(cpu, 1, &[4, 7, 4, 0, 0x40, 0, 0, 0]),
        [4, id, _, 0, 0x44, 0, ..] => acl(cpu, 1, &[5, *id, 6, 0, 0x40, 0, 0, 0, 0, 0]),
        [5, 7, _, 0, 0x44, 0, 0, 0, 0, 0, ..] => acl(cpu, 0x40, &[3, 0x3f, 1, 0x1c]),
        [6, id, 4, 0, 0x44, 0, 0x40, 0] => acl(cpu, 1, &[7, *id, 4, 0, 0x44, 0, 0x40, 0]),
        _ => bail!("unexpected serial channel negotiation"),
    }
}

// Fixed RFCOMM control frames including their FCS. Only the stock
// negotiation of DLCI 4 is modeled. Never forward application data.
fn serial(cpu: &mut Cpu<'_>, data: &[u8]) -> Result<()> {
    match data {
        [3, 0x73, 1, 0xd7] => acl(
            cpu,
            0x40,
            &[3, 0xef, 21, 0x83, 17, 4, 0xf0, 7, 0, 0, 2, 0, 7, 0x70],
        ),
        [1, 0xef, 21, 0x81, 17, 4, ..] => acl(cpu, 0x40, &[19, 0x3f, 1, 0x96]),
        [19, 0x73, 1, 0x5d] => acl(cpu, 0x40, &[3, 0xef, 9, 0xe3, 5, 19, 0x8d, 0x70]),
        [1, 0xef, 9, 0xe3 | 0xe1, 5, 19, 0x8d, 0xaa] => Ok(()),
        [17, 0xff, 1, _, 0xa3] => {
            cpu.get_data_mut().output.controller = State::Connected;
            Ok(())
        }
        [17, 0x53, 1, 0x16] => acl(cpu, 0x40, &[17, 0x73, 1, 0x3c]),
        [1, 0x53, 1, 0x9c] => acl(cpu, 0x40, &[1, 0x73, 1, 0xb6]),
        _ => bail!("unsupported serial peer payload"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DspMode, Key, Radio};
    use anyhow::Context as _;
    use std::{env, path::PathBuf};

    fn toggle(radio: &mut Radio, key: Key) -> Result<()> {
        radio.select_menu("930")?;
        radio.press(Key::Enter)?;
        radio.press(key)?;
        radio.save_edit()?;
        radio.press(Key::Menu)?;
        radio.advance(400)
    }

    #[test]
    #[ignore = "requires THD75_SECTIONS and optionally THD75_BOOT"]
    fn virtual_peer_is_explicit_and_ends_on_power_cycle() -> Result<(), Box<dyn std::error::Error>>
    {
        let dir = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
        let mut radio =
            Radio::open_with_input(&dir, boot.as_deref(), None, DspMode::Reply, None, 8)?;
        assert!(radio.connect_virtual_peer().is_err(), "controller disabled");
        toggle(&mut radio, Key::Down)?;
        let idle = radio.frame_digest()?;
        let telemetry = radio.telemetry();
        let snapshot = radio.snapshot()?;
        radio.connect_virtual_peer()?;
        let connected = radio.frame_digest()?;
        assert_ne!(idle, connected);
        assert_eq!(
            connected,
            "d3034ef28c28697a1bccd9742d352655fb44000f9afb99a79fb4bb9ceba8fe5c"
        );
        assert_eq!(radio.telemetry().uart_received, telemetry.uart_received);
        assert!(
            radio.connect_virtual_peer().is_err(),
            "duplicate connection"
        );
        radio.rewind(&snapshot)?;
        assert_eq!(radio.frame_digest()?, idle);
        radio.connect_virtual_peer()?;
        assert_eq!(radio.frame_digest()?, connected);
        radio.power_cycle()?;
        radio.advance(400)?;
        assert_eq!(radio.frame_digest()?, idle);
        radio.connect_virtual_peer()?;
        toggle(&mut radio, Key::Up)?;
        assert!(radio.connect_virtual_peer().is_err(), "menu 930 disabled");
        toggle(&mut radio, Key::Down)?;
        radio.connect_virtual_peer()?;
        toggle(&mut radio, Key::Up)?;
        radio.power_cycle()?;
        assert!(
            !enabled(&radio.cpu)?,
            "disabled setting must survive reboot"
        );
        Ok(())
    }
}
