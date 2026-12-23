//! Safe word- and byte-level reads from the OMAP-L138 EMIFA-mapped NOR
//! flash window.
//!
//! The TH-D75 service manual proves a 256-Mbit flash is connected to
//! EMIF `/CS2`; it does not disclose the exact part. OMAP-L138 maps that
//! CS2 window at [`crate::omap_l138::NOR_WINDOW_BASE`], and the stock main
//! firmware's MMU tables identity-map it for ordinary non-cacheable reads.
//! Whether an untested replacement payload inherits every required
//! initialization remains a separate runtime question.
//!
//! # Examples
//!
//! ```no_run
//! #[cfg(all(target_arch = "arm", target_os = "none"))]
//! {
//!     use dumper_omap::nor;
//!     use dumper_omap::omap_l138::NOR_WINDOW_BASE;
//!     let first_byte = nor::read_byte(NOR_WINDOW_BASE as usize);
//! }
//! ```

#![forbid(unsafe_code)]

#[cfg(any(all(target_arch = "arm", target_os = "none"), test))]
use crate::omap_l138::{NOR_WINDOW_BASE, NOR_WINDOW_LEN};
#[cfg(all(target_arch = "arm", target_os = "none"))]
use crate::registers::NorWord;

/// The protocol uses 32-bit addresses. Conversion to the pointer width
/// is lossless on ARM926 and on the 64-bit hosts used for tests.
#[cfg(any(all(target_arch = "arm", target_os = "none"), test))]
const NOR_WINDOW_BASE_USIZE: usize = NOR_WINDOW_BASE as usize;

/// Last addressable byte of the NOR window (inclusive).
#[cfg(any(all(target_arch = "arm", target_os = "none"), test))]
const NOR_WINDOW_END: usize = NOR_WINDOW_BASE_USIZE + NOR_WINDOW_LEN as usize - 1;

/// Reads a single byte from the NOR flash at the given absolute
/// address, clamping to the window if `address` is out of range.
#[cfg(all(target_arch = "arm", target_os = "none"))]
#[must_use]
pub fn read_byte(address: usize) -> u8 {
    let clamped = clamp_to_window(address);
    let byte_index = clamped & 0b11;
    let word = NorWord::new(address).read();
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
#[cfg(all(target_arch = "arm", target_os = "none"))]
#[must_use]
pub fn read_word(address: usize) -> u32 {
    NorWord::new(address).read()
}

/// Clamps an arbitrary address into the NOR window
/// `[NOR_WINDOW_BASE, NOR_WINDOW_END]`.
#[cfg(any(all(target_arch = "arm", target_os = "none"), test))]
const fn clamp_to_window(address: usize) -> usize {
    if address < NOR_WINDOW_BASE_USIZE {
        NOR_WINDOW_BASE_USIZE
    } else if address > NOR_WINDOW_END {
        NOR_WINDOW_END
    } else {
        address
    }
}

/// Clamps an arbitrary address into the NOR window and aligns it down
/// to a word boundary.
#[cfg(any(all(target_arch = "arm", target_os = "none"), test))]
pub(crate) const fn nor_word_address(address: usize) -> usize {
    clamp_to_window(address) & !0b11
}

/// Returns whether `address` lies inside the inclusive NOR window.
#[cfg(any(all(target_arch = "arm", target_os = "none"), test))]
pub(crate) const fn is_nor_address(address: usize) -> bool {
    address >= NOR_WINDOW_BASE_USIZE && address <= NOR_WINDOW_END
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::{
        NOR_WINDOW_BASE_USIZE, NOR_WINDOW_END, clamp_to_window, is_nor_address, nor_word_address,
    };
    use crate::omap_l138::{NOR_WINDOW_LEN, UART0_BASE};
    use std::boxed::Box;

    #[test]
    fn clamps_to_inclusive_byte_bounds() -> Result<(), Box<dyn std::error::Error>> {
        let window_len = usize::try_from(NOR_WINDOW_LEN)?;
        let window_end = NOR_WINDOW_BASE_USIZE
            .checked_add(window_len)
            .ok_or("NOR window end overflow")?
            .checked_sub(1)
            .ok_or("NOR window end underflow")?;
        assert_eq!(window_end, NOR_WINDOW_END);
        assert_eq!(clamp_to_window(0), NOR_WINDOW_BASE_USIZE);
        assert_eq!(
            clamp_to_window(NOR_WINDOW_BASE_USIZE),
            NOR_WINDOW_BASE_USIZE
        );
        assert_eq!(clamp_to_window(NOR_WINDOW_END - 1), NOR_WINDOW_END - 1);
        assert_eq!(clamp_to_window(NOR_WINDOW_END), NOR_WINDOW_END);
        assert_eq!(clamp_to_window(usize::MAX), NOR_WINDOW_END);
        assert_eq!(nor_word_address(0), NOR_WINDOW_BASE_USIZE);
        assert_eq!(
            nor_word_address(NOR_WINDOW_BASE_USIZE + 1),
            NOR_WINDOW_BASE_USIZE
        );
        assert_eq!(nor_word_address(NOR_WINDOW_END), NOR_WINDOW_END & !0b11);
        Ok(())
    }

    #[test]
    fn nor_guard_covers_inclusive_window() -> Result<(), Box<dyn std::error::Error>> {
        let window_len = usize::try_from(NOR_WINDOW_LEN)?;
        let window_end = NOR_WINDOW_BASE_USIZE
            .checked_add(window_len)
            .ok_or("NOR window end overflow")?
            .checked_sub(1)
            .ok_or("NOR window end underflow")?;
        assert_eq!(window_end, NOR_WINDOW_END);
        assert!(is_nor_address(NOR_WINDOW_BASE_USIZE));
        assert!(is_nor_address(NOR_WINDOW_END));
        assert!(!is_nor_address(NOR_WINDOW_BASE_USIZE - 1));
        assert!(!is_nor_address(NOR_WINDOW_END + 1));
        assert!(!is_nor_address(UART0_BASE));
        Ok(())
    }
}
