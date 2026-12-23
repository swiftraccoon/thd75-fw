// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! ARM-to-DSP direction. The command interrupt queues a type 2 request.
//! The DSP acknowledges it only in the following audio interrupt.

use super::{ARM_MAILBOX, Cpu, Link, Post, word};
use anyhow::{Context as _, Result, ensure};

const TX: u32 = 0x8000_0000;
const COPY: u32 = 0x1182_9c60;
const HANDLER: u32 = 0x8000_98a4;
const RECEIVED: u32 = 0x8000_97e0;
const LOG: u32 = 0x8000_a000;
const LOG_BYTES: u32 = 2000;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::dsp::reset::engine) enum Signal {
    Waiting,
    Set,
    Cleared,
}

// Restrict both indirect calls to the observed command paths. The first
// is selected by task 2. Its callback is invoked later by the audio SWI.
pub(super) fn targets(header: u32) -> Result<(u32, u32)> {
    match header & !0x00ff_0000 {
        0x0681 => Ok((0x8000_3740, 0x8000_64a0)),
        0x0781 => Ok((0x8000_2660, 0x8000_4a40)),
        0x0082 => Ok((0x8000_4e20, 0x8000_6e20)),
        0x1681 => Ok((0x8000_3ac0, 0x8000_68a0)),
        0x0981 => Ok((0x8000_36c0, 0x8000_62a0)),
        0x2083 => Ok((0x8000_58e0, 0x8000_6460)),
        0x1180 => Ok((0x8000_2cc0, 0x8000_3220)),
        0x0481 => Ok((0x8000_3180, 0x8000_5420)),
        0x1083 => Ok((0x8000_39c0, 0x8000_67a0)),
        0x1082 => Ok((0x8000_5aa0, 0x8000_6da0)),
        0x0100_1081 => Ok((0x8000_4b20, 0x8000_6900)),
        0x0100_1281 => Ok((0x8000_3a40, 0x8000_6e80)),
        0x0881 => Ok((0x8000_4ac0, 0x8000_5520)),
        0x0083 => Ok((0x8000_2da0, 0x8000_3400)),
        0x0085 => Ok((0x8000_59a0, 0x8000_6d20)),
        0x1085 => Ok((0x8000_3940, 0x8000_66e0)),
        0x1185 => Ok((0x8000_38c0, 0x8000_6660)),
        0x0100_1280 => Ok((0x8000_2f40, 0x8000_6e40)),
        0x0084 => Ok((0x8000_5920, 0x8000_6ca0)),
        0x1084 => Ok((0x8000_3840, 0x8000_65a0)),
        0x1184 => Ok((0x8000_37c0, 0x8000_6520)),
        0x0185 => Ok((0x8000_59e0, 0x8000_6d40)),
        0x0184 => Ok((0x8000_5960, 0x8000_6cc0)),
        0x1080 => Ok((0x8000_5a20, 0x8000_6d60)),
        0x0100_0182 => Ok((0x8000_57e0, 0x8000_6bc0)),
        0x0100_0482 => Ok((0x8000_5820, 0x8000_6be0)),
        // Menu 301 recording and menu 300 playback.
        0x0581 => Ok((0x8000_4be0, 0x8000_63a0)),
        0x0100_1481 => Ok((0x8000_58a0, 0x8000_6c20)),
        0x0100_1581 => Ok((0x8000_5860, 0x8000_6c00)),
        _ => anyhow::bail!("unsupported ARM command {header:#010x}"),
    }
}

// Validate the fixed diagnostic startup sequence independently of the
// guest's wrapping wire byte. Command 19 carries one zero byte.
fn handlers(header: u32, sequence: u32) -> Result<(u32, u32)> {
    const STARTUP: [u16; 30] = [
        0x0781, 0x0082, 0x0781, 0x1681, 0x0981, 0x0981, 0x2083, 0x1180, 0x0481, 0x1180, 0x1083,
        0x1082, 0x0881, 0x0881, 0x0083, 0x0085, 0x1085, 0x1185, 0x0083, 0x1280, 0x0083, 0x0084,
        0x1084, 0x1184, 0x0185, 0x0184, 0x0083, 0x0085, 0x0083, 0x0185,
    ];
    let command = STARTUP
        .get(usize::try_from(sequence)?)
        .copied()
        .unwrap_or(0x0881);
    ensure!(
        header
            == u32::from(command) | ((sequence & 0xff) << 16) | (u32::from(sequence == 19) << 24),
        "unexpected ARM command {header:#010x} at sequence {sequence}"
    );
    targets(header)
}

