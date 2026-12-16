// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! C674x fetch packets, TI SPRUFE8B §3.10. The last word describes
//! *its own* 32-byte packet. Parallel issue can cross a fetch boundary.

use super::{COPIES, word};
use anyhow::{Context as _, Result, ensure};

pub(super) const BASE: u32 = 0x1180_0000;

#[derive(Debug, Clone, Copy)]
pub(super) struct Op {
    pub(super) pc: u32,
    pub(super) bits: u32,
    pub(super) short: bool,
    pub(super) header: u32,
    pub(super) parallel: bool,
    pub(super) next: u32,
}

// Resolve a complete fetch packet within one ARM copy. The shared
// copy also contains data. Only admit whole packets in its observed
// code window, excluding the packet that contains data at 0x80009350.
fn packet(data: &[u8], pc: u32) -> Result<&[u8; 32]> {
    let [_, (shared, _, _), _] = COPIES;
    let address = u64::from(pc & !31);
    COPIES
        .into_iter()
        .find_map(|(base, file, size)| {
            let relative = usize::try_from(address.checked_sub(base)?).ok()?;
            if relative.checked_add(32)? > size
                || (base == shared && !(0x2000..0x9340).contains(&relative))
            {
                return None;
            }
            let offset = usize::try_from(file).ok()?.checked_add(relative)?;
            data.get(offset..)?.first_chunk()
        })
        .with_context(|| format!("unmapped or truncated DSP fetch packet at {address:#010x}"))
}

pub(super) fn fetch(data: &[u8], pc: u32) -> Result<Op> {
    ensure!(pc.is_multiple_of(2), "unaligned DSP PC {pc:#010x}");
    let packet = packet(data, pc)?;
    let header = word(packet, 28)?;
    let header = if header >> 28 == 14 { header } else { 0 };
    let slot = (pc & 31) >> 2;
    ensure!(header == 0 || slot != 7, "branch into fetch header");
    let short = header & (1 << (21 + slot)) != 0;
    let raw = word(packet, (slot * 4) as usize)?;
    let (bits, parallel, size) = if short {
        // DSZ occupies bits 18:16 independently of slot layout and p-bits.
        // Reject expansions outside the compact decoder's subset.
        let dsz = (header >> 16) & 7;
        ensure!(
            header & 0x4000 == 0 && matches!(dsz, 0 | 2 | 4 | 6),
            "unsupported compact expansion {header:#010x}"
        );
        let half = (pc & 31) >> 1;
        (
            (raw >> (16 * (half & 1))) & 0xffff,
            header & (1 << half) != 0,
            2,
        )
    } else {
        ensure!(
            pc.is_multiple_of(4),
            "branch into second half of wide opcode"
        );
        ensure!(
            header & (3 << (2 * slot)) == 0,
            "wide instruction has compact p-bits"
        );
        (raw & !1, raw & 1 != 0, 4)
    };
    let mut next = pc + size;
    if next & 31 == 28 && header != 0 {
        next += 4;
    }
    Ok(Op {
        pc,
        bits,
        short,
        header,
        parallel,
        next,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const DDR: u32 = 0xc200_0000;

    #[test]
    fn ddr_parallel_pair_crosses_into_a_different_packet() -> Result<()> {
        let mut image = vec![0; 0x60040];
        let code = image.last_chunk_mut::<64>().context("DDR")?;
        code[24..28].copy_from_slice(&0x1011_2022_u32.to_le_bytes());
        code[28..32].copy_from_slice(&0xe800_2000_u32.to_le_bytes());
        code[32..36].copy_from_slice(&0x1234_5678_u32.to_le_bytes());
        let high = fetch(&image, DDR + 26)?;
        assert!(high.short && high.parallel, "last compact p-bit");
        assert_eq!(
            (high.bits, high.pc, high.next),
            (0x1011, DDR + 26, DDR + 32)
        );
        let wide = fetch(&image, high.next)?;
        assert_eq!((wide.bits, wide.next), (0x1234_5678, DDR + 36));
        assert!(!wide.short && !wide.parallel, "stale compact header");
        for pc in [DDR + 1, DDR + 28, DDR + 34, DDR + 64] {
            assert!(fetch(&image, pc).is_err(), "accepted PC {pc:#x}");
        }
        let _last = image.pop();
        assert!(fetch(&image, DDR + 32).is_err(), "incomplete packet");
        Ok(())
    }

    #[test]
    fn fetch_stops_at_each_code_region_edge() -> Result<()> {
        let image = vec![0; 0x10_0020];
        for (base, end) in [
            (BASE, 0x1184_0000),
            (0x8000_2000, 0x8000_9340),
            (DDR, 0xc20a_0000),
        ] {
            assert_eq!(fetch(&image, base)?.pc, base);
            let last = fetch(&image, end - 4)?;
            assert_eq!(last.next, end);
            assert!(fetch(&image, last.next).is_err(), "crossed {end:#x}");
            assert!(fetch(&image, base - 4).is_err(), "below {base:#x}");
        }
        for pc in [0, 0x8000_0000, 0x8000_9350, 0x8001_fffc, u32::MAX - 3] {
            assert!(fetch(&image, pc).is_err(), "accepted PC {pc:#x}");
        }
        Ok(())
    }

    #[test]
    fn shared_fetch_uses_the_offset_and_header_of_the_shared_copy() -> Result<()> {
        let mut image = vec![0; 0x4_9340];
        let first = image
            .get_mut(0x4_2000..)
            .and_then(<[u8]>::first_chunk_mut::<32>)
            .context("shared start")?;
        first[..4].copy_from_slice(&0x1122_3344_u32.to_le_bytes());
        first[28..].copy_from_slice(&0xe020_0001_u32.to_le_bytes());
        let low = fetch(&image, 0x8000_2000)?;
        assert!(low.parallel && low.short, "shared compact p-bit");
        assert_eq!((low.bits, low.next), (0x3344, 0x8000_2002));
        let high = fetch(&image, low.next)?;
        assert_eq!((high.bits, high.next), (0x1122, 0x8000_2004));
        let last = image.last_chunk_mut::<4>().context("shared end")?;
        last.copy_from_slice(&0x7788_99aa_u32.to_le_bytes());
        assert_eq!(fetch(&image, 0x8000_933c)?.bits, 0x7788_99aa);
        let _last = image.pop();
        assert!(
            fetch(&image, 0x8000_9320).is_err(),
            "incomplete shared packet"
        );
        Ok(())
    }

    #[test]
    fn mixed_packet_uses_two_sources_of_parallel_bits() -> Result<()> {
        let mut data = [0; 64];
        data.get_mut(..4)
            .context("short packet")?
            .copy_from_slice(&1_u32.to_le_bytes());
        data.get_mut(24..28)
            .context("missing pair")?
            .copy_from_slice(&0x1011_2022_u32.to_le_bytes());
        data.get_mut(28..32)
            .context("header")?
            .copy_from_slice(&0xe800_2000_u32.to_le_bytes());
        let first = fetch(&data, BASE)?;
        assert!(first.parallel && !first.short, "wide p-bit");
        let low = fetch(&data, BASE + 24)?;
        let high = fetch(&data, low.next)?;
        assert_eq!((low.bits, low.parallel), (0x2022, false));
        assert_eq!(
            (high.bits, high.parallel, high.next),
            (0x1011, true, BASE + 32)
        );
        for bad in [BASE - 2, BASE + 1, BASE + 2, BASE + 28, BASE + 64] {
            assert!(fetch(&data, bad).is_err(), "accepted PC {bad:#x}");
        }
        Ok(())
    }
}
