// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! V1.03 Battery Saver uses the same interrupt gate as startup. INT8
//! continues to split input and service both mailboxes while asleep.
//! Only the guest branch around mixing and TX refill changes.

use super::super::super::{Cpu, GATE, Post, Trigger};
use anyhow::{Result, ensure};

const ACTIVE: u64 = 0;
const ASLEEP: u64 = 0x0000_0101_0000_0000;
const REQUEST: u64 = 1;
const COUNT: u64 = 1 << 56;
const ENTERING: u64 = 0x0001_0001_0000_0000;
const WAKING: u64 = 0x0001_0100_0000_0000;

// Audit the bytes the guest writes. The command callback sets the low
// byte. Each of the next six interrupts counts down to the status post.
fn next_gate(prior: u64) -> Result<u64> {
    match prior {
        ACTIVE | ASLEEP => Ok(prior),
        REQUEST => Ok(ENTERING + 5 * COUNT),
        x if x == ASLEEP | REQUEST => Ok(WAKING + 5 * COUNT),
        _ => match (prior % COUNT, prior / COUNT) {
            (ENTERING, 1) => Ok(ASLEEP),
            (WAKING, 1) => Ok(ACTIVE),
            (ENTERING | WAKING, 2..=5) => Ok(prior - COUNT),
            _ => anyhow::bail!("unsupported DSP power gate {prior:#018x}"),
        },
    }
}

pub(super) struct Power {
    pub(super) posted: bool,
    asleep: bool,
    serial: Option<bool>,
}

impl Power {
    pub(super) fn dispatch(
        cpu: &mut Cpu,
        trigger: &Trigger,
        post: &Post,
        link: u16,
    ) -> Result<Self> {
        let prior = cpu.memory.load(GATE, 8)?;
        let writebacks = cpu.saver_writebacks;
        cpu.dispatch_frame(trigger, link)?;
        let posted = cpu.pc == 0x1181_4b7c;
        if posted {
            cpu.deferred_post(post, 0)?;
            cpu.until(0x1181_4b94)?;
        }
        let gate = cpu.memory.load(GATE, 8)?;
        let asleep = gate & (1 << 40) != 0;
        ensure!(
            cpu.pc == 0x1181_4b94
                && gate == next_gate(prior)?
                && cpu.regs.read(false, 12)? == u32::from(asleep)
                && posted == (prior / COUNT == 1)
                && cpu.saver_writebacks == writebacks + u32::from(prior == REQUEST),
            "unexpected DSP power transition {prior:#018x} to {gate:#018x}"
        );
        let serial = if gate == ENTERING + 3 * COUNT {
            Some(true)
        } else if gate == WAKING + 5 * COUNT {
            Some(false)
        } else {
            None
        };
        Ok(Self {
            posted,
            asleep,
            serial,
        })
    }

    pub(super) fn serial(&mut self, cpu: &mut Cpu) -> Result<()> {
        let Some(entering) = self.serial.take() else {
            anyhow::bail!("unexpected DSP power serial transfer");
        };
        cpu.saver_serial(entering)
    }

    pub(super) fn finish_audio(&self, cpu: &mut Cpu, source: u32) -> Result<()> {
        ensure!(
            self.serial.is_none() && cpu.memory.load(0x8000_0130, 1)? == u64::from(self.asleep),
            "missing DSP power transfer or status"
        );
        if self.asleep {
            ensure!(
                cpu.pc == 0x1181_4d4c,
                "DSP refilled TX during Battery Saver"
            );
            cpu.until(0x1181_4d54)
        } else {
            ensure!(cpu.pc == 0x1181_4d10, "DSP skipped active audio");
            cpu.refill(source)
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_complete_power_countdowns_change_state() -> Result<(), Box<dyn std::error::Error>> {
        for (start, countdown, end) in [(ACTIVE, ENTERING, ASLEEP), (ASLEEP, WAKING, ACTIVE)] {
            assert_eq!(next_gate(start)?, start);
            let mut gate = start | REQUEST;
            for remaining in (1..=5).rev() {
                gate = next_gate(gate)?;
                assert_eq!(gate, countdown + COUNT * remaining);
            }
            assert_eq!(next_gate(gate)?, end);
            assert!(next_gate(countdown).is_err());
            assert!(next_gate(countdown + 6 * COUNT).is_err());
            assert!(next_gate(gate | REQUEST).is_err());
        }
        Ok(())
    }
}
