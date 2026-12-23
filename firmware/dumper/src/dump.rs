//! Resolve a NOR range and stream its header and exact byte interval.

#![forbid(unsafe_code)]

use dumper_omap::omap_l138::{NOR_WINDOW_BASE, NOR_WINDOW_LEN};
#[cfg(all(target_arch = "arm", target_os = "none"))]
use dumper_omap::{nor, uart::Uart};

use crate::framing;

/// Which slice of the NOR flash to stream.
///
/// The dumper's [`crate::REGION`] picks one variant at compile time;
/// the others remain part of the type so a one-line edit + rebuild
/// switches between regions without touching the streaming loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "Each payload build selects exactly one region through crate::REGION."
    )
)]
pub(crate) enum DumpRegion {
    /// Stream the entire 32 MiB NOR window (`0x6000_0000..0x6200_0000`).
    FullNor,
    /// Stream just the first 2 MiB (`0x6000_0000..0x6020_0000`).
    /// Stock updater images begin at `0x6020_0000`, so this low-NOR area is
    /// omitted from them. Captured D75 evidence establishes the Boot Program
    /// slot at NOR offsets `0x000000..0x020000` and the FLDM loader slot
    /// at `0x020000..0x060000`. Both ranges exclude their upper bound.
    LowNorCandidate,
    /// Operator-supplied window. `start` is an absolute CPU address;
    /// `len` is in bytes. Clamped at runtime to the NOR window.
    ///
    /// An unaligned start consumes the remaining bytes of its first word.
    Custom {
        /// Absolute CPU address of the first byte.
        start: u32,
        /// Number of bytes to stream.
        len: u32,
    },
}

impl DumpRegion {
    /// The clamped `(start, length)` this region resolves to.
    #[must_use]
    pub(crate) const fn resolve(self) -> (u32, u32) {
        match self {
            Self::FullNor => (NOR_WINDOW_BASE, NOR_WINDOW_LEN),
            Self::LowNorCandidate => (NOR_WINDOW_BASE, 0x0020_0000),
            Self::Custom { start, len } => {
                // At or past the end, return an empty range. Clamp before
                // subtraction to keep the remaining length representable.
                let window_end = NOR_WINDOW_BASE + NOR_WINDOW_LEN;
                let start = if start < NOR_WINDOW_BASE {
                    NOR_WINDOW_BASE
                } else if start > window_end {
                    window_end
                } else {
                    start
                };
                let max_len = window_end - start;
                let len = if len > max_len { max_len } else { len };
                (start, len)
            }
        }
    }
}

/// Read each aligned word once, even for an unaligned first or last byte.
fn stream(region: DumpRegion, mut read: impl FnMut(usize) -> u32, mut emit: impl FnMut(u8)) {
    let (start, length) = region.resolve();
    for byte in framing::build_header(start, length) {
        emit(byte);
    }
    // resolve() bounds the sum by the end of NOR. The outer loop always
    // advances one word, even if the first word contributes only one byte.
    let end = start + length;
    let mut addr = start & !3;
    if length == 0 {
        return;
    }
    while addr < end {
        let bytes = read(addr as usize).to_le_bytes();
        let skip = start.saturating_sub(addr) as usize;
        for byte in bytes.into_iter().take((end - addr) as usize).skip(skip) {
            emit(byte);
        }
        addr += 4;
    }
}

/// Write a 12-byte header followed by raw bytes. Wait for UART drain
/// without a timeout, then spin until reset.
#[cfg(all(target_arch = "arm", target_os = "none"))]
pub(crate) fn drive(uart: Uart, region: DumpRegion) -> ! {
    stream(region, nor::read_word, |byte| uart.write_byte(byte));
    uart.flush();
    loop {
        core::hint::spin_loop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configured_bounds_and_empty_regions() -> Result<(), Box<dyn std::error::Error>> {
        let end = NOR_WINDOW_BASE
            .checked_add(NOR_WINDOW_LEN)
            .ok_or("NOR window end overflow")?;
        let (start, len) = crate::REGION.resolve();
        assert!(
            (NOR_WINDOW_BASE..=end).contains(&start),
            "start outside NOR"
        );
        assert!(len <= end - start, "configured range extends past NOR");
        assert_eq!(
            DumpRegion::LowNorCandidate.resolve(),
            (NOR_WINDOW_BASE, 0x20_0000)
        );
        assert_eq!(
            DumpRegion::FullNor.resolve(),
            (NOR_WINDOW_BASE, NOR_WINDOW_LEN)
        );
        for (start, len, expected) in [
            (0, u32::MAX, (NOR_WINDOW_BASE, NOR_WINDOW_LEN)),
            (end - 1, 4, (end - 1, 1)),
            (end, 1, (end, 0)),
            (u32::MAX, u32::MAX, (end, 0)),
        ] {
            assert_eq!(DumpRegion::Custom { start, len }.resolve(), expected);
        }
        Ok(())
    }

    #[test]
    fn every_alignment_preserves_address_length_and_payload()
    -> Result<(), Box<dyn std::error::Error>> {
        for offset in 0..4 {
            for len in 0..=9 {
                let start = NOR_WINDOW_BASE
                    .checked_add(offset)
                    .ok_or("start address overflow")?;
                let mut output = Vec::new();
                let mut next = NOR_WINDOW_BASE as usize;
                stream(
                    DumpRegion::Custom { start, len },
                    |address| {
                        assert_eq!(address, next);
                        next += 4;
                        let first = address.to_le_bytes()[0];
                        u32::from_le_bytes([first, first + 1, first + 2, first + 3])
                    },
                    |byte| output.push(byte),
                );
                let mut expected = b"D75D".to_vec();
                expected.extend(start.to_le_bytes());
                expected.extend(len.to_le_bytes());
                expected.extend((offset..offset + len).map(|n| n.to_le_bytes()[0]));
                assert_eq!(output, expected);
                let words = if len == 0 {
                    0
                } else {
                    (offset + len).div_ceil(4)
                };
                let expected_next = NOR_WINDOW_BASE
                    .checked_add(4 * words)
                    .ok_or("next address overflow")?;
                assert_eq!(next, usize::try_from(expected_next)?);
            }
        }
        Ok(())
    }
}
