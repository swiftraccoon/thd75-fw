// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Valid D-STAR header notification builders at `0x8000_3d40` (band A)
//! and `0x8000_3dc0` (band B). Both copy 41 bytes from the L2 header
//! buffer to the shared header buffer before writing the mailbox header.

/// Bytes copied by each valid D-STAR header builder before its header.
pub(super) const COPY_BYTES: usize = 41;

#[cfg(test)]
mod tests {
    use super::super::{CopyKind, MAILBOX, builder as lookup, check_header};
    use super::COPY_BYTES;
    use anyhow::{Context as _, Result};

    fn pattern(seed: u8) -> [u8; COPY_BYTES] {
        let mut bytes = [0; COPY_BYTES];
        for (index, byte) in bytes.iter_mut().enumerate() {
            *byte = seed.wrapping_add(u8::try_from(index).unwrap_or(0).wrapping_mul(7));
        }
        bytes
    }

    fn changes(builder: u32, source: &[u8], flags: u8) -> Result<Vec<(u32, u8)>> {
        let spec = lookup(builder).context("missing valid header builder")?;
        let CopyKind::Dstar { dest, .. } = spec.copy else {
            anyhow::bail!("builder {builder:#010x} is not a valid header builder");
        };
        let mut changes: Vec<_> = (dest..).zip(source.iter().copied()).collect();
        changes.push((MAILBOX, (flags & 0xf0) | spec.group));
        changes.push((MAILBOX + 1, spec.command));
        changes.push((MAILBOX + 3, spec.length));
        Ok(changes)
    }

    fn replace(changes: &mut [(u32, u8)], index: usize, value: (u32, u8)) -> Result<()> {
        *changes.get_mut(index).context("missing change")? = value;
        Ok(())
    }

