//! OMAP-L138 SoC register definitions and safe MMIO wrappers for the
//! TH-D75 firmware payloads.
//!
//! The private `registers` module confines volatile access to aligned
//! peripheral and NOR words. Its callers supply addresses from the OMAP
//! memory map. Only pure calculations and compile-only examples are
//! suitable for the host test runner.
//!
//! # Modules
//!
//! * `registers` implements the crate-private MMIO boundary.
//! * [`omap_l138`] defines addresses and bit positions from the
//!   OMAP-L138 Technical Reference Manual (TI SPRUH77).
//! * [`uart`] configures the 16550-style [`uart::Uart`] by
//!   [`uart::BaudRate`] and [`uart::UartId`].
//! * [`nor`] reads the EMIFA NOR window by [byte](nor::read_byte)
//!   or [word](nor::read_word).
//!
//! # Hardware assumptions
//!
//! The target must provide readable NOR and mapped, clocked peripherals
//! before any register access. The internal volatile operations assume
//! the selected address permits a word access without a bus fault.
//!
//! * Every crate-internal `Reg32` construction passes the absolute
//!   address of a 32-bit memory-mapped peripheral register inside the
//!   SoC's peripheral window (`0x01C0_0000..0x01F0_0000`) or the EMIFA
//!   NOR window (`0x6000_0000..0x6200_0000`). All callers within this
//!   crate use named constants from [`omap_l138`].
//! * Word alignment is checked in debug builds at construction.

#![no_std]
#![deny(unsafe_code)]

pub mod nor;
pub mod omap_l138;
mod registers;
pub mod uart;
