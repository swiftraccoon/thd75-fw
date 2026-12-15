//! Safe API over the OMAP-L138's TI-16550-compatible UART.
//!
//! The OMAP-L138 has three physical UART peripherals (`UART0`, `UART1`,
//! `UART2`) at fixed base addresses (see [`crate::omap_l138`]). These are
//! distinct from the SoC's USB controller. There is currently no evidence
//! that the TH-D75 bridges any UART to its USB-C CDC endpoints, so this
//! backend is provisional and must not be treated as USB output.
//!
//! The private `Reg32` type performs the volatile loads and stores.

#![forbid(unsafe_code)]

use crate::omap_l138::{
    UART_INPUT_CLOCK_HZ, UART0_BASE, UART1_BASE, UART2_BASE, fcr_bits, lcr_bits, lsr_bits,
    mdr_modes, pwremu_bits, uart_offsets,
};
use crate::registers::Reg32;

/// Identifies one of the OMAP-L138's three UART peripherals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UartId {
    /// UART0 at [`UART0_BASE`].
    Uart0,
    /// UART1 at [`UART1_BASE`].
    Uart1,
    /// UART2 at [`UART2_BASE`].
    Uart2,
}

impl UartId {
    /// Returns the absolute base address of this UART's register block.
    #[must_use]
    pub const fn base(self) -> usize {
        match self {
            Self::Uart0 => UART0_BASE,
            Self::Uart1 => UART1_BASE,
            Self::Uart2 => UART2_BASE,
        }
    }
}

/// Selectable line baud rates.
///
/// The OMAP-L138 UART derives its bit clock by dividing
/// [`UART_INPUT_CLOCK_HZ`] by `16 × baud`; not all rates are exactly
/// representable. [`BaudRate::actual`] estimates the rate assuming the
/// provisional input clock.
///
/// ```
/// use dumper_omap::uart::BaudRate;
/// let baud = BaudRate::B115200;
/// assert_eq!(baud.divisor(), 81);
/// assert_eq!(baud.actual(), 115_740);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BaudRate {
    /// 9,600 bps.
    B9600,
    /// 57,600 bps.
    B57600,
    /// 115,200 bps, the compile-time dumper default.
    B115200,
    /// 921,600 bps.
    B921600,
    /// 1,500,000 bps.
    B1500000,
    /// Nonzero custom rate in bits per second.
    Custom(core::num::NonZeroU32),
}

impl BaudRate {
    /// Returns the nominal bit rate in bits per second.
    #[must_use]
    pub const fn rate(self) -> u32 {
        match self {
            Self::B9600 => 9_600,
            Self::B57600 => 57_600,
            Self::B115200 => 115_200,
            Self::B921600 => 921_600,
            Self::B1500000 => 1_500_000,
            Self::Custom(r) => r.get(),
        }
    }

    /// Computes the baud-rate divisor for the OMAP-L138 UART.
    ///
    /// `divisor = input_clock / (16 × baud)`, clamped to `[1, 0xFFFF]`.
    /// Divide by 16 first so a large custom rate cannot overflow the
    /// denominator. Both divisions truncate toward zero.
    #[must_use]
    pub const fn divisor(self) -> u32 {
        let target = self.rate();
        let raw = (UART_INPUT_CLOCK_HZ / 16) / target;
        if raw == 0 {
            1
        } else if raw > 0xFFFF {
            0xFFFF
        } else {
            raw
        }
    }

    /// Calculated bits per second using the assumed [`UART_INPUT_CLOCK_HZ`].
    #[must_use]
    pub const fn actual(self) -> u32 {
        let div = self.divisor();
        UART_INPUT_CLOCK_HZ / (16 * div)
    }
}

/// A configured UART, ready to transmit.
///
/// [`Uart::init`] assumes the peripheral is already powered, clocked and
/// mapped. Copies of the handle share the same physical registers.
#[derive(Debug, Clone, Copy)]
pub struct Uart {
    base: usize,
}

impl Uart {
    /// Initialize the given UART with 8-N-1 framing at `baud` and
    /// return a handle ready for transmission.
    ///
    /// 1. Release TX and RX from reset and let them keep running when
    ///    a debugger halts the core ([`uart_offsets::PWREMU_MGMT`]).
    /// 2. Set the mode to plain UART (no IrDA / CIR) via
    ///    [`uart_offsets::MDR`].
    /// 3. Set DLAB, write the divisor to DLL/DLH, clear DLAB and set
    ///    the line-control register to 8-N-1.
    /// 4. Enable and clear both FIFOs.
    #[must_use]
    pub fn init(id: UartId, baud: BaudRate) -> Self {
        let base = id.base();

        // (1) Release both resets and allow free running.
        Reg32::new(base + uart_offsets::PWREMU_MGMT)
            .write(pwremu_bits::UTRST | pwremu_bits::URRST | pwremu_bits::FREE);

        // (2) UART mode (vs IrDA / CIR).
        Reg32::new(base + uart_offsets::MDR).write(mdr_modes::UART);

        // (3) Set DLAB to load the divisor.
        Reg32::new(base + uart_offsets::LCR).write(lcr_bits::DLAB);
        let div = baud.divisor();
        Reg32::new(base + uart_offsets::THR_RBR_DLL).write(div & 0x00FF);
        Reg32::new(base + uart_offsets::IER_DLH).write(div >> 8);

        // Clear DLAB, set 8-N-1.
        Reg32::new(base + uart_offsets::LCR)
            .write(lcr_bits::WLS_8 | lcr_bits::STB_ONE | lcr_bits::PEN_DISABLED);

        // (4) Enable + clear both FIFOs.
        Reg32::new(base + uart_offsets::IIR_FCR)
            .write(fcr_bits::FIFOEN | fcr_bits::RXCLR | fcr_bits::TXCLR);

        Self { base }
    }

    /// Block until the transmit holding register can accept a byte,
    /// then write one byte.
    ///
    /// Polls [`uart_offsets::LSR`] for [`lsr_bits::THRE`] without a timeout.
    /// A stalled UART can block indefinitely.
    pub fn write_byte(self, byte: u8) {
        let lsr = Reg32::new(self.base + uart_offsets::LSR);
        let thr = Reg32::new(self.base + uart_offsets::THR_RBR_DLL);
        while (lsr.read() & lsr_bits::THRE) == 0 {}
        thr.write(u32::from(byte));
    }

    /// Queue each byte in order, waiting without a timeout for space.
    /// Call [`Self::flush`] to wait for the last byte to leave the UART.
    pub fn write_all(self, data: &[u8]) {
        for &byte in data {
            self.write_byte(byte);
        }
    }

    /// Block until the transmitter is completely idle (both the
    /// holding register and the shift register are empty).
    ///
    /// Waits without a timeout. Completion only describes the transmitter.
    pub fn flush(self) {
        let lsr = Reg32::new(self.base + uart_offsets::LSR);
        let both_empty = lsr_bits::THRE | lsr_bits::TEMT;
        while (lsr.read() & both_empty) != both_empty {}
    }
}

#[cfg(test)]
mod tests {
    use super::BaudRate;
    use core::num::NonZeroU32;

    #[test]
    fn custom_divisors_saturate_at_the_register_limits() {
        assert_eq!(BaudRate::Custom(NonZeroU32::MIN).divisor(), 0xffff);
        assert_eq!(BaudRate::Custom(NonZeroU32::MAX).divisor(), 1);
        assert_eq!(BaudRate::B115200.divisor(), 81);
    }
}
