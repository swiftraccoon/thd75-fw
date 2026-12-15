//! Volatile word access shared by the UART and NOR drivers.
//!
//! Keep raw addresses private to this crate. The drivers derive word-aligned
//! addresses from the OMAP memory map. The CPU must have access to these
//! devices before a load or store can complete without a bus fault.

use crate::omap_l138::{NOR_WINDOW_BASE, NOR_WINDOW_LEN};

/// A word-aligned register or NOR address chosen by a driver.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Reg32 {
    address: usize,
}

impl Reg32 {
    /// Construct a handle for a mapped peripheral or a clamped NOR address.
    ///
    /// # Panics
    ///
    /// Panics in debug builds if the address is misaligned.
    #[must_use]
    pub(super) const fn new(address: usize) -> Self {
        debug_assert!(address.is_multiple_of(4), "unaligned MMIO address");
        Self { address }
    }

    /// Read one word, including any device-defined read side effects.
    #[must_use]
    #[expect(unsafe_code, reason = "MMIO loads require a volatile pointer read.")]
    pub(super) fn read(self) -> u32 {
        // SAFETY: UART offsets are aligned constants. NOR reads clamp to
        // the mapped window and round down to a word boundary. Both regions
        // are outside Rust allocations and supply a complete u32.
        unsafe { core::ptr::read_volatile(self.address as *const u32) }
    }

    /// Issue a single peripheral store.
    ///
    /// # Panics
    ///
    /// Rejects the entire NOR window before attempting a write in all builds.
    #[expect(unsafe_code, reason = "MMIO stores require a volatile pointer write.")]
    pub(super) fn write(self, value: u32) {
        let nor = NOR_WINDOW_BASE as usize..(NOR_WINDOW_BASE + NOR_WINDOW_LEN) as usize;
        assert!(!nor.contains(&self.address), "attempted MMIO write to NOR");

        // SAFETY: Only the UART driver writes registers. Its fixed offsets
        // select aligned, writable words in the mapped peripheral window
        // outside Rust allocations. The device consumes the value directly.
        unsafe { core::ptr::write_volatile(self.address as *mut u32, value) }
    }
}
