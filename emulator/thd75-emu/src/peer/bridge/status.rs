// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Exchange the entire shared bank at each channel status interrupt.
//! The ARM stays parked between interrupts, with no new timer ticks.

use anyhow::{Result, ensure};

use super::ack;
use crate::dsp;
use crate::machine::{Cpu, num};
use crate::peer::{RX, TX, pending};

fn check_shared(cpu: &Cpu<'_>, link: &dsp::Link) -> Result<()> {
    let shared = link.shared()?;
    ensure!(
        cpu.mem_read_as_vec(TX, shared.len())? == shared,
        "ARM and DSP shared banks differ"
    );
    Ok(())
}

fn interrupt(cpu: &mut Cpu<'_>, bank: &[u8]) -> Result<u32> {
    ensure!(
        !pending(cpu)? && num(cpu, RX, 1)? & 0x80 == 0,
        "ARM mailbox occupied before status"
    );
    cpu.mem_write(TX, bank)?;
    let mut packet = [0; 20];
    cpu.mem_read(RX, &mut packet)?;
    ack::channel(cpu, packet)
}

pub(super) fn receive(cpu: &mut Cpu<'_>, link: &mut dsp::Link) -> Result<String> {
    check_shared(cpu, link)?;
    let report = link.receive_paired(|bank| interrupt(cpu, bank))?;
    ensure!(
        !pending(cpu)? && num(cpu, RX, 4)? == 0x0204_9200,
        "incomplete ARM status exchange"
    );
    // The DSP has run nine more frames since the last IRQ 30.
    cpu.mem_write(TX, link.shared()?)?;
    Ok(report)
}

pub(super) fn retune(cpu: &mut Cpu<'_>, link: &mut dsp::Link) -> Result<String> {
    check_shared(cpu, link)?;
    let report = link.retune(|bank| interrupt(cpu, bank))?;
    ensure!(
        !pending(cpu)? && num(cpu, RX, 4)? == 0x0208_9200,
        "incomplete ARM retune exchange"
    );
    // Frame +90 ends on the last status acknowledgment. Both copies
    // must already match without refreshing the ARM's shared bank.
    check_shared(cpu, link)?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use std::{env, path::PathBuf};

    use anyhow::Context as _;

    use super::super::{commands, monitor, through_home};
    use super::*;
    use crate::peer::{CONTROL, QUEUE, STATE};
    use crate::{Images, startup};

    fn monitor_guest() -> Result<(Cpu<'static>, dsp::Link)> {
        let dir = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
        let images = Images::load(&dir, boot.as_deref())?;
        let (mut cpu, _guard) = startup::waiting_for_dsp(&images, startup::defaults(&images)?)?;
        let (mut link, _startup) = through_home(&mut cpu, |_| Ok(()))?;
        monitor(&mut cpu, &mut link)?;
        Ok((cpu, link))
    }

    #[test]
    #[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
    fn dsp_channel_status() -> Result<(), Box<dyn std::error::Error>> {
        let (mut cpu, mut link) = monitor_guest()?;
        assert_eq!(num(&cpu, CONTROL, 4)?, 0x02ff_030d);
        let tick = cpu.get_data().devices.ticks;
        let report = receive(&mut cpu, &mut link)?;
        assert!(
            report.contains("+21 B and +23 A status acknowledged"),
            "{report}"
        );
        assert!(
            report.contains("Tagged TX  0 nonzero of 2976 words"),
            "{report}"
        );
        assert_eq!(cpu.get_data().devices.ticks, tick);
        assert_eq!(num(&cpu, TX + 0x148, 4)?, 47);
        assert_eq!(num(&cpu, TX + 0x97d0, 4)?, 0x0009_00e0);
        assert_eq!(num(&cpu, CONTROL, 4)?, 0x04ff_050d);
        assert_eq!(num(&cpu, RX, 4)?, 0x0204_9200);
        assert_eq!(num(&cpu, TX, 4)?, 0x000c_0801);
        let shared = link.shared()?;
        assert!(
            cpu.mem_read_as_vec(TX, shared.len())? == shared,
            "stale ARM bank"
        );
        // Both genuine publications have been consumed. A repeat must
        // not re-enter IRQ 30, even if its busy bit is set again.
        let mut stale = [0; 20];
        cpu.mem_read(RX, &mut stale)?;
        stale[0] |= 0x80;
        cpu.mem_write(RX, &stale)?;
        assert!(
            ack::channel(&mut cpu, stale).is_err(),
            "accepted a repeated status"
        );
        assert_eq!(cpu.get_data().devices.peer.replies, 5);
        assert_eq!(cpu.get_data().devices.irq_counts.get(&30), Some(&5));
        Ok(())
    }

    #[test]
    #[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
    fn dsp_channel_status_after_retuning() -> Result<(), Box<dyn std::error::Error>> {
        let (mut cpu, mut link) = monitor_guest()?;
        let mut report = receive(&mut cpu, &mut link)?;
        let _levels = commands::receiver(&mut cpu, &mut link, &mut report)?;
        assert_eq!(num(&cpu, STATE, 2)?, 6);
        let tick = cpu.get_data().devices.ticks;
        let _report = retune(&mut cpu, &mut link)?;
        assert_eq!(num(&cpu, TX + 0x148, 4)?, 105);
        assert_eq!(num(&cpu, TX + 0x97d0, 4)?, 0x0000_01e5);
        assert_eq!(num(&cpu, CONTROL, 4)?, 0x08ff_091e);
        assert_eq!(num(&cpu, RX, 4)?, 0x0208_9200);
        assert_eq!(num(&cpu, TX, 4)?, 0x001d_0105);
        assert_eq!(num(&cpu, QUEUE, 2)?, 0);
        let shared = link.shared()?;
        assert!(
            cpu.mem_read_as_vec(TX, shared.len())? == shared,
            "stale ARM bank after retuning"
        );
        let devices = &cpu.get_data().devices;
        assert_eq!(devices.ticks, tick);
        assert_eq!(devices.peer.replies, 9);
        assert_eq!(devices.peer.sent, 30);
        assert_eq!(devices.irq_counts.get(&29), Some(&30));
        assert_eq!(devices.irq_counts.get(&30), Some(&9));
        Ok(())
    }
}
