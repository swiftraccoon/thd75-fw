// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Channel B posts its status first, then A two frames later. Each
//! needs another audio interrupt to run the service. Without a B
//! acknowledgment from ARM task 15, A stays queued. During retuning
//! both statuses arrive together in A, B order on two occasions.

use super::{ARM_MAILBOX, Cpu, Link, Post, word};
use anyhow::{Result, ensure};

const STATUS_B: u32 = 0x0203_9280;
const STATUS_A: u32 = 0x0204_9280;
const STATES: u32 = 0x1183_4570;
const RESET_RECORD: u32 = 0x1183_456c;

impl Cpu {
    fn post_status(&mut self, post: &Post, channel: u8) -> Result<()> {
        ensure!(
            self.post_transition(post, channel)? == 3,
            "unexpected diagnostic channel transition"
        );
        Ok(())
    }

    pub(super) fn post_transition(&mut self, post: &Post, channel: u8) -> Result<u8> {
        self.until(0x1182_8720)?;
        let record = self.regs.read(true, 11)?;
        let base = match channel {
            0 | 1 => {
                let state = STATES + u32::from(channel) * 4;
                ensure!(
                    record == state,
                    "wrong DSP channel {channel} state record {record:#010x}"
                );
                state
            }
            // The reset notification record precedes the two receiver
            // channel states. Its four bytes are state, event flag,
            // countdown and channel ID.
            2 => {
                ensure!(
                    record == RESET_RECORD,
                    "wrong DSP reset state record {record:#010x}"
                );
                RESET_RECORD
            }
            _ => anyhow::bail!("invalid DSP channel {channel} transition"),
        };
        let id = self.memory.load(base + 3, 1)?;
        ensure!(
            id == u64::from(channel),
            "wrong DSP channel {channel} record ID {id}"
        );
        let status = u8::try_from(self.regs.read(true, 4)?)?;
        let caller = self.regs.read(true, 3)?;
        let prior = self.memory.load(base, 1)?;
        ensure!(
            self.regs.read(false, 4)? == u32::from(channel)
                && match channel {
                    0 | 1 => matches!(
                        (prior, status, caller),
                        (2, 3, 0x1181_5504) | (1 | 3, 0, 0x1181_54e0)
                    ),
                    2 => (prior, status, caller) == (1, 0, 0x1181_54e0),
                    _ => false,
                },
            "wrong DSP channel {channel} transition {prior} to {status} from {caller:#x}"
        );
        self.until(0x8000_5240)?;
        self.deferred_post(post, 0)?;
        Ok(status)
    }

    fn check_mailbox(&self, header: u32, payload: u64, writes: u32) -> Result<()> {
        ensure!(
            word(&self.memory, ARM_MAILBOX)? == header
                && self.memory.load(ARM_MAILBOX + 4, 8)? == payload
                && self.memory.load(ARM_MAILBOX + 12, 8)? == 0
                && self.writebacks == writes
                && self.signals == Some(2),
            "wrong DSP status mailbox, expected {header:#010x}"
        );
        Ok(())
    }
}

impl Link {
    // Channel A must stay queued until the ARM has read channel B.
    // Check the complete row, including the zero padding.
    pub(super) fn pending_status(&self) -> Result<()> {
        self.cpu.check_mailbox(STATUS_B, 0x0301, 5)?;
        self.queued_a()
    }

    fn queued_a(&self) -> Result<()> {
        ensure!(
            self.cpu.bank::<4>(0x1183_eb64)? == [5, 4, 1, 0]
                && self.cpu.bank::<5>(self.post.ring + 80)? == [0x8000_5b60, 0x0300, 0, 0, 0]
                && self.cpu.memory.load(STATES, 1)? == 3
                && self.cpu.memory.load(STATES + 4, 1)? == 3,
            "missing queued DSP channel A status"
        );
        Ok(())
    }