// The receive counter, configuration outputs and message log are shared
// with the ARM. The three startup notifications already occupy 0x28 log
// bytes. A command adds twelve bytes plus its payload, then EE EE.
pub(super) const fn audio_output(address: u32) -> bool {
    matches!(address, 0x8000_0130..=0x8000_0133 | 0x8000_013c..=0x8000_0143
        | 0x8000_0148..=0x8000_014b | 0x8000_054c | 0x8000_0754..=0x8000_0755
        | 0x8000_0a38..=0x8000_0a3b | 0x8000_0d2c..=0x8000_0d2f | 0x8000_112c..=0x8000_112f
        | 0x8000_97d2..=0x8000_97d3)
}

const fn dsp_output(address: u32, begin: u32, end: u32) -> bool {
    let offset = address.wrapping_sub(LOG);
    audio_output(address)
        || matches!(address, TX
        | 0x8000_97d0..=0x8000_97d7 | 0x8000_97dc..=0x8000_97e3
        | HANDLER..=0x8000_98a7)
        || (offset < LOG_BYTES
            && (offset + LOG_BYTES - begin) % LOG_BYTES
                <= (end + LOG_BYTES - begin) % LOG_BYTES + 1)
}

// The receiver timers and ADC finish while sequence 13 is pending.
// These are the only changed words outside TX at the end of sampling.
const RECEIVER_WORDS: [(usize, u32); 7] = [
    (0xc00, 0x100),
    (0xc08, 0xc200_6f00),
    (0xd30, 0x0001_8000),
    (0xd34, 0xc23e_5050),
    (0x1008, 0xc200_6f00),
    (0x1130, 0x7f),
    (0x1134, 0x4a),
];

// Each batch can change different ARM settings before handoff.
const fn arm_input(sequence: u32, offset: usize) -> bool {
    match sequence {
        0 => matches!(offset, 0x468..=0x477 | 0x47c..=0x47f | 0x52c..=0x52f
            | 0x548..=0x54b | 0xd30..=0xd33 | 0x1130..=0x1133),
        6 => matches!(offset, 0x136 | 0xa30..=0xa37),
        8 => matches!(offset, 0x135 | 0x420..=0x427 | 0x631..=0x637 | 0xa28..=0xa2f),
        12 => offset == 0x479,
        13 => matches!(offset, 0xc01 | 0xc09 | 0xc0b | 0xd30..=0xd32 | 0xd34..=0xd37
            | 0x1009 | 0x100b | 0x1130 | 0x1134..=0x1135),
        30.. => matches!(offset, 0x479 | 0xd30..=0xd32),
        _ => false,
    }
}

