// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Follow the four audio calls before the output interleaver.

use super::{Cpu, middle::Impulse};
use anyhow::Result;

impl Cpu {
    pub(super) fn sample_calls(&mut self) -> Result<Option<Impulse>> {
        self.until(0x1181_4d10)?;
        self.first_audio()?;
        let voice = self.middle_calls()?;
        self.last_call()?;
        // The final call uses two delayed branches. A4 is the lane
        // pointer table and B4 selects the output buffer.
        self.until(0x1181_8e80)?;
        Ok(voice)
    }
}
