//! Firmware-image header placed at DDR offset 0 by the linker script.
//!
//! Layout, byte-for-byte, in `linker.ld`:
//!
//! ```text
//! 0x0000 .. 0x0040 : .firmware_header.vectors        8 vectors + literals
//! 0x0040 .. 0x0100 : .firmware_header.metadata       finalization + body
//! 0x0100 .. 0x0200 : erased (`0xFF`) header padding
//! ```
//!
//! The offsets and bytes below are confirmed from the official V1.03 update
//! resources. Captured D75 Boot Program V1.01.00 confirms that stage 0
//! compares FINAL_ZZZ at `0x6020_0040` and uses the primary descriptor's
//! `load_address` and `copy_length` fields for the DDR copy/jump. Stage 0
//! does not consume CHECKBYTES, the version bytes, or the secondary descriptor;
//! the captured FLDM loader also has no reference to CHECKBYTES.
//!
//! The C-struct layouts here (`firmware_image_descriptor`,
//! `firmware_image_finalization`, and `firmware_image_version`) and the
//! ZZZ-marker string were
//! extracted directly from the bytes the official Kenwood TH-D75
//! firmware updater writes to NOR. The primary descriptor lives at NOR
//! offset `0x002000C0`, a secondary descriptor occupies `0x002000E0`,
//! the ZZZ marker is written as its own segment at `0x00200040`, and
//! V1.03's two CHECKBYTES (`B0 1D`) are stamped at `0x00200062`.
//! See acknowledgements in the top-level project README.

/// Exact D75 V1.03 FINAL_ZZZ resource. The 32 bytes were extracted from the dedicated
/// ZZZ segment the official Kenwood TH-D75 firmware updater writes
/// at NOR offset `0x00200040` (separate from the main-firmware
/// segment that occupies the surrounding bytes).
///
/// Captured D75 Boot Program V1.01.00 confirms this is the stage-0 validity
/// marker compared at `0x60200040`.
#[cfg(all(target_arch = "arm", target_os = "none"))]
pub(crate) const FINAL_ZZZ_D75: &[u8; 32] = b"ZZzo..(-_- ) EX-5210 2022-07-20\x00";

/// V1.03 CHECKBYTES as they appear on the radio after the official updater
/// has written its two-byte overlay at NOR offset `0x0020_0062`.
///
/// The official updater writes this value as a separate overlay. Captured D75
/// stage 0 does not reference CHECKBYTES; captured FLDM loader stage 1 also has
/// no code/data reference to `0x60200062` and does not validate it.
#[cfg(all(target_arch = "arm", target_os = "none"))]
pub(crate) const CHECKBYTES_D75_V103: [u8; 2] = [0xB0, 0x1D];

/// The 64-byte finalization block at image offsets `0x40..0x80`.
///
/// The official updater writes the FIRMWARE body with this whole region
/// erased, then overlays FINAL_ZZZ at `0x40..0x60` and CHECKBYTES at
/// `0x62..0x64`. This candidate embeds the expected final bytes for static
/// comparison. Recovery after an interrupted custom write is unverified.
#[cfg(all(target_arch = "arm", target_os = "none"))]
#[repr(C, packed)]
#[derive(Debug, Clone, Copy)]
pub(crate) struct Finalization {
    /// `"ZZzo..(-_- ) EX-5210 2022-07-20\0"` (see [`FINAL_ZZZ_D75`]).
    pub(crate) final_zzz: [u8; 32],
    /// Update-complete word at offset `0x60`; erased in stock V1.03.
    pub(crate) complete_word: u16,
    /// V1.03 CHECKBYTES at offset `0x62`; little-endian bytes `B0 1D`.
    pub(crate) checkword: u16,
    /// Erased remainder of the fixed-size finalization block.
    pub(crate) reserved: [u8; 28],
}

