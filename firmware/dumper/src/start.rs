//! ARM9 reset entry and exception vectors for the TH-D75.
//!
//! Captured stage 0 transfers control to the reset slot of `__vector_table`
//! at the start of the loaded image. That slot loads the address of `_reset`.
//! The following sequence adapts the TH-D74 startup in `OpenWood`
//! (`firmware/lib/startup.S`, `cpu.c` and `vectors.S`).
//!
//! 1. Reserve 1 KiB below `__stack_top` for each of five exception modes.
//! 2. Enter privileged System mode with the remaining stack and IRQ/FIQ masked.
//! 3. Clear the linker-defined `.bss` range before using Rust statics.
//! 4. Copy the 64-byte vector table to local RAM at `0xFFFF_0000`.
//! 5. Select high vectors and disable the MMU and both caches.
//! 6. Call `kmain`, which never returns.
//!
//! The first TH-D75 attempt produced no USB enumeration. No trace establishes
//! whether control reached this code. The vector loops provide distinct
//! addresses for inspecting a fault if a debugger is available.

// Rust ignores lint attributes on the macro invocation. Keep this module
// limited to the startup assembly so the exception has the same scope.
#![cfg_attr(
    all(target_arch = "arm", target_os = "none"),
    expect(
        unsafe_code,
        reason = "ARM startup assembly initializes banked stacks and clears the linker-defined BSS before entering Rust."
    )
)]
#[cfg(all(target_arch = "arm", target_os = "none"))]
core::arch::global_asm!(
    r#"
    .section .firmware_header.vectors, "ax"
    .arm

    /* Captured D75 stage 0 copies the image to DDR and branches to
       load_address, which is offset 0 of the loaded image; this is the
       reset-vector slot. Explicit labels make the literal-pool placement
       deterministic and match OpenWood's D74 vectors.S. */
    .global __vector_table
    .type __vector_table, %object
__vector_table:
    ldr pc, reset_handler
    ldr pc, undefined_instruction_handler
    ldr pc, software_interrupt_handler
    ldr pc, prefetch_abort_handler
    ldr pc, data_abort_handler
    ldr pc, reserved_vector_handler
    ldr pc, irq_handler
    ldr pc, fiq_handler

reset_handler:                  .word _reset
undefined_instruction_handler:  .word _undef_loop
software_interrupt_handler:     .word _swi_loop
prefetch_abort_handler:         .word _pabt_loop
data_abort_handler:             .word _dabt_loop
reserved_vector_handler:        .word _resv_loop
irq_handler:                    .word _irq_loop
fiq_handler:                    .word _fiq_loop

    .size __vector_table, . - __vector_table
    .section .text._reset, "ax"
    .arm
    .global _reset

_reset:
    /* Each banked stack grows down by up to 0x400 bytes. The final
       value of r0 becomes the initial System mode stack pointer. */
    ldr     r0, =__stack_top

    /* UNDEFINED mode (CPSR.M = 0x1B), interrupts masked. */
    msr     cpsr_c, #0xDB           /* mode=0x1B | I=1 | F=1 */
    mov     sp, r0
    sub     r0, r0, #0x400

    /* ABORT mode (CPSR.M = 0x17), interrupts masked. */
    msr     cpsr_c, #0xD7
    mov     sp, r0
    sub     r0, r0, #0x400

    /* FIQ mode (CPSR.M = 0x11), interrupts masked. */
    msr     cpsr_c, #0xD1
    mov     sp, r0
    sub     r0, r0, #0x400

    /* IRQ mode (CPSR.M = 0x12), interrupts masked. */
    msr     cpsr_c, #0xD2
    mov     sp, r0
    sub     r0, r0, #0x400

    /* SUPERVISOR mode (CPSR.M = 0x13), interrupts masked. */
    msr     cpsr_c, #0xD3
    mov     sp, r0
    sub     r0, r0, #0x400

    /* SYSTEM mode (CPSR.M = 0x1F), interrupts masked.
       Firmware runs in SYSTEM mode using the remaining stack. */
    msr     cpsr_c, #0xDF
    mov     sp, r0

    /* Zero .bss. */
    ldr     r0, =__bss_start
    ldr     r1, =__bss_end
    mov     r2, #0
1:  cmp     r0, r1
    strlo   r2, [r0], #4
    blo     1b

    /* Copy our vector table (64 bytes) from the loaded image's
       offset 0 to LOCAL_RAM at 0xFFFF_0000. ARM9 high-vector mode
       will fetch exception vectors from there after the following
       CP15 update. Copy first so we never select an uninitialized
       high-vector table; this matches OpenWood's D74 ordering. */
    ldr     r0, =__vector_table         /* source = DDR + 0 */
    ldr     r1, =0xFFFF0000              /* destination = LOCAL_RAM */
    mov     r2, #16                       /* 16 words = 64 bytes */
2:  ldr     r3, [r0], #4
    str     r3, [r1], #4
    subs    r2, r2, #1
    bne     2b

    /* Disable MMU + D-cache + I-cache, then select the now-populated
       high-vector table (CP15 control bit 13). IRQ/FIQ remain masked,
       so only a synchronous exception can observe this transition. */
    mrc     p15, 0, r0, c1, c0, 0       /* r0 = CP15 control */
    bic     r0, r0, #0x0001              /* clear MMU enable (bit 0) */
    bic     r0, r0, #0x0004              /* clear D-cache enable (bit 2) */
    bic     r0, r0, #0x1000              /* clear I-cache enable (bit 12) */
    orr     r0, r0, #0x2000              /* set HIGH_EXCEPTION_VECTORS (bit 13) */
    mcr     p15, 0, r0, c1, c0, 0       /* write back */

    /* Hand off to Rust. kmain() -> ! so it never returns. */
    bl      {kmain}

3:  b       3b

    /* Each exception spins at a distinct address so the PC identifies it. */
    .global _undef_loop
    .global _swi_loop
    .global _pabt_loop
    .global _dabt_loop
    .global _resv_loop
    .global _irq_loop
    .global _fiq_loop
_undef_loop: b _undef_loop
_swi_loop:   b _swi_loop
_pabt_loop:  b _pabt_loop
_dabt_loop:  b _dabt_loop
_resv_loop:  b _resv_loop
_irq_loop:   b _irq_loop
_fiq_loop:   b _fiq_loop
    "#,
    kmain = sym crate::kmain,
);
