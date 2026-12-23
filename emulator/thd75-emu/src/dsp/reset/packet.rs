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

// Compact SPMASK (SPRUFE8B Figure H-8) fixes bits 13:8 = 101100 and
// bits 6:1 = 110011. The unit mask occupies bits 15, 14, 9, 8, 7, 0.
pub(super) const fn spmask(bits: u32) -> bool {
    bits & 0x3c7e == 0x2c66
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
    ensure!(
        header == 0 || slot != 7,
        "branch into fetch header at {pc:#010x}"
    );
    let short = header & (1 << (21 + slot)) != 0;
    let raw = word(packet, (slot * 4) as usize)?;
    let (bits, parallel, size) = if short {
        // DSZ occupies bits 18:16 independently of slot layout and p-bits.
        // Reject expansions outside the compact decoder's subset.
        let dsz = (header >> 16) & 7;
        let half = (pc & 31) >> 1;
        let bits = (raw >> (16 * (half & 1))) & 0xffff;
        // SAT=1 selects SADD/SSUB/SSHL/SMPY forms (Table 3-14). Only the
        // Ssh5/S2sh shift expansion (Figures F-25 and F-26) is modeled
        // here, so reject the rest before they decode as non-saturating.
        ensure!(
            (header & 0x4000 == 0 || bits & 0x40e == 0x402)
                && (matches!(dsz, 0 | 2 | 4 | 6)
                    || (dsz == 3
                        && (matches!(
                            pc & !31,
                            0x1182_1940
                                | 0x1182_1a20
                                | 0x1182_5400
                                | 0x1182_66e0
                                | 0x1180_9920
                                | 0x1180_9ec0
                                | 0x1181_1e40
                                | 0x1181_1ee0
                                | 0x1181_1f60
                                | 0x1181_1fa0
                                | 0x1181_1fe0
                                | 0x1181_2120
                        ) || matches!(
                            (pc & !31, header),
                            (0x1180_e700, 0xe3e3_0368)
                                | (0x1180_e7c0, 0xe7c3_0da0)
                                | (0x1182_5240, 0xefe3_15a2)
                                | (0x1182_52c0, 0xefe3_251a)
                                | (0xc203_7ae0, 0xe103_0000)
                        )))
                    || (dsz == 1
                        && matches!(
                            (pc & !31, header),
                            (0x1180_e540, 0xede1_08e8) | (0x1181_4780, 0xec01_2000)
                        ))
                    || (dsz == 5
                        && (matches!(
                            pc & !31,
                            0x8000_5020 | 0x8000_5080 | 0x8000_50e0 | 0x8000_53e0 | 0x1181_d8c0
                        ) || matches!(
                            (pc & !31, header),
                            (0x8000_51a0 | 0x8000_5200, 0xe145_0088)
                        )))
                    || matches!(
                        (pc & !31, header),
                        (0x1181_d920, 0xeda7_0cb2) | (0x1181_1ae0, 0xef87_8580)
                    )
                    // Dind and DindDW model every DSZ value; other forms
                    // still admit DSZ 5 and 7 only at observed packets.
                    || (matches!(dsz, 5 | 7) && bits & 0x0c06 == 0x0404)),
            "unsupported compact expansion {header:#010x}"
        );
        (bits, header & (1 << half) != 0, 2)
    } else {
        ensure!(
            pc.is_multiple_of(4),
            "branch into second half of wide opcode at {pc:#010x}"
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
    fn mixed_transfers_are_confined_to_the_two_status_packets()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut data = vec![0; 0x4_5400];
        for offset in [0x5020, 0x5040, 0x53e0] {
            let start = 0x4_0000 + offset;
            let packet = data
                .get_mut(start..)
                .and_then(<[u8]>::first_chunk_mut::<32>)
                .context("short status packet")?;
            packet[4..6].copy_from_slice(&0x09d4_u16.to_le_bytes());
            packet[28..32].copy_from_slice(&0xe145_0088_u32.to_le_bytes());
            let op = fetch(&data, 0x8000_0004 + u32::try_from(offset)?);
            if offset == 0x5040 {
                assert!(op.is_err(), "admitted unrelated DSZ=5 packet");
            } else {
                assert_eq!(op?.bits, 0x09d4);
            }
        }
        Ok(())
    }

    #[test]
    fn recording_status_packet_admits_only_its_exact_header()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut data = vec![0; 0x4_5400];
        let start = 0x4_0000 + 0x5200;
        let packet = data
            .get_mut(start..)
            .and_then(<[u8]>::first_chunk_mut::<32>)
            .context("recording status packet")?;
        packet[4..6].copy_from_slice(&0x09d4_u16.to_le_bytes());
        packet[28..32].copy_from_slice(&0xe145_0088_u32.to_le_bytes());
        let op = fetch(&data, 0x8000_5204)?;
        assert_eq!(
            (op.bits, op.short, op.parallel, op.header),
            (0x09d4, true, false, 0xe145_0088),
            "recording status compact instruction"
        );
        for (header, what) in [
            (0xe145_0089_u32, "p-bit"),
            (0xe145_0088 ^ (1 << 22), "short bit"),
            (0xe145_0088 ^ (1 << 20), "PROT bit"),
            (0xe145_0088 ^ (1 << 19), "RS bit"),
            (0xe145_0088 ^ (1 << 18), "DSZ=1"),
            (0xe145_0088 ^ (6 << 16), "DSZ=3"),
            (0xe145_0088 ^ (1 << 17), "DSZ=7"),
            (0xe145_4088, "SAT bit"),
        ] {
            let mut wrong = data.clone();
            wrong
                .get_mut(start + 28..start + 32)
                .context("recording status header")?
                .copy_from_slice(&header.to_le_bytes());
            assert!(
                fetch(&wrong, 0x8000_5204).is_err(),
                "accepted changed recording status {what}"
            );
        }
        let mut wrong = data.clone();
        wrong
            .get_mut(start + 28..start + 32)
            .context("recording status header")?
            .copy_from_slice(&0xc145_0088_u32.to_le_bytes());
        let wide = fetch(&wrong, 0x8000_5204)?;
        assert!(
            !wide.short && wide.header == 0,
            "accepted changed recording status header nibble"
        );
        for offset in [0x51e0_usize, 0x5220] {
            let mut moved = vec![0; 0x4_5400];
            let start = 0x4_0000 + offset;
            let packet = moved
                .get_mut(start..)
                .and_then(<[u8]>::first_chunk_mut::<32>)
                .context("adjacent status packet")?;
            packet[4..6].copy_from_slice(&0x09d4_u16.to_le_bytes());
            packet[28..32].copy_from_slice(&0xe145_0088_u32.to_le_bytes());
            assert!(
                fetch(&moved, 0x8000_0004 + u32::try_from(offset)?).is_err(),
                "accepted recording status header at adjacent packet {offset:#x}"
            );
        }
        Ok(())
    }

    #[test]
    fn playback_status_packet_admits_only_its_exact_header()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut data = vec![0; 0x4_5400];
        let start = 0x4_0000 + 0x51a0;
        let packet = data
            .get_mut(start..)
            .and_then(<[u8]>::first_chunk_mut::<32>)
            .context("playback status packet")?;
        packet[4..6].copy_from_slice(&0x09d4_u16.to_le_bytes());
        packet[28..32].copy_from_slice(&0xe145_0088_u32.to_le_bytes());
        let op = fetch(&data, 0x8000_51a4)?;
        assert_eq!(
            (op.bits, op.short, op.parallel, op.header),
            (0x09d4, true, false, 0xe145_0088),
            "playback status compact instruction"
        );
        for (header, what) in [
            (0xe145_0089_u32, "p-bit"),
            (0xe145_0088 ^ (1 << 22), "short bit"),
            (0xe145_0088 ^ (1 << 20), "PROT bit"),
            (0xe145_0088 ^ (1 << 19), "RS bit"),
            (0xe145_0088 ^ (1 << 18), "DSZ=1"),
            (0xe145_0088 ^ (6 << 16), "DSZ=3"),
            (0xe145_0088 ^ (1 << 17), "DSZ=7"),
            (0xe145_0088 ^ (1 << 15), "BR bit"),
            (0xe145_0088 ^ (1 << 14), "SAT bit"),
        ] {
            let mut wrong = data.clone();
            wrong
                .get_mut(start + 28..start + 32)
                .context("playback status header")?
                .copy_from_slice(&header.to_le_bytes());
            assert!(
                fetch(&wrong, 0x8000_51a4).is_err(),
                "accepted changed playback status {what}"
            );
        }
        let mut wrong = data.clone();
        wrong
            .get_mut(start + 28..start + 32)
            .context("playback status header")?
            .copy_from_slice(&0xc145_0088_u32.to_le_bytes());
        let wide = fetch(&wrong, 0x8000_51a4)?;
        assert!(
            !wide.short && wide.header == 0,
            "accepted changed playback status header nibble"
        );
        for offset in [0x5180_usize, 0x51c0] {
            let mut moved = vec![0; 0x4_5400];
            let start = 0x4_0000 + offset;
            let packet = moved
                .get_mut(start..)
                .and_then(<[u8]>::first_chunk_mut::<32>)
                .context("adjacent playback status packet")?;
            packet[4..6].copy_from_slice(&0x09d4_u16.to_le_bytes());
            packet[28..32].copy_from_slice(&0xe145_0088_u32.to_le_bytes());
            assert!(
                fetch(&moved, 0x8000_0004 + u32::try_from(offset)?).is_err(),
                "accepted playback status header at adjacent packet {offset:#x}"
            );
        }
        Ok(())
    }

    #[test]
    fn recording_loop_packet_admits_only_its_exact_header() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut data = vec![0; 0x252e0];
        let packet = data
            .get_mut(0x252c0..0x252e0)
            .context("short recording loop packet")?;
        for (offset, word) in [
            (0, 0x0f67_e727_u32),
            (4, 0x2ce6_db6f),
            (8, 0x203c_c247),
            (12, 0x4c6e_1f5d),
            (16, 0x45b0_91c7),
            (20, 0x1255_2034),
            (24, 0x05a6_1c66),
        ] {
            packet
                .get_mut(offset..offset + 4)
                .context("short recording loop word")?
                .copy_from_slice(&word.to_le_bytes());
        }
        packet
            .get_mut(28..32)
            .context("short recording loop header")?
            .copy_from_slice(&0xefe3_251a_u32.to_le_bytes());
        for (pc, bits, short, parallel, next) in [
            (0x1182_52c0, 0xe727, true, false, 0x1182_52c2),
            (0x1182_52c2, 0x0f67, true, true, 0x1182_52c4),
            (0x1182_52c6, 0x2ce6, true, true, 0x1182_52c8),
            (0x1182_52d8, 0x1c66, true, false, 0x1182_52da),
        ] {
            let op = fetch(&data, pc)?;
            assert_eq!(
                (op.bits, op.short, op.parallel, op.next, op.header),
                (bits, short, parallel, next, 0xefe3_251a),
                "recording loop op at {pc:#010x}"
            );
        }
        for (header, what) in [
            (0xefe3_251b_u32, "p-bit"),
            (0xefe3_251a ^ (1 << 21), "short bit"),
            (0xefe3_251a ^ (1 << 20), "PROT bit"),
            (0xefe3_251a ^ (1 << 19), "RS bit"),
            (0xefe3_251a ^ (1 << 17), "DSZ=1"),
            (0xefe3_251a ^ (6 << 16), "DSZ=5"),
            (0xefe3_251a ^ (4 << 16), "DSZ=7"),
            (0xefe3_251a ^ (1 << 15), "BR bit"),
            (0xefe3_251a ^ (1 << 14), "SAT bit"),
        ] {
            let mut wrong = data.clone();
            wrong
                .get_mut(0x252dc..0x252e0)
                .context("short recording loop header")?
                .copy_from_slice(&header.to_le_bytes());
            assert!(
                fetch(&wrong, BASE + 0x252c0).is_err(),
                "accepted changed recording loop {what}"
            );
        }
        let mut wrong = data.clone();
        wrong
            .get_mut(0x252dc..0x252e0)
            .context("short recording loop header")?
            .copy_from_slice(&0xcfe3_251a_u32.to_le_bytes());
        let wide = fetch(&wrong, BASE + 0x252c0)?;
        assert!(
            !wide.short && wide.header == 0,
            "accepted changed recording loop header nibble"
        );
        for offset in [0x252a0_usize, 0x252e0] {
            let mut moved = vec![0; 0x25300];
            let packet = moved
                .get_mut(offset..offset + 32)
                .context("short adjacent recording packet")?;
            packet
                .get_mut(28..32)
                .context("short adjacent recording header")?
                .copy_from_slice(&0xefe3_251a_u32.to_le_bytes());
            assert!(
                fetch(&moved, BASE + u32::try_from(offset)?).is_err(),
                "accepted recording loop header at adjacent packet {offset:#x}"
            );
        }
        Ok(())
    }

    #[test]
    fn playback_loop_packet_admits_only_its_exact_header() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut data = vec![0; 0x252e0];
        let packet = data
            .get_mut(0x25240..0x25260)
            .context("short playback loop packet")?;
        for (offset, word) in [
            (0, 0xb246_b247_u32),
            (4, 0xc727_30cd),
            (8, 0x0ce7_2c6e),
            (12, 0x2c67_db6f),
            (16, 0x4641_7246),
            (20, 0x30c5_81c6),
            (24, 0x024c_45b0),
        ] {
            packet
                .get_mut(offset..offset + 4)
                .context("short playback loop word")?
                .copy_from_slice(&word.to_le_bytes());
        }
        packet
            .get_mut(28..32)
            .context("short playback loop header")?
            .copy_from_slice(&0xefe3_15a2_u32.to_le_bytes());
        let second = data
            .get_mut(0x25260..0x25280)
            .context("short playback second packet")?;
        for (offset, word) in [
            (0, 0x0c6e_4c6e_u32),
            (4, 0x0ec4_1c66),
            (8, 0x0203_e82a),
            (12, 0x0626_6c6e),
            (16, 0x6c6e_92ed),
            (20, 0x1363_ef61),
            (24, 0x204f_4047),
        ] {
            second
                .get_mut(offset..offset + 4)
                .context("short playback second word")?
                .copy_from_slice(&word.to_le_bytes());
        }
        second
            .get_mut(28..32)
            .context("short playback second header")?
            .copy_from_slice(&0xef62_3004_u32.to_le_bytes());
        for (pc, bits, short, parallel, next, header) in [
            (0x1182_5240, 0xb247, true, false, 0x1182_5242, 0xefe3_15a2),
            (0x1182_5242, 0xb246, true, true, 0x1182_5244, 0xefe3_15a2),
            (0x1182_524a, 0x0ce7, true, true, 0x1182_524c, 0xefe3_15a2),
            (0x1182_525a, 0x024c, true, false, 0x1182_5260, 0xefe3_15a2),
            (0x1182_5264, 0x1c66, true, true, 0x1182_5266, 0xef62_3004),
            (0x1182_5266, 0x0ec4, true, false, 0x1182_5268, 0xef62_3004),
        ] {
            let op = fetch(&data, pc)?;
            assert_eq!(
                (op.bits, op.short, op.parallel, op.next, op.header),
                (bits, short, parallel, next, header),
                "playback loop op at {pc:#010x}"
            );
        }
        for (header, what) in [
            (0xefe3_15a3_u32, "p-bit"),
            (0xefe3_15a2 ^ (1 << 21), "short bit"),
            (0xefe3_15a2 ^ (1 << 20), "PROT bit"),
            (0xefe3_15a2 ^ (1 << 19), "RS bit"),
            (0xefe3_15a2 ^ (1 << 17), "DSZ=1"),
            (0xefe3_15a2 ^ (6 << 16), "DSZ=5"),
            (0xefe3_15a2 ^ (4 << 16), "DSZ=7"),
            (0xefe3_15a2 ^ (1 << 15), "BR bit"),
            (0xefe3_15a2 ^ (1 << 14), "SAT bit"),
        ] {
            let mut wrong = data.clone();
            wrong
                .get_mut(0x2525c..0x25260)
                .context("short playback loop header")?
                .copy_from_slice(&header.to_le_bytes());
            assert!(
                fetch(&wrong, BASE + 0x25240).is_err(),
                "accepted changed playback loop {what}"
            );
        }
        let mut wrong = data.clone();
        wrong
            .get_mut(0x2525c..0x25260)
            .context("short playback loop header")?
            .copy_from_slice(&0xcfe3_15a2_u32.to_le_bytes());
        let wide = fetch(&wrong, BASE + 0x25240)?;
        assert!(
            !wide.short && wide.header == 0,
            "accepted changed playback loop header nibble"
        );
        Ok(())
    }

    #[test]
    fn playback_loop_packet_rejects_adjacent_headers() -> Result<(), Box<dyn std::error::Error>> {
        for offset in [0x25220_usize, 0x25260] {
            let mut moved = vec![0; 0x252e0];
            let packet = moved
                .get_mut(offset..offset + 32)
                .context("short adjacent playback packet")?;
            packet
                .get_mut(28..32)
                .context("short adjacent playback header")?
                .copy_from_slice(&0xefe3_15a2_u32.to_le_bytes());
            assert!(
                fetch(&moved, BASE + u32::try_from(offset)?).is_err(),
                "accepted playback loop header at adjacent packet {offset:#x}"
            );
        }
        Ok(())
    }

    #[test]
    fn ddr_parallel_pair_crosses_into_a_different_packet() -> Result<(), Box<dyn std::error::Error>>
    {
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
    fn fetch_stops_at_each_code_region_edge() -> Result<(), Box<dyn std::error::Error>> {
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
    fn shared_fetch_uses_the_offset_and_header_of_the_shared_copy()
    -> Result<(), Box<dyn std::error::Error>> {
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
    fn aprs_tail_packet_admits_only_its_exact_header_pair() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut data = vec![0; 0xe800];
        let packet = data
            .get_mut(0xe7c0..0xe7e0)
            .context("short APRS tail packet")?;
        packet
            .get_mut(..4)
            .context("short APRS tail word")?
            .copy_from_slice(&0x0280_34ec_u32.to_le_bytes());
        packet
            .get_mut(4..8)
            .context("short APRS tail word")?
            .copy_from_slice(&0x0f3c_0d67_u32.to_le_bytes());
        packet
            .get_mut(28..32)
            .context("short APRS tail header")?
            .copy_from_slice(&0xe7c3_0da0_u32.to_le_bytes());
        let first = fetch(&data, BASE + 0xe7c0)?;
        assert_eq!(
            (first.bits, first.short, first.parallel, first.next),
            (0x0280_34ec, false, false, BASE + 0xe7c4),
            "APRS tail wide instruction"
        );
        let marker = fetch(&data, BASE + 0xe7c4)?;
        assert_eq!(
            (marker.bits, marker.short, marker.parallel),
            (0x0d67, true, false),
            "DSZ=3 SPLOOPD marker"
        );
        let next = fetch(&data, BASE + 0xe7c6)?;
        assert_eq!(
            (next.bits, next.short, next.parallel),
            (0x0f3c, true, false),
            "DSZ=3 Dinc load"
        );
        for pc in [BASE + 0xe7c1, BASE + 0xe7c3, BASE + 0xe7c5] {
            assert!(fetch(&data, pc).is_err(), "accepted unaligned PC {pc:#x}");
        }
        let mut wrong = data.clone();
        wrong
            .get_mut(0xe7c0..0xe7e0)
            .context("short APRS tail packet")?
            .get_mut(28..32)
            .context("short APRS tail header")?
            .copy_from_slice(&0xe7c3_0da1_u32.to_le_bytes());
        assert!(
            fetch(&wrong, BASE + 0xe7c4).is_err(),
            "accepted changed APRS tail header"
        );
        let mut moved = vec![0; 0xe800];
        moved
            .get_mut(0xe7e0..0xe800)
            .context("short moved packet")?
            .get_mut(28..32)
            .context("short moved header")?
            .copy_from_slice(&0xe7c3_0da0_u32.to_le_bytes());
        assert!(
            fetch(&moved, BASE + 0xe7e4).is_err(),
            "accepted APRS tail header at another packet"
        );
        Ok(())
    }

    #[test]
    fn aprs_receive_packets_admit_only_their_exact_headers()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut data = vec![0; 0xe800];
        let first = data
            .get_mut(0xe540..0xe560)
            .context("short byte scan packet")?;
        first
            .get_mut(..4)
            .context("short byte scan word")?
            .copy_from_slice(&0x0e6c_8346_u32.to_le_bytes());
        first
            .get_mut(28..32)
            .context("short byte scan header")?
            .copy_from_slice(&0xede1_08e8_u32.to_le_bytes());
        let scan = fetch(&data, BASE + 0xe540)?;
        assert_eq!(
            (scan.bits, scan.short, scan.parallel, scan.header),
            (0x8346, true, false, 0xede1_08e8),
            "byte scan compact instruction"
        );
        let second = data
            .get_mut(0xe700..0xe720)
            .context("short deinterleave packet")?;
        second
            .get_mut(..4)
            .context("short deinterleave word")?
            .copy_from_slice(&0x0f3c_0d67_u32.to_le_bytes());
        second
            .get_mut(28..32)
            .context("short deinterleave header")?
            .copy_from_slice(&0xe3e3_0368_u32.to_le_bytes());
        let deinterleave = fetch(&data, BASE + 0xe700)?;
        assert_eq!(
            (
                deinterleave.bits,
                deinterleave.short,
                deinterleave.parallel,
                deinterleave.header
            ),
            (0x0d67, true, false, 0xe3e3_0368),
            "deinterleave compact instruction"
        );
        for (offset, header, what) in [
            (0xe540, 0xede1_08e9_u32, "byte scan header"),
            (0xe540, 0xede1_08e8 ^ (1 << 20), "byte scan header bit"),
            (0xe700, 0xe3e3_0369, "deinterleave header"),
            (0xe700, 0xe3e3_0368 ^ (1 << 20), "deinterleave header bit"),
        ] {
            let mut wrong = data.clone();
            wrong
                .get_mut(offset + 28..offset + 32)
                .context("short wrong header")?
                .copy_from_slice(&header.to_le_bytes());
            assert!(
                fetch(&wrong, BASE + u32::try_from(offset)?).is_err(),
                "accepted changed {what}"
            );
        }
        let mut moved = vec![0; 0xe800];
        moved
            .get_mut(0xe720..0xe740)
            .context("short moved packet")?
            .get_mut(28..32)
            .context("short moved header")?
            .copy_from_slice(&0xe3e3_0368_u32.to_le_bytes());
        assert!(
            fetch(&moved, BASE + 0xe720).is_err(),
            "accepted deinterleave header at another packet"
        );
        Ok(())
    }

    #[test]
    fn mixed_packet_uses_two_sources_of_parallel_bits() -> Result<(), Box<dyn std::error::Error>> {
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
    #[test]
    fn aprs_9600_packet_admits_only_its_exact_header() -> Result<(), Box<dyn std::error::Error>> {
        let mut data = vec![0; 0x14800];
        let packet = data
            .get_mut(0x14780..0x147a0)
            .context("short APRS 9600 packet")?;
        packet
            .get_mut(20..24)
            .context("short APRS 9600 word")?
            .copy_from_slice(&0x0e6c_0ce6_u32.to_le_bytes());
        packet
            .get_mut(24..28)
            .context("short APRS 9600 word")?
            .copy_from_slice(&0x2ce6_4c6e_u32.to_le_bytes());
        packet
            .get_mut(28..32)
            .context("short APRS 9600 header")?
            .copy_from_slice(&0xec01_2000_u32.to_le_bytes());
        let marker = fetch(&data, BASE + 0x14794)?;
        assert_eq!(
            (
                marker.bits,
                marker.short,
                marker.parallel,
                marker.next,
                marker.header
            ),
            (0x0ce6, true, false, BASE + 0x14796, 0xec01_2000),
            "APRS 9600 SPLOOP marker"
        );
        let load = fetch(&data, BASE + 0x14796)?;
        assert_eq!(
            (load.bits, load.short, load.parallel, load.next, load.header),
            (0x0e6c, true, false, BASE + 0x14798, 0xec01_2000),
            "APRS 9600 byte load"
        );
        let nop = fetch(&data, BASE + 0x14798)?;
        assert_eq!(
            (nop.bits, nop.short, nop.parallel, nop.next, nop.header),
            (0x4c6e, true, false, BASE + 0x1479a, 0xec01_2000),
            "APRS 9600 NOP"
        );
        let mask = fetch(&data, BASE + 0x1479a)?;
        assert_eq!(
            (mask.bits, mask.short, mask.parallel, mask.next, mask.header),
            (0x2ce6, true, true, BASE + 0x147a0, 0xec01_2000),
            "APRS 9600 SPMASK"
        );
        for (header, what) in [
            (0xec01_2001_u32, "header bit"),
            (0xec01_2000 ^ (1 << 20), "PROT bit"),
            (0xec01_2000 ^ (1 << 19), "RS bit"),
            (0xec01_2000 ^ (1 << 17), "DSZ=3"),
            (0xec01_2000 ^ (1 << 18), "DSZ=5"),
            (0xec01_2000 ^ (6 << 16), "DSZ=7"),
            (0xec01_4000, "SAT bit"),
        ] {
            let mut wrong = data.clone();
            wrong
                .get_mut(0x1479c..0x147a0)
                .context("short APRS 9600 header")?
                .copy_from_slice(&header.to_le_bytes());
            assert!(
                fetch(&wrong, BASE + 0x14794).is_err(),
                "accepted changed APRS 9600 {what}"
            );
        }
        let mut moved = vec![0; 0x14800];
        moved
            .get_mut(0x147a0..0x147c0)
            .context("short moved packet")?
            .get_mut(28..32)
            .context("short moved header")?
            .copy_from_slice(&0xec01_2000_u32.to_le_bytes());
        assert!(
            fetch(&moved, BASE + 0x147b4).is_err(),
            "accepted APRS 9600 header at another packet"
        );
        Ok(())
    }

    #[test]
    fn worker_slow_data_packet_admits_only_its_exact_header()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut data = vec![0; 0x9_8000];
        let start = 0x60000 + 0x37ae0;
        let packet = data
            .get_mut(start..start + 32)
            .context("short worker slow-data packet")?;
        packet
            .get_mut(12..16)
            .context("short worker slow-data word")?
            .copy_from_slice(&0x9241_426c_u32.to_le_bytes());
        packet
            .get_mut(28..32)
            .context("short worker slow-data header")?
            .copy_from_slice(&0xe103_0000_u32.to_le_bytes());
        let op = fetch(&data, 0xc203_7aec)?;
        assert_eq!(
            (op.bits, op.short, op.parallel, op.header),
            (0x426c, true, false, 0xe103_0000),
            "worker slow-data compact instruction"
        );
        let high = fetch(&data, 0xc203_7aee)?;
        assert_eq!(
            (high.bits, high.short, high.parallel, high.header),
            (0x9241, true, false, 0xe103_0000),
            "worker slow-data high compact instruction"
        );
        for offset in [0x37ac0_usize, 0x37b00] {
            let mut moved = vec![0; 0x9_8000];
            let start = 0x60000 + offset;
            let packet = moved
                .get_mut(start..start + 32)
                .context("short moved worker packet")?;
            packet
                .get_mut(12..16)
                .context("short moved worker word")?
                .copy_from_slice(&0x9241_426c_u32.to_le_bytes());
            packet
                .get_mut(28..32)
                .context("short moved worker header")?
                .copy_from_slice(&0xe103_0000_u32.to_le_bytes());
            let pc = 0xc203_7ae0_u32
                .wrapping_add(u32::try_from(offset)?)
                .wrapping_sub(0x37ae0)
                + 12;
            assert!(
                fetch(&moved, pc).is_err(),
                "accepted worker slow-data header at adjacent packet {offset:#x}"
            );
        }
        for header in [
            0xe103_0001_u32,
            0xe103_0000 ^ (1 << 19),
            0xe103_0000 ^ (1 << 15),
            0xe103_0000 ^ (1 << 14),
            0xe103_0000 ^ (1 << 20),
        ] {
            let mut wrong = data.clone();
            wrong
                .get_mut(start + 28..start + 32)
                .context("short worker slow-data header")?
                .copy_from_slice(&header.to_le_bytes());
            assert!(
                fetch(&wrong, 0xc203_7aec).is_err(),
                "accepted changed worker slow-data header {header:#010x}"
            );
        }
        Ok(())
    }

    #[test]
    fn sat_expansion_fetch_accepts_ssh5_and_rejects_unmodeled_forms()
    -> Result<(), Box<dyn std::error::Error>> {
        let ucst5 = 19_u32;
        let ssh5 = ((ucst5 & 7) << 13)
            | (((ucst5 >> 3) & 3) << 11)
            | 0x400
            | ((4_u32 & 7) << 7)
            | ((2_u32 & 3) << 5)
            | 0x2;
        let s2sh =
            ((3_u32 & 7) << 13) | ((3_u32 & 3) << 11) | 0x400 | ((4_u32 & 7) << 7) | 0x60 | 0x2;
        let mut data = vec![0_u8; 32];
        data.get_mut(0..2)
            .ok_or("short packet")?
            .copy_from_slice(&u16::try_from(ssh5)?.to_le_bytes());
        data.get_mut(28..32)
            .ok_or("short packet")?
            .copy_from_slice(&0xe020_4000_u32.to_le_bytes());
        let op = fetch(&data, BASE)?;
        assert_eq!(
            (op.bits, op.short, op.header),
            (ssh5, true, 0xe020_4000),
            "SAT=1 Ssh5 fetch"
        );
        for opcode in [s2sh, ssh5 & !0x60] {
            let mut accepted = data.clone();
            accepted
                .get_mut(0..2)
                .ok_or("short packet")?
                .copy_from_slice(&u16::try_from(opcode)?.to_le_bytes());
            assert_eq!(
                fetch(&accepted, BASE)?.bits,
                opcode,
                "SAT=1 modeled shift fetch"
            );
        }
        for opcode in [0xf1f1_u32, 0x001e] {
            let mut wrong = data.clone();
            wrong
                .get_mut(0..2)
                .ok_or("short packet")?
                .copy_from_slice(&u16::try_from(opcode)?.to_le_bytes());
            let error = fetch(&wrong, BASE)
                .err()
                .ok_or("accepted unmodeled SAT=1 expansion")?;
            assert!(
                format!("{error:#}").contains("unsupported compact expansion"),
                "unexpected SAT error: {error:#}"
            );
        }
        Ok(())
    }
}
