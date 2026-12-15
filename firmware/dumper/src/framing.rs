//! The UART stream starts with a 12-byte header. The four-byte ASCII
//! marker precedes the absolute CPU address and payload length in bytes.
//! Both integers are little-endian. The header contains no checksum.

#![forbid(unsafe_code)]

/// Magic prefix of every dump stream.
pub(crate) const MAGIC: [u8; 4] = *b"D75D";

/// Total wire length of the header.
pub(crate) const HEADER_LEN: usize = MAGIC.len() + 4 + 4;

/// Encode the resolved region before transmitting any payload bytes.
#[must_use]
pub(crate) const fn build_header(base_addr: u32, length: u32) -> [u8; HEADER_LEN] {
    let base = base_addr.to_le_bytes();
    let len = length.to_le_bytes();
    [
        MAGIC[0], MAGIC[1], MAGIC[2], MAGIC[3], base[0], base[1], base[2], base[3], len[0], len[1],
        len[2], len[3],
    ]
}