impl Link {
    fn import_command(&mut self, shared: &[u8], immediate: bool) -> Result<(u32, u32, u32)> {
        let bank = self.shared()?;
        ensure!(shared.len() == bank.len(), "short ARM shared bank");
        let header = u32::from_le_bytes(*shared.first_chunk().context("missing ARM command")?);
        let sequence = word(&self.cpu.memory, RECEIVED)?;
        if sequence >= 30 {
            self.check_retuned()?;
            ensure!(
                immediate || sequence <= 31,
                "unexpected delayed carrier command"
            );
            let open = !sequence.is_multiple_of(2);
            let level = if open { 0x0001_8000_u32 } else { 0x7f };
            // Once the processors run together, the command executes
            // before the next ADC publishes the new squelch bit.
            let level = if immediate { level ^ 0x1_0000 } else { level };
            ensure!(
                bank.get(0x479) == Some(&u8::from(!open))
                    && shared.get(0x479) == Some(&u8::from(open))
                    && shared.get(0xd30..0xd34) == Some(level.to_le_bytes().as_slice()),
                "unexpected ARM carrier transition"
            );
        }
        if sequence == 12 {
            ensure!(
                header == 0x000c_0881
                    && bank.get(0x479) == Some(&0)
                    && shared.get(0x479) == Some(&1),
                "expected Monitor to open band A"
            );
        }
        if sequence == 13 {
            self.check_status(true)?;
            for (offset, value) in RECEIVER_WORDS {
                ensure!(
                    shared.get(offset..offset + 4) == Some(value.to_le_bytes().as_slice()),
                    "unexpected receiver setting at +{offset:#x}"
                );
            }
        }
        ensure!(
            header >> 16 & 0xff == sequence & 0xff
                && shared.get(4..20).is_some_and(|data| data == [0; 16])
                && word(&self.cpu.memory, TX)? & 0x80 == 0
                && word(&self.cpu.memory, COPY)? & 0x80 == 0
                && word(&self.cpu.memory, ARM_MAILBOX)? & 0x80 == 0
                && word(&self.cpu.memory, 0x1183_eb6c)? == 0,
            "DSP busy or ARM command out of sequence"
        );
        // The whole ARM bank is available, but only its command and
        // observed settings may differ. Never import code from this view.
        for (offset, (a, b)) in bank.iter().zip(shared).enumerate() {
            ensure!(
                a == b || offset < 4 || arm_input(sequence, offset),
                "unexpected ARM shared update at +{offset:#x}"
            );
        }
        let (handler, callback) = handlers(header, sequence)?;
        self.cpu
            .memory
            .bytes
            .get_mut(0x4_0000..0x6_0000)
            .context("missing DSP shared bank")?
            .copy_from_slice(shared);
        Ok((header, handler, callback))
    }

    pub(crate) fn command(&mut self, shared: &mut [u8]) -> Result<()> {
        let _output = self.command_frame(shared)?;
        Ok(())
    }

    pub(crate) fn command_frame(&mut self, shared: &mut [u8]) -> Result<[u32; 96]> {
        Ok(self.service_command(shared, None, &[0; 144])?.1)
    }

