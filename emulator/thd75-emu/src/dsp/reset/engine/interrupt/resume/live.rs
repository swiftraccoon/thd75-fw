// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! The audio interrupt can wake task 2 more than once. It consumes one
//! semaphore token per additional message before returning to idle.

use super::{Cpu, Post, RECEIVE, Registers, word};
use crate::dsp::reset::engine::post::{ROWS, check_notification};
use anyhow::{Context as _, Result, ensure};

pub(in crate::dsp::reset::engine::interrupt) struct Batch<'a> {
    pub replies: u32,
    pub queued: u32,
    pub groups: u32,
    pub changes: usize,
    pub power: bool,
    pub channels: &'a [[u8; 2]],
}

impl Batch<'_> {
    // A power edge precedes ring service. The channel state changes
    // observed in the audio ISR precede the DSP's mode-specific posts.
    fn service(&self, index: usize) -> bool {
        self.queued != 0 && index == usize::from(self.power)
    }

    // The power edge is checked first, then the channel transitions
    // recorded by the live path. Channel 2 is the reset notification
    // and is parsed separately from check_notification, which accepts
    // startup receiver channels 0 and 1 only.
    fn notification(&self, index: usize, builder: u32, payload: &[u8]) -> Result<()> {
        if self.power && index == 0 {
            ensure!(builder == 0x8000_5b20, "incorrect DSP power builder");
            ensure!(
                payload == 0_u128.to_le_bytes(),
                "incorrect payload for DSP builder {builder:#010x} {payload:02x?}"
            );
            return Ok(());
        }
        let channel_index = index
            .checked_sub(usize::from(self.power) + usize::from(self.queued != 0))
            .context("missing DSP channel notification index")?;
        if let Some(&[channel, value]) = self.channels.get(channel_index) {
            ensure!(builder == 0x8000_5b60, "incorrect DSP channel builder");
            let expected = channel_payload(channel, value)?;
            ensure!(
                payload == expected.to_le_bytes(),
                "incorrect payload for DSP builder {builder:#010x} {payload:02x?}"
            );
            return Ok(());
        }
        check_notification(builder, payload)
    }
}

// Channel 0 and 1 report a receiver transition in 0..=3. Channel 2 is
// the reset notification record and reports value 0.
fn channel_payload(channel: u8, value: u8) -> Result<u128> {
    match (channel, value) {
        (0 | 1, value @ 0..=3) => Ok(u128::from(channel) | (u128::from(value) << 8)),
        (2, 0) => Ok(2),
        _ => anyhow::bail!("invalid DSP channel notification {channel} {value}"),
    }
}

impl Cpu {
    pub(in crate::dsp::reset::engine::interrupt) fn resume_live(
        &mut self,
        post: &Post,
        prior: &Registers,
        batch: &Batch<'_>,
    ) -> Result<()> {
        let head = post.mailbox + 0x18;
        let tokens = usize::try_from(self.memory.load(post.mailbox + 0x34, 2)?)?;
        let required =
            usize::from(batch.power) + usize::from(batch.queued != 0) + batch.channels.len();
        if word(&self.memory, head)? == head {
            ensure!(
                required == 0 && tokens == 0 && word(&self.memory, head + 4)? == head,
                "missing DSP mailbox messages"
            );
            ensure!(
                self.worker_post()?.is_none(),
                "pending DSP worker without an audio message"
            );
            return self.finish_interrupt(prior);
        }
        let worker = self.worker_post()?;
        self.check_receiver_wakeup(post)?;
        let expected = self.live_ready(post, worker.as_ref())?;
        let count = tokens + 1;
        ensure!(
            count >= required && count <= usize::try_from(ROWS)? && batch.queued <= ROWS,
            "wrong live DSP mailbox count {count}"
        );
        let kinds: Vec<_> = (0..count).map(|i| u32::from(batch.service(i))).collect();
        let mut nodes = vec![0; count];
        let mut builders = vec![0; count];
        self.check_nodes_ready(post, &kinds, &mut nodes, &mut builders, expected)?;
        let receiver = self
            .progress
            .tasks
            .get(post.receiver)
            .context("unknown DSP receiver")?;
        let before = expected & !(1 << receiver.priority);
        self.unlock_receiver(post, prior, expected, before)?;
        let mut written = batch
            .replies
            .checked_add(batch.queued)
            .context("DSP ring overflow")?;
        let mut pending = batch.queued;
        for (i, (&node, builder)) in nodes.iter().zip(builders).enumerate() {
            if i != 0 {
                self.until(RECEIVE)?;
                ensure!(
                    self.regs.read(false, 4)? == post.mailbox
                        && self.regs.read(false, 6)? == u32::MAX,
                    "DSP missed a deferred receive"
                );
            }
            let rest = nodes.get(i + 1..).context("missing DSP mailbox tail")?;
            let message = self.receive_deferred(post, node, rest)?;
            if batch.service(i) {
                ensure!(builder == 0x8000_69c0, "wrong DSP service callback");
                self.until(0x1180_f748)?;
                self.until(0x1180_f7a4)?;
                pending -= 1;
                let _packet =
                    self.publish_row(post, batch.groups, batch.changes, batch.replies, pending)?;
            } else {
                batch.notification(i, builder, &message[8..])?;
                let (_, depth) = self.enqueue(&message, written)?;
                written += 1;
                pending += 1;
                ensure!(depth == pending, "incorrect live DSP ring depth");
            }
        }
        self.block_live_receiver(post, prior, worker.as_ref())
    }
}

