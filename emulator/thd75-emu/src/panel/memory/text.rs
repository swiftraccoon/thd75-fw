// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Event 8 covers several editors. Check the title before selecting
//! keypad cycles. Channel names use a separate list and commit sequence.

use super::{NAME_BUFFER, PanelKey, Radio};
use crate::{
    View, devices, display, input, irq,
    machine::{Cpu, num, word},
    mic,
};
use anyhow::{Context as _, Result, ensure};

pub(super) const FREE_TEXT: u64 = 0xc014_fefc;
// The guest rotates this mode byte through 2, 3, 4, 5, 1 in the
// multilingual editors. A digit 2 in mode 1 enters a one-byte 'a'.
// In English-only editors MODE inserts a space, so never tap blindly.
const KEYPAD_MODE: u64 = 0xc221_4bb4;

// V1.03 keypad table bases observed on the first digit press. The limit
// bounds the complete draft, including commas between a list of aliases.
// Firmware still validates each individual entry on confirmation.
fn field(code: &str) -> Option<(usize, u64)> {
    Some(match code {
        "201" | "903" => (16, FREE_TEXT),
        "560" => (32, FREE_TEXT),
        "564" => (50, FREE_TEXT),
        "500" | "562" | "572" => (9, 0xc015_0590),
        "583" => (39, 0xc015_09b4),
        "585" | "588" => (5, 0xc015_0a88),
        "594" => (59, 0xc015_0664),
        "595" => (35, 0xc015_0738),
        "598" => (3, 0xc015_08e0),
        _ => return None,
    })
}

// The descriptor at 0xC0192928 uses GPIO table entry 8 (GP0[7]).
// In a V1.03 text editor the falling edge followed by a sample clock
// dismisses the menu without a settings write. Keep this side input
// private to editor cancellation. Its behavior at Home is unrelated.
fn side_edge(cpu: &mut Cpu<'_>, down: bool) -> Result<()> {
    const BIT: u32 = 1 << 7;
    let pins = num(cpu, devices::GPIO_IN, 4)?;
    let armed = |cpu: &Cpu<'_>| {
        let edges = &cpu.get_data().devices.bank0;
        (if down { edges.falling } else { edges.rising }) & BIT != 0
    };
    let latch = num(cpu, input::SHARED_LATCH, 4)?;
    ensure!(
        (pins & BIT != 0) == down && armed(cpu) && latch.trailing_zeros() >= 16,
        "menu cancel edge not armed"
    );
    input::preflight_irq(cpu, input::SHARED_IRQ)?;
    word(cpu, devices::GPIO_IN, pins ^ BIT)?;
    if let Err(error) = word(cpu, input::SHARED_LATCH, latch | BIT) {
        let restored = word(cpu, devices::GPIO_IN, pins);
        return input::combine(Err(error), restored, "restore menu cancel GPIO");
    }
    let delivered = irq::deliver(cpu, input::SHARED_IRQ);
    let restore_pin = delivered.is_err() && armed(cpu);
    let pin_restored = if restore_pin {
        word(cpu, devices::GPIO_IN, pins)
    } else {
        Ok(())
    };
    let latch_restored = word(cpu, input::SHARED_LATCH, latch);
    let outcome = input::combine(delivered, pin_restored, "restore menu cancel GPIO");
    input::combine(
        outcome,
        latch_restored,
        "restore menu cancel interrupt latch",
    )?;
    mic::drain(cpu, 255)?;
    irq::deliver(cpu, 76)?;
    let edges = &cpu.get_data().devices.bank0;
    ensure!(
        (edges.rising & BIT != 0) == down && (edges.falling & BIT != 0) != down,
        "menu cancel edge not acknowledged"
    );
    Ok(())
}

impl Radio {
    pub(super) fn select_ascii(&mut self) -> Result<()> {
        let mut mode = num(&self.cpu, KEYPAD_MODE, 1)?;
        ensure!((1..=5).contains(&mode), "unknown keypad mode {mode}");
        while mode != 1 {
            self.tap(PanelKey::Mode)?;
            let next = num(&self.cpu, KEYPAD_MODE, 1)?;
            ensure!(next == mode % 5 + 1, "unexpected keypad mode transition");
            mode = next;
        }
        Ok(())
    }

    pub(crate) fn dismiss_text(&mut self, code: &str) -> Result<()> {
        self.require_shortcuts()?;
        let writes = self.cpu.get_data().nor.bus_writes;
        side_edge(&mut self.cpu, true)?;
        side_edge(&mut self.cpu, false)?;
        ensure!(
            display::navigation(&self.cpu)?.0 == View::Home
                && self.cpu.get_data().nor.bus_writes == writes,
            "guest failed to discard text"
        );
        self.select_menu(code)
    }

