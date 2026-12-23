//! Volatile word access shared by the UART and NOR drivers.
//!
//! Keep raw addresses private to this crate. The drivers derive word-aligned
//! addresses from the OMAP memory map. The CPU must have access to these
//! devices before a load or store can complete without a bus fault.

use crate::nor::{is_nor_address, nor_word_address};
use crate::omap_l138::NOR_WINDOW_BASE;
use crate::uart::{UartId, UartOffset};

const NOR_START: usize = NOR_WINDOW_BASE as usize;

/// A word-aligned register or NOR address chosen by a driver.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Reg32 {
    address: usize,
}

impl Reg32 {
    const fn new(address: usize) -> Self {
        Self { address }
    }

    /// Read one word, including any device-defined read side effects.
    #[must_use]
    #[expect(unsafe_code, reason = "MMIO loads require a volatile pointer read.")]
    fn read(self) -> u32 {
        // SAFETY: `NorWord` clamps and aligns NOR words, and `UartRegister`
        // derives fixed aligned UART register addresses inside the mapped
        // windows. Both regions are outside Rust allocations and supply a
        // complete u32.
        unsafe { core::ptr::read_volatile(self.address as *const u32) }
    }

    /// Issue a single peripheral store.
    #[expect(unsafe_code, reason = "MMIO stores require a volatile pointer write.")]
    fn write(self, value: u32) {
        assert!(!is_nor_address(self.address), "attempted MMIO write to NOR");

        // SAFETY: Only `UartRegister` exposes `write`, and its constructor
        // derives fixed aligned UART register addresses inside the mapped
        // peripheral window outside Rust allocations. The device consumes
        // the value directly.
        unsafe { core::ptr::write_volatile(self.address as *mut u32, value) }
    }
}

/// A read-only, word-aligned address inside the EMIFA NOR window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct NorWord {
    word: Reg32,
}

impl NorWord {
    /// Clamps `address` into the NOR window and aligns it down to a word.
    #[must_use]
    pub(super) const fn new(address: usize) -> Self {
        Self {
            word: Reg32::new(nor_word_address(address)),
        }
    }

    /// Read one word, including any device-defined read side effects.
    #[must_use]
    pub(super) fn read(self) -> u32 {
        self.word.read()
    }
}

/// A fixed UART register address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct UartRegister {
    register: Reg32,
}

impl UartRegister {
    /// Derives a fixed UART register address from an id and offset.
    #[must_use]
    pub(super) const fn new(id: UartId, offset: UartOffset) -> Self {
        Self {
            register: Reg32::new(id.base() + offset.offset()),
        }
    }

    /// Read one register, including any device-defined read side effects.
    #[must_use]
    pub(super) fn read(self) -> u32 {
        self.register.read()
    }

    /// Issue a single peripheral store. Only UART registers expose writes.
    pub(super) fn write(self, value: u32) {
        self.register.write(value);
    }
}

// UART register addresses stay below the NOR window, so `UartRegister`
// writes cannot reach NOR.
const _: () = {
    let max_offset = UartOffset::PwremuMgmt.offset();
    assert!(
        UartOffset::ThrRbrDll.offset() <= max_offset,
        "UART offsets must not exceed PwremuMgmt"
    );
    assert!(
        UartOffset::IerDlh.offset() <= max_offset,
        "UART offsets must not exceed PwremuMgmt"
    );
    assert!(
        UartOffset::IirFcr.offset() <= max_offset,
        "UART offsets must not exceed PwremuMgmt"
    );
    assert!(
        UartOffset::Lcr.offset() <= max_offset,
        "UART offsets must not exceed PwremuMgmt"
    );
    assert!(
        UartOffset::Lsr.offset() <= max_offset,
        "UART offsets must not exceed PwremuMgmt"
    );
    assert!(
        UartOffset::Mdr.offset() <= max_offset,
        "UART offsets must not exceed PwremuMgmt"
    );
    assert!(
        UartId::Uart0.base() + max_offset < NOR_START,
        "UART0 registers must stay below the NOR window"
    );
    assert!(
        UartId::Uart1.base() + max_offset < NOR_START,
        "UART1 registers must stay below the NOR window"
    );
    assert!(
        UartId::Uart2.base() + max_offset < NOR_START,
        "UART2 registers must stay below the NOR window"
    );
};