    pub(super) fn service_command(
        &mut self,
        shared: &mut [u8],
        current: Option<u32>,
        input: &[u32; 144],
    ) -> Result<(u32, [u32; 96])> {
        let (header, handler, callback) = self.import_command(shared, current.is_some())?;
        // Only the low byte travels on the wire. Preserve the full guest
        // count for startup checks and for the independently wrapping log.
        let sequence = word(&self.cpu.memory, RECEIVED)?;
        // The paired receive run inserts 31 audio services after Monitor.
        // Its two channel statuses add 14 bytes each to the log. Sequence
        // 19 is the only command carrying a payload (one zero byte).
        let (services, begin) = if sequence >= 30 {
            // Both probes start at service 105 with the same log cursor.
            // The continuous receiver also processes intervening audio.
            (
                current.unwrap_or(75 + sequence),
                (0x1e5 + 12 * ((sequence - 30) % LOG_BYTES)) % LOG_BYTES,
            )
        } else if sequence >= 13 {
            (
                47 + (sequence - 13),
                0xe0 + 12 * (sequence - 13) + u32::from(sequence > 19),
            )
        } else {
            (3 + sequence, 0x28 + 12 * sequence)
        };
        let end = (begin + 12 + (header >> 24)) % LOG_BYTES;
        let cpu = &mut self.cpu;
        ensure!(
            word(&cpu.memory, 0x1182_9d28)? == services
                && word(&cpu.memory, 0x8000_0148)? == services
                && cpu.memory.load(0x8000_97d0, 2)? == u64::from(begin),
            "unexpected DSP service or log cursor before command {sequence}"
        );
        let start = cpu.memory.changes.len();
        cpu.receive_command(&self.post, header, handler, callback)?;

        // A completed INT9 has only copied the command. Both busy bits
        // must stay set until 0x80003000 processes the selected callback.
        let prior = cpu.regs;
        let frame = cpu.transfer_frame(input)?;
        cpu.command_signal = Some(Signal::Waiting);
        let rx = cpu.begin_frame(&self.startup, frame.rx_link)?;
        ensure!(
            cpu.bank(rx)? == *input
                && cpu.command_signal == Some(Signal::Cleared)
                && word(&cpu.memory, COPY)? == header & !0x80
                && word(&cpu.memory, TX)? == header & !0x80,
            "missing DSP command acknowledgment"
        );
        cpu.until(0x1181_4c1c)?;
        cpu.refill(frame.source)?;
        cpu.command_signal = None;
        cpu.finish_interrupt(&prior)?;
        cpu.resume_idle()?;
        if matches!(sequence, 12 | 13 | 30..) {
            ensure!(
                word(&cpu.memory, 0x1182_9da4)? == word(&cpu.memory, 0x8000_0478)?,
                "DSP did not import the Monitor settings"
            );
        }
        if (13..=29).contains(&sequence) {
            ensure!(
                cpu.memory.load(0x1182_9da5, 2)? == 1
                    && cpu.memory.load(0x1182_a22a, 1)? == 1
                    && cpu.memory.load(0x1182_a3a2, 1)? == 0
                    && cpu.bank::<4>(0x1183_eb64)? == [5, 5, 0, 0],
                "receiver command changed Monitor, squelch or the DSP service ring"
            );
        }
        if sequence >= 30 {
            ensure!(
                word(&cpu.memory, 0x1182_a228)? == word(&cpu.memory, 0x8000_0d30)?
                    && word(&cpu.memory, 0x1182_a3a0)? == 0x7f
                    && cpu.memory.load(0x1182_d5e5, 1)? == cpu.memory.load(0x8000_0d32, 1)?,
                "DSP did not follow the ARM carrier transition"
            );
        }
        // Monitor keeps A's gate open while both receivers retune.
        // At +49 the two state bytes are 1 and both countdowns are 10.
        if sequence == 29 {
            ensure!(
                cpu.bank::<2>(0x1183_4570)? == [0x000a_0401, 0x010a_0401],
                "unexpected receiver state after tuning commands"
            );
        }
        ensure!(
            word(&cpu.memory, 0x1182_9d28)? == services + 1
                && word(&cpu.memory, 0x8000_0148)? == services + 1
                && cpu.memory.load(0x8000_97d0, 2)? == u64::from(end)
                && cpu.memory.load(LOG + end, 1)? == 0xee
                && cpu.memory.load(LOG + (end + 1) % LOG_BYTES, 1)? == 0xee,
            "DSP command service or message log incomplete"
        );
        for &(addr, _) in cpu.memory.changes.iter().skip(start) {
            ensure!(
                addr < TX || dsp_output(addr, begin, end),
                "unexpected DSP command write at {addr:#010x}"
            );
        }
        shared.copy_from_slice(self.shared()?);
        Ok((frame.source, frame.output))
    }
}

impl Cpu {
    pub(in crate::dsp::reset::engine) fn command_signal(
        &mut self,
        address: u32,
        width: usize,
    ) -> Result<()> {
        // write_data sees the PC just after the STW being issued.
        ensure!(
            (word(&self.memory, COPY)? | word(&self.memory, TX)?) & 0x80 == 0,
            "DSP signaled before clearing both command flags"
        );
        self.command_signal = Some(match (self.command_signal, self.pc, address, width) {
            (Some(Signal::Waiting), 0x8000_3094, 0x01c1_4174, 4) => Signal::Set,
            (Some(Signal::Set), 0x8000_3098, 0x01c1_4178, 4) => Signal::Cleared,
            _ => anyhow::bail!("unexpected DSP command signal"),
        });
        Ok(())
    }

    // Both indirect calls use B followed by ADDKPC with four delay
    // slots. Check where execution lands before issuing any callee code.
    fn check_call(&mut self, branch: u32, target: u32) -> Result<()> {
        self.until(branch)?;
        self.issue()?;
        self.issue()?;
        self.retire()?;
        ensure!(
            self.pc == target && self.regs.read(true, 3)? == branch + 8,
            "unexpected DSP command target at {branch:#010x}"
        );
        Ok(())
    }

