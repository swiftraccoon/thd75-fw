// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Hold the first receiver command while ARM task 15 finishes tuning
//! and the next ADC completion publishes its squelch decision.

use std::fmt::Write as _;

use anyhow::{Result, ensure};

use crate::machine::{Cpu, num};
use crate::peer::{CONTROL, QUEUE, TX, monitor_dma, pending};
use crate::{devices, mic, serial};

pub(super) const FREQUENCY: u32 = 144_000_000;

pub(in crate::peer) fn observe(cpu: &mut Cpu<'_>, report: &mut String) -> Result<[u32; 2]> {
    ensure!(
        serial::active(cpu) && !pending(cpu)? && num(cpu, TX, 4)? == 0x000c_0801,
        "expected completed Monitor command"
    );
    let hook = monitor_dma(cpu)?;
    let result = serial::defer_dsp(cpu, |cpu| {
        let _ = cpu.get_data_mut().devices.signals.insert(FREQUENCY, 128);
        devices::settle(cpu)?;
        mic::drain(cpu, 255)?;
        // V1.03 publishes squelch in byte 2 on the *next* ADC completion
        // after tuning. The compare alone leaves the old decision intact.
        devices::compare(cpu)?;
        mic::drain(cpu, 255)
    });
    cpu.remove_hook(hook)?;
    result?;
    let queued = num(cpu, QUEUE, 2)?;
    ensure!(
        pending(cpu)?
            && cpu.get_data().devices.peer.sent == 13
            && num(cpu, TX, 4)? == 0x000d_0881
            && num(cpu, CONTROL, 1)? == 14 + queued,
        "ARM did not retain the first receiver command"
    );
    let levels = [num(cpu, TX + 0xd30, 4)?, num(cpu, TX + 0x1130, 4)?];
    let [a, b] = levels;
    ensure!(
        levels == [0x0001_8000, 0x7f],
        "unexpected ARM carrier levels A {a:#010x}, B {b:#010x}"
    );
    writeln!(
        report,
        "Synthetic 144 MHz carrier at level 128, ARM levels A {a:#010x}, B {b:#010x}\n\
         ARM command 0x8108 sequence 13 held during tuning, {queued} more queued"
    )?;
    Ok(levels)
}

// Task 15 changes the gate when its hysteresis expires. The shared
// level carries the previous decision until one more ADC completion.
// Keep the command pending across that final DMA transfer.
pub(super) fn transition(cpu: &mut Cpu<'_>, open: bool) -> Result<(u32, u32)> {
    let (publication, previous, level) = if open {
        (4, 0x8000, 0x0001_8000)
    } else {
        (8, 0x0001_007f, 0x7f)
    };
    let devices = &mut cpu.get_data_mut().devices;
    if open {
        ensure!(
            devices.signals.insert(FREQUENCY, 128).is_none(),
            "carrier already present"
        );
    } else {
        ensure!(
            devices.signals.remove(&FREQUENCY) == Some(128),
            "missing receiver carrier"
        );
        // As in reception::scheduled, keep the ADC active after the
        // last station disappears. No timer tick is advanced here.
        devices.settle_until = devices.ticks.saturating_add(10);
    }
    for sample in 1..=publication + 1 {
        devices::compare(cpu)?;
        ensure!(
            pending(cpu)? == (sample > publication),
            "unexpected carrier command before ADC {sample}"
        );
        mic::drain(cpu, 255)?;
        let published = sample >= publication;
        let expected = if sample > publication {
            level
        } else {
            previous
        };
        ensure!(
            pending(cpu)? == published
                && num(cpu, QUEUE, 2)? == 0
                && num(cpu, TX + 0x479, 1)? == u32::from(open == published)
                && num(cpu, TX + 0xd30, 4)? == expected
                && num(cpu, TX + 0x1130, 4)? == 0x7f,
            "unexpected ARM carrier transition at ADC {sample}"
        );
    }
    Ok((publication, level))
}
