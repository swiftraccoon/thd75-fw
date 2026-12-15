//! Safe word- and byte-level reads from the OMAP-L138 EMIFA-mapped NOR
//! flash window.
//!
//! The TH-D75 service manual proves a 256-Mbit flash is connected to
//! EMIF `/CS2`; it does not disclose the exact part. OMAP-L138 maps that
//! CS2 window at [`NOR_WINDOW_BASE`], and the stock main firmware's MMU
//! tables identity-map it for ordinary non-cacheable reads. Whether an
//! untested replacement payload inherits every required initialization
//! remains a separate runtime question.

#![forbid(unsafe_code)]

use crate::omap_l138::{NOR_WINDOW_BASE, NOR_WINDOW_LEN};
use crate::registers::Reg32;

/// The protocol uses 32-bit addresses. Conversion to the pointer width
/// is lossless on ARM926 and on the 64-bit hosts used for tests.
const NOR_WINDOW_BASE_USIZE: usize = NOR_WINDOW_BASE as usize;

/// Last addressable byte of the NOR window (inclusive).
const NOR_WINDOW_END: usize = NOR_WINDOW_BASE_USIZE + NOR_WINDOW_LEN as usize - 1;

/// Last addressable word in the NOR window (inclusive).
const NOR_WINDOW_LAST_WORD: usize = NOR_WINDOW_END & !0b11;

/// Reads a single byte from the NOR flash at the given absolute
/// address, clamping to the window if `address` is out of range.
///
/// # Examples
///
/// ```no_run
/// use dumper_omap::nor;
/// use dumper_omap::omap_l138::NOR_WINDOW_BASE;
/// let first_byte = nor::read_byte(NOR_WINDOW_BASE as usize);
/// ```
#[must_use]
pub fn read_byte(address: usize) -> u8 {
    let clamped = clamp_to_window(address);
    let word_addr = clamped & !0b11;
    let byte_index = clamped & 0b11;
    let word = Reg32::new(word_addr).read();
    let [a, b, c, d] = word.to_le_bytes();
    match byte_index {
        0 => a,
        1 => b,
        2 => c,
        _ => d,
    }
}

/// Reads a 32-bit aligned word from the NOR flash at the given
/// absolute address. The address is clamped to the window and aligned
/// down to the nearest word boundary before the read.
///
/// One volatile load supplies all four bytes. Use [`read_byte`] for an
/// unaligned prefix or a short final chunk.
#[must_use]
pub fn read_word(address: usize) -> u32 {
    let clamped = clamp_to_window(address).min(NOR_WINDOW_LAST_WORD);
    let word_addr = clamped & !0b11;
    Reg32::new(word_addr).read()
}

/// Clamps an arbitrary address into the NOR window
/// `[NOR_WINDOW_BASE, NOR_WINDOW_END]`.
const fn clamp_to_window(address: usize) -> usize {
    if address < NOR_WINDOW_BASE_USIZE {
        NOR_WINDOW_BASE_USIZE
    } else if address > NOR_WINDOW_END {
        NOR_WINDOW_END
    } else {
        address
    }
}

#[cfg(test)]
mod tests {
    use super::{NOR_WINDOW_BASE_USIZE, NOR_WINDOW_END, clamp_to_window};

    #[test]
    fn clamps_to_inclusive_byte_bounds() {
        assert_eq!(clamp_to_window(0), NOR_WINDOW_BASE_USIZE);
        assert_eq!(
            clamp_to_window(NOR_WINDOW_BASE_USIZE),
            NOR_WINDOW_BASE_USIZE
        );
        assert_eq!(clamp_to_window(NOR_WINDOW_END - 1), NOR_WINDOW_END - 1);
        assert_eq!(clamp_to_window(NOR_WINDOW_END), NOR_WINDOW_END);
        assert_eq!(clamp_to_window(usize::MAX), NOR_WINDOW_END);
    }
}
