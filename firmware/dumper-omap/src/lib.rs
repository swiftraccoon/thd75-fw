//! OMAP-L138 SoC register definitions and safe MMIO wrappers for the
//! TH-D75 firmware payloads.
//!
//! The private `registers` module confines volatile access to aligned
//! NOR words and fixed UART registers on bare-metal ARM targets. Its
//! callers use addresses from the OMAP memory map. Host builds expose
//! pure calculations and compile-only examples.
//!
//! # Modules
//!
//! * `registers` implements the crate-private MMIO boundary.
//! * [`omap_l138`] defines addresses and bit positions from the
//!   OMAP-L138 Technical Reference Manual (TI SPRUH77).
//! * [`uart`] configures the 16550-style UART on bare-metal ARM targets
//!   by [`uart::BaudRate`] and [`uart::UartId`].
//! * [`nor`] reads the EMIFA NOR window by byte or word.
//!
//! # Hardware assumptions
//!
//! The target must provide readable NOR and mapped, clocked peripherals
//! before any register access. The internal volatile operations assume
//! the selected address permits a word access without a bus fault.
//!
//! * `NorWord` clamps and aligns every NOR access inside the EMIFA
//!   window (`0x6000_0000..0x6200_0000`).
//! * `UartRegister` derives fixed aligned UART register addresses from
//!   [`uart::UartId`] and typed offsets inside the peripheral window
//!   (`0x01C0_0000..0x01F0_0000`).

#![no_std]
#![deny(unsafe_code)]

pub mod nor;
pub mod omap_l138;
#[cfg(all(target_arch = "arm", target_os = "none"))]
mod registers;
pub mod uart;