    // The paused control and paired continuation differ in both
    // the last mailbox word and the progress of the service ring.
    pub(super) fn check_status(&self, paired: bool) -> Result<()> {
        if !paired {
            return self.pending_status();
        }
        self.cpu.check_mailbox(STATUS_A & !0x80, 0x0300, 6)?;
        ensure!(
            self.cpu.bank::<4>(0x1183_eb64)? == [5, 5, 0, 0]
                && self.cpu.memory.load(STATES, 1)? == 3
                && self.cpu.memory.load(STATES + 4, 1)? == 3,
            "DSP service ring did not drain"
        );
        Ok(())
    }

    // The service counter includes fifteen blocks through Home. The
    // Monitor command, when present, runs in the first following block.
    // The frame numbers select which guest task switch to verify.
    pub(super) fn receive_frame(&mut self, rx_link: u16, drained: u32) -> Result<u32> {
        self.status_frame(rx_link, drained, false)
    }

    pub(super) fn status_frame(&mut self, rx_link: u16, drained: u32, paired: bool) -> Result<u32> {
        let cpu = &mut self.cpu;
        let prior = cpu.regs;
        let groups = cpu.progress.packets;
        let changes = cpu.memory.changes.len();
        let previous = word(&cpu.memory, 0x1182_9d28)?;
        ensure!(
            (15..47).contains(&previous) || (paired && (64..105).contains(&previous)),
            "unexpected DSP receive frame"
        );
        let frame = previous + 1 - 15;
        let rx = cpu.begin_frame(&self.startup, rx_link)?;
        // Sequence, band and number of rows left after the publication.
        let publish = match frame {
            21 => Some((3, 1, 0)),
            23 if paired => Some((4, 0, 0)),
            64 => Some((5, 0, 1)),
            65 => Some((6, 1, 0)),
            89 => Some((7, 0, 1)),
            90 => Some((8, 1, 0)),
            _ => None,
        };
        if publish.is_some() {
            cpu.until(0x8000_4640)?;
            cpu.deferred_post(&self.post, 1)?;
        }
        cpu.until(0x1181_4c1c)?;
        match frame {
            20 => cpu.post_status(&self.post, 1)?,
            22 => {
                cpu.receive_serial()?;
                cpu.post_status(&self.post, 0)?;
            }
            63 | 88 => {
                cpu.post_status(&self.post, 0)?;
                cpu.post_status(&self.post, 1)?;
            }
            _ => {}
        }
        cpu.refill(drained)?;
        match frame {
            20 => cpu.resume_status(&self.post, &prior, 1)?,
            63 | 88 => {
                cpu.resume_both_statuses(&self.post, &prior, if frame == 63 { 5 } else { 7 })?;
            }
            _ if let Some((sequence, channel, queued)) = publish => {
                cpu.resume_service(&self.post, &prior)?;
                let publication = cpu.publish_row(&self.post, groups, changes, sequence, queued)?;
                ensure!(
                    publication.packet[..6] == [0x80, 0x92, u8::try_from(sequence)?, 2, channel, 3],
                    "wrong DSP channel {channel} status packet"
                );
                cpu.block_receiver(&self.post, &prior)?;
            }
            22 => cpu.resume_status(&self.post, &prior, 0)?,
            _ => cpu.finish_interrupt(&prior)?,
        }
        cpu.resume_idle()?;
        ensure!(
            word(&cpu.memory, 0x1182_9d28)? == previous + 1
                && word(&cpu.memory, 0x8000_0148)? == previous + 1,
            "DSP receive service counters diverged"
        );

        match frame {
            21 => cpu.check_mailbox(STATUS_B, 0x0301, 5)?,
            22 if paired => {
                cpu.check_mailbox(STATUS_B & !0x80, 0x0301, 5)?;
                self.queued_a()?;
            }
            23 if paired => cpu.check_mailbox(STATUS_A, 0x0300, 6)?,
            22..=32 => self.check_status(paired)?,
            _ => {}
        }
        Ok(rx)
    }

    pub(super) fn check_retuned(&self) -> Result<()> {
        self.cpu.check_mailbox(0x0208_9200, 0x0301, 10)?;
        ensure!(
            self.cpu.bank::<4>(0x1183_eb64)? == [1, 1, 0, 0]
                && self.cpu.bank::<2>(STATES)? == [3, 0x0100_0003],
            "DSP channel statuses did not finish after retune"
        );
        Ok(())
    }
}