    #[test]
    fn valid_header_builders_accept_only_the_exact_copy_and_header()
    -> Result<(), Box<dyn std::error::Error>> {
        for builder in [0x8000_3d40, 0x8000_3dc0] {
            let spec = lookup(builder).context("missing valid header builder")?;
            for (source, flags) in [
                (pattern(0), 0),
                (pattern(0x5a), 0x30),
                (pattern(0xff), 0x04),
                (pattern(0x33), 0x35),
            ] {
                let changes = changes(builder, &source, flags)?;
                assert_eq!(
                    check_header(builder, flags, &changes, &source)?,
                    ((flags & 0xf0) | spec.group, spec.command, spec.length),
                    "valid header builder {builder:#010x} flags {flags:#x}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn valid_header_builders_reject_corrupted_copy() -> Result<(), Box<dyn std::error::Error>> {
        let source = pattern(0x5a);
        for builder in [0x8000_3d40, 0x8000_3dc0] {
            let spec = lookup(builder).context("missing valid header builder")?;
            let CopyKind::Dstar { dest, .. } = spec.copy else {
                return Err(
                    format!("builder {builder:#010x} is not a valid header builder").into(),
                );
            };
            let base = changes(builder, &source, 0)?;
            for index in [0, 1, COPY_BYTES / 2, COPY_BYTES - 2, COPY_BYTES - 1] {
                let mut wrong = base.clone();
                let (address, byte) = *wrong.get(index).context("missing copy byte")?;
                replace(&mut wrong, index, (address, byte ^ 1))?;
                assert!(
                    check_header(builder, 0, &wrong, &source).is_err(),
                    "accepted corrupted valid header copy byte {index} for {builder:#010x}"
                );
            }
            let first = *source.first().context("missing first source byte")?;
            let last = *source.last().context("missing last source byte")?;
            let mut wrong = base.clone();
            replace(&mut wrong, 0, (dest + 1, first))?;
            assert!(
                check_header(builder, 0, &wrong, &source).is_err(),
                "accepted shifted valid header copy base for {builder:#010x}"
            );
            let mut wrong = base.clone();
            replace(
                &mut wrong,
                COPY_BYTES - 1,
                (dest + u32::try_from(COPY_BYTES)?, last),
            )?;
            assert!(
                check_header(builder, 0, &wrong, &source).is_err(),
                "accepted shifted valid header copy tail for {builder:#010x}"
            );
            let mut wrong = base.clone();
            wrong.swap(0, 1);
            assert!(
                check_header(builder, 0, &wrong, &source).is_err(),
                "accepted out-of-order valid header copy for {builder:#010x}"
            );
            let mut wrong = base.clone();
            wrong.rotate_right(1);
            assert!(
                check_header(builder, 0, &wrong, &source).is_err(),
                "accepted valid header before the copy for {builder:#010x}"
            );
            let mut wrong = base.clone();
            let duplicate = *wrong.first().context("missing first copy store")?;
            wrong.insert(0, duplicate);
            assert!(
                check_header(builder, 0, &wrong, &source).is_err(),
                "accepted duplicate valid header copy store for {builder:#010x}"
            );
            let mut wrong = base;
            wrong.truncate(COPY_BYTES - 1);
            assert!(
                check_header(builder, 0, &wrong, &source).is_err(),
                "accepted valid header builder without final copy byte for {builder:#010x}"
            );
        }
        Ok(())
    }

    #[test]
    fn valid_header_builders_reject_corrupted_header() -> Result<(), Box<dyn std::error::Error>> {
        let source = pattern(0x5a);
        for builder in [0x8000_3d40, 0x8000_3dc0] {
            let spec = lookup(builder).context("missing valid header builder")?;
            let base = changes(builder, &source, 0)?;
            let mut wrong = base.clone();
            wrong.truncate(COPY_BYTES + 2);
            assert!(
                check_header(builder, 0, &wrong, &source).is_err(),
                "accepted missing valid header header store for {builder:#010x}"
            );
            let mut wrong = base.clone();
            wrong.push((MAILBOX + 3, spec.length));
            assert!(
                check_header(builder, 0, &wrong, &source).is_err(),
                "accepted duplicate valid header header store for {builder:#010x}"
            );
            for (index, replacement) in [
                (COPY_BYTES, (MAILBOX, spec.group + 1)),
                (COPY_BYTES, (MAILBOX, spec.group | 0x10)),
                (COPY_BYTES + 1, (MAILBOX + 1, spec.command + 1)),
                (COPY_BYTES + 1, (MAILBOX + 1, 0xaa)),
                (COPY_BYTES + 2, (MAILBOX + 3, spec.length + 1)),
                (COPY_BYTES + 2, (MAILBOX + 3, 0)),
                (COPY_BYTES + 2, (MAILBOX + 3, 16)),
            ] {
                let mut wrong = base.clone();
                replace(&mut wrong, index, replacement)?;
                assert!(
                    check_header(builder, 0, &wrong, &source).is_err(),
                    "accepted corrupted valid header store {index} for {builder:#010x}"
                );
            }
            let mut wrong = base.clone();
            wrong.swap(COPY_BYTES, COPY_BYTES + 1);
            assert!(
                check_header(builder, 0, &wrong, &source).is_err(),
                "accepted out-of-order valid header stores for {builder:#010x}"
            );
            let mut wrong = base.clone();
            replace(&mut wrong, COPY_BYTES + 2, (MAILBOX + 2, spec.length))?;
            assert!(
                check_header(builder, 0, &wrong, &source).is_err(),
                "accepted valid header length at the reserved byte for {builder:#010x}"
            );
            let mut wrong = base;
            wrong.truncate(COPY_BYTES);
            assert!(
                check_header(builder, 0, &wrong, &source).is_err(),
                "accepted valid header builder without header for {builder:#010x}"
            );
        }
        Ok(())
    }

    #[test]
    fn valid_header_builders_require_matching_band_and_source()
    -> Result<(), Box<dyn std::error::Error>> {
        let source_a = pattern(0x11);
        let source_b = pattern(0x80);
        for (builder, source, other) in [
            (0x8000_3d40, &source_a, 0x8000_3dc0),
            (0x8000_3dc0, &source_b, 0x8000_3d40),
        ] {
            let changes = changes(builder, source, 0)?;
            assert!(
                check_header(builder, 0, &changes, source).is_ok(),
                "rejected matching valid header builder {builder:#010x}"
            );
            assert!(
                check_header(other, 0, &changes, source).is_err(),
                "accepted the other band's valid header copy for {other:#010x}"
            );
            let mut wrong_source = *source;
            let last = wrong_source
                .last_mut()
                .context("missing valid header source tail")?;
            *last ^= 1;
            assert!(
                check_header(builder, 0, &changes, &wrong_source).is_err(),
                "accepted source that differs from the pre-builder snapshot for {builder:#010x}"
            );
            let short = source.get(..COPY_BYTES - 1).context("short source")?;
            assert!(
                check_header(builder, 0, &changes, short).is_err(),
                "accepted short pre-builder source for {builder:#010x}"
            );
            assert!(
                check_header(builder, 0x40, &changes, source).is_err(),
                "accepted wrong flag nibble for {builder:#010x}"
            );
        }
        Ok(())
    }

    #[test]
    fn service_check_header_accepts_valid_header_journal() -> Result<(), Box<dyn std::error::Error>>
    {
        let source = pattern(0x5a);
        for builder in [0x8000_3d40, 0x8000_3dc0] {
            let spec = lookup(builder).context("missing valid header builder")?;
            for flags in [0, 0x30, 0x04] {
                let changes = changes(builder, &source, flags)?;
                assert_eq!(
                    check_header(builder, flags, &changes, &source)?,
                    ((flags & 0xf0) | spec.group, spec.command, spec.length),
                    "service header check for {builder:#010x} flags {flags:#x}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn valid_header_builders_use_distinct_bands() -> Result<(), Box<dyn std::error::Error>> {
        let a = lookup(0x8000_3d40).context("missing band A valid header builder")?;
        let b = lookup(0x8000_3dc0).context("missing band B valid header builder")?;
        assert_ne!(a.group, b.group, "valid header builders share a group");
        let (
            CopyKind::Dstar {
                source: a_source,
                dest: a_dest,
            },
            CopyKind::Dstar {
                source: b_source,
                dest: b_dest,
            },
        ) = (a.copy, b.copy)
        else {
            return Err("valid header builders lack D-STAR copies".into());
        };
        assert_ne!(a_source, b_source, "valid header builders share a source");
        assert_ne!(a_dest, b_dest, "valid header builders share a destination");
        assert!(lookup(0x8000_3d44).is_none(), "accepted adjacent builder");
        Ok(())
    }
}
