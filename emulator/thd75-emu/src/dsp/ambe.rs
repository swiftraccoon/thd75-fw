// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Layout constants for the AMBE resource window and its DSP image footer.
//!
//! The V1.03 updater omits the 192 KiB NOR region at `0x60700000`, so stock
//! startup models it as erased. The ARM copies the resource from DDR at
//! [`RESOURCE_BASE`] into DSP DDR, where the DSP compares the 32-byte footer
//! at [`FOOTER`] with identity and version bytes in its own image at
//! [`IMAGE_BASE`].

/// ARM DDR base address of the 192 KiB AMBE resource window.
pub(crate) const RESOURCE_BASE: u32 = 0xc3b0_0000;
/// ARM DDR address one byte past the AMBE resource window.
pub(crate) const RESOURCE_END: u32 = 0xc3b3_0000;
/// Byte length of the AMBE resource window.
pub(crate) const RESOURCE_SIZE: usize = 0x30000;
/// Byte length of the AMBE payload copied to DSP DDR.
pub(crate) const PAYLOAD_SIZE: usize = 0x28000;
/// Byte length of the AMBE payload as a 32-bit guest length.
#[cfg(test)]
pub(crate) const PAYLOAD_BYTES: u32 = 0x28000;
/// Byte offset of the 32-byte footer from [`RESOURCE_BASE`].
pub(crate) const FOOTER: usize = 0x2ffe0;
/// ARM DDR address of the 32-byte footer.
pub(crate) const FOOTER_ADDRESS: u32 = 0xc3b2_ffe0;
/// DSP image base address for [`IDENTITY`] and [`VERSION`].
pub(crate) const IMAGE_BASE: u32 = 0x1180_0000;
/// Byte offset from [`IMAGE_BASE`] of the 16-byte identity.
pub(crate) const IDENTITY: usize = 0x3d418;
/// Byte offset from [`IMAGE_BASE`] of the 16-byte version.
pub(crate) const VERSION: usize = 0x3d428;

/// Erased 192 KiB window used by tests that exercise the absent resource.
#[cfg(test)]
pub(crate) fn erased() -> Vec<u8> {
    vec![0xff; RESOURCE_SIZE]
}