    pub(in crate::dsp::reset::engine::interrupt) fn audio_command(&mut self) -> Result<()> {
        self.until(0x8000_3000)?;
        let callback = word(&self.memory, HANDLER)?;
        self.check_call(0x8000_3064, callback)?;
        self.until(0x8000_306c)
    }

    // Broadcast FM command 0x10 copies 132 configuration bytes.
    // The prologue divides A6 by four and subtracts the four overlapped
    // SPLOOPD iterations. Check each little-endian store in order.
    fn fm_copy(&mut self) -> Result<()> {
        const SRC: u32 = 0x8000_0480;
        const DST: u32 = 0x1182_9dac;
        self.until(0x1182_7be0)?;
        ensure!(
            self.regs.read(true, 3)? == 0x8000_4b40
                && self.regs.read(false, 4)? == DST
                && self.regs.read(true, 4)? == SRC
                && self.regs.read(false, 6)? == 132,
            "invalid DSP broadcast settings copy"
        );
        self.until(0x1182_7bf0)?;
        ensure!(
            self.regs.read(true, 31)? == 29,
            "wrong broadcast settings loop count"
        );
        let start = self.memory.changes.len();
        self.pipeline(0x1182_7c0c, 1, 33, &[])?;
        let stores = self
            .memory
            .changes
            .get(start..)
            .context("missing FM settings writes")?;
        ensure!(
            stores.len() == 132,
            "wrong broadcast settings size {}",
            stores.len()
        );
        for ((dst, src), &(addr, value)) in (DST..).zip(SRC..).zip(stores) {
            ensure!(
                addr == dst && u64::from(value) == self.memory.load(src, 1)?,
                "incorrect DSP broadcast settings byte at {addr:#x}"
            );
        }
        self.until(0x8000_4b40)
    }

    fn dispatch_command(&mut self, header: u32, handler: u32) -> Result<()> {
        let group = header & 15;
        let (entry, branch) = match group {
            0 => (0x1180_f6c4, 0x1180_f6dc),
            1 => (0x1180_f68c, 0x1180_f6a4),
            2 => (0x1180_f658, 0x1180_f668),
            3 => (0x1180_f618, 0x1180_f638),
            4 => (0x1180_f5d8, 0x1180_f5f8),
            5 => (0x1180_f598, 0x1180_f5b8),
            _ => anyhow::bail!("unsupported DSP command group"),
        };
        self.until(0x1180_f558)?;
        self.issue()?; // BNOP through the group table
        ensure!(
            self.pc == entry && word(&self.memory, 0x1183_e6f0 + 4 * group)? == entry,
            "incorrect DSP command group dispatch"
        );
        self.check_call(branch, handler)?;
        if handler == 0x8000_3740 {
            self.compare_rx_levels()?;
        }
        if handler == 0x8000_4b20 {
            self.fm_copy()?;
        }
        self.until(branch + 8)
    }

    // Menu 911 and RX EQ level edits (913) send the same command.
    // SPLOOPD compares five level bytes. A difference in any pair
    // persists in B5 even when the last comparison sets A0 to one.
    fn compare_rx_levels(&mut self) -> Result<()> {
        const SRC: u32 = 0x8000_045c;
        const DST: u32 = 0x1182_9d88;
        self.until(0x8000_3752)?;
        ensure!(
            self.regs.read(false, 5)? == SRC && self.regs.read(false, 6)? == DST,
            "wrong DSP RX equalizer level buffers"
        );
        let changed = self.memory.load(SRC, 5)? != self.memory.load(DST, 5)?;
        self.pipeline(
            0x8000_3778,
            1,
            5,
            &[
                (0x8000_3764, 0x2c67),
                (0x8000_3766, 0x31c6),
                (0x8000_3768, 0x2ee6),
                (0x8000_376a, 0x06a7),
                (0x8000_376c, 0x07bf_01a2),
            ],
        )?;
        ensure!(
            self.regs.read(false, 4)? == SRC + 5
                && self.regs.read(true, 4)? == DST + 5
                && self.regs.read(true, 5)? == u32::from(changed),
            "incorrect DSP RX equalizer comparison"
        );
        // DSZ 6 pairs a nonaligned word at offset 8 with a nonaligned
        // doubleword at offset 0 (SPRUFE8B Table 3-15, Figures C-8/C-9).
        let start = self.memory.changes.len();
        self.until(0x8000_3792)?;
        let stores = self.memory.changes.iter().skip(start).copied();
        let flag = (0x1183_eb56..).zip(u16::from(changed).to_le_bytes());
        let tail = (DST + 8..).zip(word(&self.memory, SRC + 8)?.to_le_bytes());
        let head = (DST..).zip(self.memory.load(SRC, 8)?.to_le_bytes());
        ensure!(
            stores.eq(flag.chain(tail).chain(head)),
            "incorrect DSP RX equalizer copy"
        );
        Ok(())
    }