    fn text_field(&self) -> Result<Option<(usize, u64)>> {
        if !display::in_text_editor(&self.cpu)? {
            return Ok(None);
        }
        let (view, code, _) = display::navigation(&self.cpu)?;
        if view != View::Editor {
            return Ok(None);
        }
        Ok(code.as_deref().and_then(field))
    }

    /// Return the current keypad draft capacity in bytes or `None` if
    /// the open screen has no supported text editor. See the
    /// [draft example](Self::set_text_draft).
    ///
    /// # Errors
    ///
    /// May fail when the guest's editor state cannot be read.
    pub fn text_limit(&self) -> Result<Option<usize>> {
        Ok(self.text_field()?.map(|(limit, _)| limit))
    }

    /// Read a supported menu's open text draft. Group Name (201) and
    /// User Phrases (560) require selecting an entry in their lists first.
    /// See [`Self::set_text_draft`] to replace the draft.
    ///
    /// # Errors
    ///
    /// Returns an error for unreadable guest state or non-ASCII text.
    pub fn text_draft(&self) -> Result<Option<String>> {
        let Some(limit) = self.text_limit()? else {
            return Ok(None);
        };
        let mut text = self.cpu.mem_read_as_vec(NAME_BUFFER, limit)?;
        if let Some(end) = text.iter().position(|&c| c == 0) {
            text.truncate(end);
        }
        ensure!(text.is_ascii(), "non-ASCII text draft");
        Ok(Some(String::from_utf8(text)?))
    }

    // Read the installed 0–9 and # character cycles from V1.03. Right
    // advances between letters, including repeated uses of the same key.
    pub(super) fn text_keys(&self, name: &str, limit: usize, base: u64) -> Result<Vec<PanelKey>> {
        ensure!(
            name.len() <= limit && name.is_ascii(),
            "expected up to {limit} ASCII characters"
        );
        let mut keys = Vec::new();
        let table = self.cpu.mem_read_as_vec(base, 11 * 19)?;
        for ch in name.bytes() {
            if !keys.is_empty() {
                keys.push(PanelKey::Right);
            }
            // Reply To shares its number and # cycles with My Callsign
            // but the guest also maps the dedicated Star switch to '*'.
            // In Message Group Code the third # press supplies '*' instead.
            if ch == b'*'
                && base == 0xc015_0590
                && display::navigation(&self.cpu)?.1.as_deref() == Some("562")
            {
                keys.push(PanelKey::Star);
                continue;
            }
            ensure!(
                ch.is_ascii_graphic() || ch == b' ',
                "invalid text character"
            );
            let index = table
                .iter()
                .position(|&c| c == ch)
                .with_context(|| format!("no keypad entry for {:?}", char::from(ch)))?;
            let key = match index / 19 {
                10 => PanelKey::Hash,
                n => PanelKey::Digit(u8::try_from(n)?),
            };
            keys.extend(std::iter::repeat_n(key, index % 19 + 1));
        }
        Ok(keys)
    }

    fn draft_keys(&self, text: &str) -> Result<Vec<PanelKey>> {
        let (limit, base) = self.text_field()?.context("open a supported text editor")?;
        self.text_keys(text, limit, base)
    }

    /// Check the length and keypad alphabet for the active editor without
    /// pressing keys. The guest may still reject a value on confirmation.
    /// See the [draft example](Self::set_text_draft).
    ///
    /// # Errors
    ///
    /// Requires a supported editor, readable keypad table and valid input.
    pub fn validate_text_draft(&self, text: &str) -> Result<()> {
        self.draft_keys(text).map(drop)
    }