#[cfg(test)]
mod tests {
    use super::Batch;
    use anyhow::Result;

    #[test]
    fn dv_notification_builders_require_one_byte_flag() -> Result<(), Box<dyn std::error::Error>> {
        let batch = Batch {
            replies: 0,
            queued: 0,
            groups: 0,
            changes: 0,
            power: false,
            channels: &[],
        };
        for builder in [0x8000_3e40, 0x8000_3ec0] {
            for flag in [0, 1] {
                let mut payload = [0; 16];
                payload[0] = flag;
                batch.notification(0, builder, &payload)?;
                for (index, value) in [(0, 2), (1, 1), (15, 1)] {
                    let mut wrong = payload;
                    if let Some(byte) = wrong.get_mut(index) {
                        *byte = value;
                    }
                    assert!(
                        batch.notification(0, builder, &wrong).is_err(),
                        "accepted DV payload {wrong:02x?} for builder {builder:#010x}"
                    );
                }
            }
        }
        for builder in [0x8000_3e44, 0x8000_3ec4] {
            assert!(
                batch.notification(0, builder, &[0; 16]).is_err(),
                "accepted adjacent DV builder {builder:#010x}"
            );
        }
        assert!(
            batch.notification(0, 0x8000_3e40, &[0; 16]).is_ok(),
            "rejected zero DV flag"
        );
        Ok(())
    }

    #[test]
    fn dv_frame_sync_builder_requires_zero_payload() -> Result<(), Box<dyn std::error::Error>> {
        let batch = Batch {
            replies: 0,
            queued: 0,
            groups: 0,
            changes: 0,
            power: false,
            channels: &[],
        };
        let payload = [0; 16];
        for builder in [0x8000_6020, 0x8000_6060] {
            batch.notification(0, builder, &payload)?;
            for index in 0..16 {
                let mut wrong = payload;
                if let Some(byte) = wrong.get_mut(index) {
                    *byte = 1;
                }
                assert!(
                    batch.notification(0, builder, &wrong).is_err(),
                    "accepted nonzero payload byte {index} for builder {builder:#010x}"
                );
            }
        }
        for builder in [0x8000_6024, 0x8000_6064] {
            assert!(
                batch.notification(0, builder, &payload).is_err(),
                "accepted adjacent frame sync builder {builder:#010x}"
            );
        }
        Ok(())
    }

    #[test]
    fn live_channel_notifications_accept_channel_two_reset()
    -> Result<(), Box<dyn std::error::Error>> {
        let channels = [[2, 0]];
        let batch = Batch {
            replies: 0,
            queued: 0,
            groups: 0,
            changes: 0,
            power: false,
            channels: &channels,
        };
        let mut payload = [0; 16];
        payload[0] = 2;
        batch.notification(0, 0x8000_5b60, &payload)?;
        payload[1] = 1;
        assert!(
            batch.notification(0, 0x8000_5b60, &payload).is_err(),
            "accepted nonzero channel 2 reset value"
        );

        let channels = [[0, 3], [1, 0]];
        let batch = Batch {
            replies: 0,
            queued: 0,
            groups: 0,
            changes: 0,
            power: false,
            channels: &channels,
        };
        let mut payload = [0; 16];
        payload[0] = 0;
        payload[1] = 3;
        batch.notification(0, 0x8000_5b60, &payload)?;
        payload[0] = 1;
        payload[1] = 0;
        batch.notification(1, 0x8000_5b60, &payload)?;

        for (channel, value) in [(3, 0), (0, 4)] {
            let channels = [[channel, value]];
            let batch = Batch {
                replies: 0,
                queued: 0,
                groups: 0,
                changes: 0,
                power: false,
                channels: &channels,
            };
            let mut payload = [0; 16];
            payload[0] = channel;
            payload[1] = value;
            assert!(
                batch.notification(0, 0x8000_5b60, &payload).is_err(),
                "accepted channel notification {channel} {value}"
            );
        }
        Ok(())
    }

    #[test]
    fn dv_mode_two_builder_requires_one_byte_flag() -> Result<(), Box<dyn std::error::Error>> {
        let batch = Batch {
            replies: 0,
            queued: 0,
            groups: 0,
            changes: 0,
            power: false,
            channels: &[],
        };
        for builder in [0x8000_60a0, 0x8000_60e0] {
            for flag in [0, 1] {
                let mut payload = [0; 16];
                payload[0] = flag;
                batch.notification(0, builder, &payload)?;
                for (index, value) in [(0, 2), (1, 1), (15, 1)] {
                    let mut wrong = payload;
                    if let Some(byte) = wrong.get_mut(index) {
                        *byte = value;
                    }
                    assert!(
                        batch.notification(0, builder, &wrong).is_err(),
                        "accepted mode two payload {wrong:02x?} for builder {builder:#010x}"
                    );
                }
            }
        }
        for builder in [0x8000_60a4, 0x8000_60e4] {
            assert!(
                batch.notification(0, builder, &[0; 16]).is_err(),
                "accepted adjacent mode two builder {builder:#010x}"
            );
        }
        Ok(())
    }
}