/// Stock-shaped 32-byte name + 32-byte version fields. Captured stage 0 does
/// not consume them; the loader's SETUP compares version bytes at `$SA+$VS`.
#[cfg(all(target_arch = "arm", target_os = "none"))]
#[repr(C, packed)]
#[derive(Debug, Clone, Copy)]
pub(crate) struct Version {
    /// Human-readable firmware name.
    pub(crate) name: [u8; 32],
    /// Version string, typically formatted `V-.--.---`.
    pub(crate) version: [u8; 32],
}

/// Stock V1.03 image-descriptor layout at NOR offset `0x002000C0`.
///
/// Captured D75 stage 0 reads only `load_address` and `copy_length`; the
/// source is fixed at `0x60200000`, and `flash_start_addr`, `flash_limit_addr`,
/// and `image_length` are not read by stage 0. This type preserves every
/// observed field.
#[cfg(all(target_arch = "arm", target_os = "none"))]
#[repr(C, packed)]
#[derive(Debug, Clone, Copy)]
pub(crate) struct ImageDescriptor {
    /// Observed stock image start in the CPU-visible NOR window.
    pub(crate) flash_start_addr: u32,
    /// Observed stock flash-limit field.
    pub(crate) flash_limit_addr: u32,
    /// DDR load address; stage 0 uses this as destination and entry base.
    /// For this image it is `0xC000_0000`.
    pub(crate) load_address: u32,
    /// Observed stock image-length field.
    pub(crate) image_length: u32,
    /// Copy length. Stage 0 copies this many bytes from `0x60200000` to
    /// `load_address`; stock value is `0x300000`.
    pub(crate) copy_length: u32,
    /// Reserved (typically 0xFFFFFFFF).
    pub(crate) reserved: [u32; 3],
}

/// Header body placed at DDR offset `0x80`: version then two descriptors.
///
/// Stock D75 V1.03 carries both descriptors at offsets `0xC0` and `0xE0`.
/// Captured stage 0 uses only the primary descriptor; the secondary descriptor
/// at `0xE0` has no stage 0 reference. Both stock-shaped slots are retained.
#[cfg(all(target_arch = "arm", target_os = "none"))]
#[repr(C, packed)]
#[derive(Debug, Clone, Copy)]
pub(crate) struct Body {
    /// Cosmetic version metadata.
    pub(crate) version: Version,
    /// Primary descriptor at offset `0xC0`; stage 0 uses its `load_address`
    /// and `copy_length` fields.
    pub(crate) descriptor_primary: ImageDescriptor,
    /// Secondary copy/jump descriptor at offset `0xE0`.
    pub(crate) descriptor_secondary: ImageDescriptor,
}

/// Build a NUL-terminated 32-byte metadata field with erased (`0xFF`)
/// padding, matching the official D75 header's string convention.
#[cfg(all(target_arch = "arm", target_os = "none"))]
const fn erased_c_string(source: &[u8]) -> [u8; 32] {
    assert!(source.len() < 32, "header metadata must leave room for NUL");
    let mut field = [0xFF; 32];
    let (text, tail) = field.split_at_mut(source.len());
    text.copy_from_slice(source);
    if let [terminator, ..] = tail {
        *terminator = 0;
    }
    field
}

// ───── Header metadata placed by the linker ─────────────────────────

/// Composite metadata block at image offsets `0x40..0x100`.
///
/// The finalization block occupies `0x40..0x80` and the header body
/// occupies `0x80..0x100`.
#[cfg(all(target_arch = "arm", target_os = "none"))]
#[repr(C, packed)]
#[derive(Debug, Clone, Copy)]
pub(crate) struct Header {
    /// Finalization block at offset `0x40`.
    pub(crate) finalization: Finalization,
    /// Version and descriptors at offset `0x80`.
    pub(crate) body: Body,
}

// Compile-time layout checks for the packed metadata block and its fields.
#[cfg(all(target_arch = "arm", target_os = "none"))]
const fn assert_layout(condition: bool) {
    assert!(
        condition,
        "packed header layout must match D75 image offsets"
    );
}

