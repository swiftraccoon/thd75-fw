//! TH-D75 NOR-flash dumper payload.
//!
//! # What this is
//!
//! A bare-metal ARM candidate intended to replace the main-firmware slot,
//! run from DDR (`0xC000_0000`), and stream a chosen slice of the radio's
//! 32 MiB NOR flash out a transport. Whether the captured stage-0 contract
//! accepts this stock-shaped custom payload remains unproven on hardware.
//! The retained implementation still writes physical UART0 and therefore
//! cannot be captured over the TH-D75 USB-C connector.
//!
//! **Do not flash this build.** The service manual shows UART0 connects the
//! main MPU to the sub MPU; USB-C D+/D- connect directly to the OMAP USB0
//! controller. A native USB backend is required for the allowed capture path.
//!
//! # Boot contract
//!
//! Captured D75 Boot Program V1.01.00 confirms the stage-0 contract encoded
//! here:
//!
//! 1. Compares the exact `final_zzz` 32-byte string at CPU address
//!    `0x6020_0040` (image offset `0x40`, see [`mod@crate::header`]).
//!    A mismatch selects the FLDM loader instead.
//! 2. Reads `load_address` (`0xC000_0000`) and `copy_length` (3 MiB)
//!    at image offsets `0xC8` and `0xD0` in the primary descriptor.
//!    The linker computes the candidate's file size independently.
//! 3. Copies `copy_length` bytes from `0x6020_0000` to DDR, then branches
//!    to `load_address`, the reset vector slot in `start::__vector_table`,
//!    which branches to `_reset` in [`mod@crate::start`].
//!
//! `_reset` initializes the stack pointer, zeros `.bss`, and calls
//! [`kmain`].
//!
//! # Safety
//!
//! The application denies unsafe code with local exceptions for reset
//! assembly in [`crate::start`], static placement in [`crate::header`]
//! and the C entry symbol [`kmain`]. The Rust streaming loop accesses
//! registers through the safe API of `dumper-omap`.
//!
//! # Restoring the radio
//!
//! Flashing this payload would overwrite the main firmware. The intended
//! recovery is to re-flash official V1.03 via `thd75-flash`, but recovery from
//! an accepted arbitrary candidate has not yet been demonstrated on a D75.
//! Do not rely on that recovery path until the flasher and candidate boot
//! contract have passed their remaining hardware gates.

#![cfg_attr(not(test), no_std, no_main)]
#![deny(unsafe_code)]

mod dump;
mod framing;
#[cfg(not(test))]
mod header;
#[cfg(not(test))]
mod start;

#[cfg(not(test))]
use core::panic::PanicInfo;

#[cfg(not(test))]
use dumper_omap::uart::{BaudRate, Uart, UartId};

use crate::dump::DumpRegion;

/// Default to the first 2 MiB, omitted from the stock updater.
pub(crate) const REGION: DumpRegion = DumpRegion::LowNorCandidate;

/// Nominal bit rate for the experimental physical UART backend.
#[cfg(not(test))]
pub(crate) const BAUD: BaudRate = BaudRate::B115200;

/// Rust entry point. Called from `_reset` (see [`crate::start`]).
///
/// The `#[unsafe(no_mangle)]` attribute is required by Rust 2024 to
/// export the function with a stable C-ABI symbol so the asm in
/// `start.rs` can `bl kmain`. The function body is safe Rust; the
/// `unsafe` is *only* the attribute marker the edition mandates.
#[cfg(not(test))]
#[expect(
    unsafe_code,
    reason = "Rust 2024 requires `#[unsafe(no_mangle)]` to export a \
              C-ABI symbol for the asm reset handler to call. The \
              function body itself is fully safe."
)]
#[unsafe(no_mangle)]
extern "C" fn kmain() -> ! {
    // Legacy compile-only backend. UART0 is the documented main-MPU ↔
    // sub-MPU link, not a USB-C bridge. Its inherited PSC/pinmux/clock
    // assumptions are unverified and this call must be replaced by the
    // native USB backend before another hardware attempt.
    //
    // Region + baud chosen for the smallest useful first dump:
    // 2 MiB at 115200 ≈ 3 min. This is the low-NOR area omitted from
    // stock update images and is the captured D75 boot/loader area; the Boot
    // Program slot and FLDM loader slot boundaries are established.
    let uart = Uart::init(UartId::Uart0, BAUD);
    dump::drive(uart, REGION);
}

/// Stop without adding diagnostic text to a partial binary stream.
#[cfg(not(test))]
#[panic_handler]
fn panic(_info: &PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
