//! Safe API over the OMAP-L138's TI-16550-compatible UART.
//!
//! The OMAP-L138 has three physical UART peripherals (`UART0`, `UART1`,
//! `UART2`) at fixed base addresses (see [`crate::omap_l138`]). These are
//! distinct from the SoC's USB controller. There is currently no evidence
//! that the TH-D75 bridges any UART to its USB-C CDC endpoints, so this
//! backend is provisional and must not be treated as USB output.
//!
//! The private `registers` module performs the volatile loads and stores.

#![forbid(unsafe_code)]

#[cfg(any(all(target_arch = "arm", target_os = "none"), test))]
use crate::omap_l138::uart_offsets;
use crate::omap_l138::{UART_INPUT_CLOCK_HZ, UART0_BASE, UART1_BASE, UART2_BASE};
#[cfg(all(target_arch = "arm", target_os = "none"))]
use crate::omap_l138::{fcr_bits, lcr_bits, lsr_bits, mdr_modes, pwremu_bits};
#[cfg(all(target_arch = "arm", target_os = "none"))]
use crate::registers::UartRegister;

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

/// Fixed OMAP-L138 UART register offsets used by the driver.
#[cfg(any(all(target_arch = "arm", target_os = "none"), test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UartOffset {
    /// Transmit Holding / Receive Buffer / Divisor Latch Low.
    ThrRbrDll,
    /// Interrupt Enable / Divisor Latch High.
    IerDlh,
    /// Interrupt Identification (read) / FIFO Control (write).
    IirFcr,
    /// Line Control Register.
    Lcr,
    /// Line Status Register.
    Lsr,
    /// Mode Definition Register.
    Mdr,
    /// Power and Emulation Management.
    PwremuMgmt,
}

#[cfg(any(all(target_arch = "arm", target_os = "none"), test))]
impl UartOffset {
    /// Returns the register byte offset from a UART base address.
    #[must_use]
    pub(crate) const fn offset(self) -> usize {
        match self {
            Self::ThrRbrDll => uart_offsets::THR_RBR_DLL,
            Self::IerDlh => uart_offsets::IER_DLH,
            Self::IirFcr => uart_offsets::IIR_FCR,
            Self::Lcr => uart_offsets::LCR,
            Self::Lsr => uart_offsets::LSR,
            Self::Mdr => uart_offsets::MDR,
            Self::PwremuMgmt => uart_offsets::PWREMU_MGMT,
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
#[cfg(all(target_arch = "arm", target_os = "none"))]
#[derive(Debug, Clone, Copy)]
pub struct Uart {
    id: UartId,
}

#[cfg(all(target_arch = "arm", target_os = "none"))]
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
        // (1) Release both resets and allow free running.
        UartRegister::new(id, UartOffset::PwremuMgmt)
            .write(pwremu_bits::UTRST | pwremu_bits::URRST | pwremu_bits::FREE);

        // (2) UART mode (vs IrDA / CIR).
        UartRegister::new(id, UartOffset::Mdr).write(mdr_modes::UART);

        // (3) Set DLAB to load the divisor.
        UartRegister::new(id, UartOffset::Lcr).write(lcr_bits::DLAB);
        let div = baud.divisor();
        UartRegister::new(id, UartOffset::ThrRbrDll).write(div & 0x00FF);
        UartRegister::new(id, UartOffset::IerDlh).write(div >> 8);

        // Clear DLAB, set 8-N-1.
        UartRegister::new(id, UartOffset::Lcr)
            .write(lcr_bits::WLS_8 | lcr_bits::STB_ONE | lcr_bits::PEN_DISABLED);

        // (4) Enable + clear both FIFOs.
        UartRegister::new(id, UartOffset::IirFcr)
            .write(fcr_bits::FIFOEN | fcr_bits::RXCLR | fcr_bits::TXCLR);

        Self { id }
    }

    /// Block until the transmit holding register can accept a byte,
    /// then write one byte.
    ///
    /// Polls [`uart_offsets::LSR`] for [`lsr_bits::THRE`] without a timeout.
    /// A stalled UART can block indefinitely.
    pub fn write_byte(self, byte: u8) {
        let lsr = UartRegister::new(self.id, UartOffset::Lsr);
        let thr = UartRegister::new(self.id, UartOffset::ThrRbrDll);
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
        let lsr = UartRegister::new(self.id, UartOffset::Lsr);
        let both_empty = lsr_bits::THRE | lsr_bits::TEMT;
        while (lsr.read() & both_empty) != both_empty {}
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::{BaudRate, UartId, UartOffset};
    use crate::omap_l138::{NOR_WINDOW_BASE, UART0_BASE, UART1_BASE, UART2_BASE, uart_offsets};
    use core::num::NonZeroU32;
    use std::boxed::Box;

    #[test]
    fn custom_divisors_saturate_at_the_register_limits() -> Result<(), Box<dyn std::error::Error>> {
        let minimum = NonZeroU32::new(1).ok_or("one is nonzero")?;
        let maximum = NonZeroU32::new(u32::MAX).ok_or("u32::MAX is nonzero")?;
        assert_eq!(BaudRate::Custom(minimum).divisor(), 0xffff);
        assert_eq!(BaudRate::Custom(maximum).divisor(), 1);
        assert_eq!(BaudRate::B115200.divisor(), 81);
        Ok(())
    }

    #[test]
    fn fixed_uart_offsets_stay_below_nor_window() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(UartOffset::ThrRbrDll.offset(), uart_offsets::THR_RBR_DLL);
        assert_eq!(UartOffset::IerDlh.offset(), uart_offsets::IER_DLH);
        assert_eq!(UartOffset::IirFcr.offset(), uart_offsets::IIR_FCR);
        assert_eq!(UartOffset::Lcr.offset(), uart_offsets::LCR);
        assert_eq!(UartOffset::Lsr.offset(), uart_offsets::LSR);
        assert_eq!(UartOffset::Mdr.offset(), uart_offsets::MDR);
        assert_eq!(UartOffset::PwremuMgmt.offset(), uart_offsets::PWREMU_MGMT);
        let max_offset = UartOffset::PwremuMgmt.offset();
        for offset in [
            UartOffset::ThrRbrDll,
            UartOffset::IerDlh,
            UartOffset::IirFcr,
            UartOffset::Lcr,
            UartOffset::Lsr,
            UartOffset::Mdr,
            UartOffset::PwremuMgmt,
        ] {
            assert!(offset.offset() <= max_offset);
        }
        let nor_start = usize::try_from(NOR_WINDOW_BASE)?;
        for (id, base) in [
            (UartId::Uart0, UART0_BASE),
            (UartId::Uart1, UART1_BASE),
            (UartId::Uart2, UART2_BASE),
        ] {
            assert_eq!(id.base(), base);
            let address = base
                .checked_add(max_offset)
                .ok_or("UART register address overflow")?;
            assert!(address < nor_start);
        }
        Ok(())
    }
}