    pub(super) fn receive_command(
        &mut self,
        post: &Post,
        header: u32,
        handler: u32,
        callback: u32,
    ) -> Result<()> {
        let count = word(&self.memory, RECEIVED)?;
        ensure!(
            (header >> 16) & 0xff == count & 0xff,
            "ARM command sequence differs from DSP counter"
        );
        let prior = self.regs;
        self.enter_command()?;
        self.deferred_post(post, 2)?;
        self.until(0x1182_39c8)?;
        self.resume_single(post, &prior, 2)?;
        self.until(0x1182_99e0)?;
        self.dispatch_command(header, handler)?;
        self.until(0x1180_f73c)?;
        ensure!(
            self.regs.read(true, 4)? == COPY && self.regs.read(false, 3)? == header,
            "DSP command shadow store mismatch"
        );
        self.until(0x1180_f46c)?;
        self.block_receiver(post, &prior)?;
        self.resume_idle()?;
        ensure!(
            word(&self.memory, TX)? == header
                && word(&self.memory, COPY)? == header
                && word(&self.memory, HANDLER)? == callback
                && word(&self.memory, RECEIVED)? == count.wrapping_add(1),
            "incorrect DSP command copy or callback {:#x}",
            word(&self.memory, HANDLER)?
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(condition: bool, message: &str) -> Result<(), Box<dyn std::error::Error>> {
        if condition {
            Ok(())
        } else {
            Err(message.into())
        }
    }

    #[test]
    fn wrapped_sequence_does_not_repeat_startup() -> Result<(), Box<dyn std::error::Error>> {
        assert!(handlers(0x0781, 0).is_ok());
        assert!(handlers(0x0781, 256).is_err());
        assert!(handlers(0x0881, 0).is_err());
        assert_eq!(handlers(0x0881, 256)?, targets(0x0881)?);
        assert!(handlers(0x0001_0881, 256).is_err());
        assert!(handlers(0x0113_1280, 19).is_ok());
        assert!(handlers(0x0013_1280, 19).is_err());
        assert!(handlers(0x0113_1280, 275).is_err());
        assert_eq!(targets(0x001f_1080)?, (0x8000_5a20, 0x8000_6d60));
        assert!(targets(0x011f_1080).is_err());
        assert_eq!(targets(0x0100_0182)?, (0x8000_57e0, 0x8000_6bc0));
        Ok(())
    }

    #[test]
    fn wrapped_log_writes_stop_after_two_markers() -> Result<(), Box<dyn std::error::Error>> {
        for start in [0, 0x7c3, 0x7cd] {
            let end = (start + 12) % LOG_BYTES;
            for offset in 0..LOG_BYTES {
                let valid = (0..14).any(|n| (start + n) % LOG_BYTES == offset);
                assert_eq!(dsp_output(LOG + offset, start, end), valid);
            }
            check(
                !dsp_output(LOG - 1, start, end),
                "accepted write before the log",
            )?;
            check(
                !dsp_output(LOG + LOG_BYTES, start, end),
                "accepted write after the log",
            )?;
        }
        Ok(())
    }
}