#[cfg(all(target_arch = "arm", target_os = "none"))]
const _: () = {
    assert_layout(size_of::<Finalization>() == 0x40);
    assert_layout(size_of::<Version>() == 0x40);
    assert_layout(size_of::<ImageDescriptor>() == 0x20);
    assert_layout(size_of::<Body>() == 0x80);
    assert_layout(size_of::<Header>() == 0xC0);
    assert_layout(core::mem::offset_of!(Header, finalization) == 0x00);
    assert_layout(core::mem::offset_of!(Header, body) == 0x40);
    assert_layout(core::mem::offset_of!(Finalization, final_zzz) == 0x00);
    assert_layout(core::mem::offset_of!(Finalization, complete_word) == 0x20);
    assert_layout(core::mem::offset_of!(Finalization, checkword) == 0x22);
    assert_layout(core::mem::offset_of!(Finalization, reserved) == 0x24);
    assert_layout(core::mem::offset_of!(Version, name) == 0x00);
    assert_layout(core::mem::offset_of!(Version, version) == 0x20);
    assert_layout(core::mem::offset_of!(ImageDescriptor, flash_start_addr) == 0x00);
    assert_layout(core::mem::offset_of!(ImageDescriptor, flash_limit_addr) == 0x04);
    assert_layout(core::mem::offset_of!(ImageDescriptor, load_address) == 0x08);
    assert_layout(core::mem::offset_of!(ImageDescriptor, image_length) == 0x0C);
    assert_layout(core::mem::offset_of!(ImageDescriptor, copy_length) == 0x10);
    assert_layout(core::mem::offset_of!(ImageDescriptor, reserved) == 0x14);
    assert_layout(core::mem::offset_of!(Body, version) == 0x00);
    assert_layout(core::mem::offset_of!(Body, descriptor_primary) == 0x40);
    assert_layout(core::mem::offset_of!(Body, descriptor_secondary) == 0x60);
};

/// Stock-shaped metadata block at image offset `0x40`.
///
/// Captured D75 stage 0 compares FINAL_ZZZ at `0x6020_0040`; a mismatch
/// selects the FLDM loader. The primary descriptor at `0xC0` supplies
/// `load_address=0xC000_0000` and `copy_length=0x300000`. The copy extends
/// beyond the linked payload.
///
/// `make audit` enforces static size and byte parity only; custom-payload
/// acceptance still needs hardware qualification.
#[cfg(all(target_arch = "arm", target_os = "none"))]
#[expect(
    unsafe_code,
    reason = "linker.ld places this packed metadata block at 0x40..0x100 immediately after __vector_table."
)]
#[unsafe(link_section = ".firmware_header.metadata")]
#[used]
static HEADER: Header = Header {
    finalization: Finalization {
        final_zzz: *FINAL_ZZZ_D75,
        complete_word: 0xFFFF,
        checkword: u16::from_le_bytes(CHECKBYTES_D75_V103),
        reserved: [0xFF; 28],
    },
    body: Body {
        version: Version {
            name: erased_c_string(b"thd75-fw dumper"),
            version: erased_c_string(b"V0.1.0"),
        },
        descriptor_primary: ImageDescriptor {
            flash_start_addr: 0x6020_0000,
            flash_limit_addr: 0x6100_0000,
            load_address: 0xC000_0000,
            image_length: 0x0050_0000,
            copy_length: 0x0030_0000,
            reserved: [0xFFFF_FFFF; 3],
        },
        descriptor_secondary: ImageDescriptor {
            flash_start_addr: 0x6020_0000,
            flash_limit_addr: 0x6060_0000,
            load_address: 0xC000_0000,
            image_length: 0x0050_0000,
            copy_length: 0x0030_0000,
            reserved: [0xFFFF_FFFF; 3],
        },
    },
};