    /// Replace the active menu's draft through its own keypad. Confirmation
    /// and cancellation are separate. Callsigns require upper case.
    ///
    /// ```no_run
    /// # fn demo(radio: &mut thd75_emu::Radio) -> anyhow::Result<()> {
    /// radio.select_menu("564")?;
    /// radio.press(thd75_emu::Key::Enter)?;
    /// assert_eq!(radio.text_limit()?, Some(50));
    /// radio.validate_text_draft("Back in ten")?;
    /// radio.set_text_draft("Back in ten")?;
    /// assert_eq!(radio.text_draft()?.as_deref(), Some("Back in ten"));
    /// radio.cancel_edit()?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Rejects unsupported text before the first key. Interrupted guest
    /// input can leave a partial draft. Requires an unlocked keypad.
    pub fn set_text_draft(&mut self, text: &str) -> Result<()> {
        self.require_shortcuts()?;
        let old = self.text_draft()?.context("open a supported text editor")?;
        if old == text {
            return Ok(());
        }
        let keys = self.draft_keys(text)?;
        let writes = self.cpu.get_data().nor.bus_writes;
        // A/B deletes the character under the cursor, or the preceding
        // character at the end. This also clears a partially typed draft.
        for remaining in (0..old.len()).rev() {
            self.tap(PanelKey::Ab)?;
            let next = self.text_draft()?.context("guest left text editor")?;
            ensure!(next.len() == remaining, "guest did not delete a character");
        }
        if !keys.is_empty()
            && self
                .text_field()?
                .is_some_and(|(_, base)| base == FREE_TEXT)
        {
            self.select_ascii()?;
        }
        for key in keys {
            ensure!(self.text_draft()?.is_some(), "guest left text editor");
            self.tap(key)?;
        }
        ensure!(
            self.text_draft()?.as_deref() == Some(text),
            "guest text draft mismatch"
        );
        ensure!(
            self.cpu.get_data().nor.bus_writes == writes,
            "unexpected settings write in draft"
        );
        Ok(())
    }

    /// Read the open power-on message draft, or `None` outside menu
    /// 903's text editor. See [`Self::set_message_draft`] for an example.
    ///
    /// # Errors
    ///
    /// Returns an error for unreadable guest state or non-ASCII text.
    pub fn message_draft(&self) -> Result<Option<String>> {
        if display::navigation(&self.cpu)?.1.as_deref() != Some("903") {
            return Ok(None);
        }
        self.text_draft()
    }

    /// Replace the open power-on message through keypad input without
    /// confirming it. Use [`Self::save_edit`] or [`Self::cancel_edit`] to
    /// finish. An empty string clears the draft.
    ///
    /// ```no_run
    /// # fn demo(radio: &mut thd75_emu::Radio) -> anyhow::Result<()> {
    /// radio.select_menu("903")?;
    /// radio.press(thd75_emu::Key::Enter)?;
    /// radio.set_message_draft("Local")?;
    /// assert_eq!(radio.message_draft()?.as_deref(), Some("Local"));
    /// radio.cancel_edit()?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Requires the menu 903 text editor, an unlocked keypad, no active
    /// scans and up to 16 keypad characters. Invalid input is rejected
    /// before the first key. An interrupted entry may leave a partial draft.
    pub fn set_message_draft(&mut self, text: &str) -> Result<()> {
        ensure!(self.message_draft()?.is_some(), "open menu 903 for editing");
        self.set_text_draft(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DspMode, Key};
    use std::{env, path::PathBuf};

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn power_on_message_changes_only_after_explicit_save() -> Result<(), Box<dyn std::error::Error>>
    {
        let dir = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
        let mut radio = Radio::open(&dir, boot.as_deref(), None, DspMode::Reply, None)?;
        assert_eq!(radio.message_draft()?, None);
        assert!(
            radio.set_message_draft("draft").is_err(),
            "edited from Home"
        );
        radio.select_menu("903")?;
        assert!(
            radio.set_message_draft("draft").is_err(),
            "edited from menu list"
        );
        radio.press(Key::Enter)?;
        let original = radio.message_draft()?.context("no draft")?;
        let sent = radio.cpu.get_data().devices.key_irqs;
        for bad in ["hello\n", "é", "01234567890123456"] {
            assert!(radio.set_message_draft(bad).is_err(), "accepted {bad:?}");
        }
        assert_eq!(radio.cpu.get_data().devices.key_irqs, sent);
        let before = radio.cpu.get_data().nor.data.clone();
        radio.tap(PanelKey::Left)?;
        radio.set_message_draft("aabB")?;
        assert_eq!(radio.message_draft()?.as_deref(), Some("aabB"));
        radio.set_message_draft("")?;
        assert_eq!(radio.message_draft()?.as_deref(), Some(""));
        assert!(radio.cpu.get_data().nor.data == before, "draft wrote NOR");
        radio.cancel_edit()?;
        radio.press(Key::Enter)?;
        assert_eq!(radio.message_draft()?, Some(original));
        let full = "aaaaaaaaaaaaaaaa";
        radio.set_message_draft(full)?;
        assert!(radio.cpu.get_data().nor.data == before, "full draft saved");
        radio.save_edit()?;
        assert_eq!(radio.message_draft()?, None);
        radio.reload()?;
        radio.select_menu("903")?;
        radio.press(Key::Enter)?;
        assert_eq!(radio.message_draft()?.as_deref(), Some(full));
        Ok(())
    }
}
