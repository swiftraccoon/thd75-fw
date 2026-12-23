/*
 * Shared linker script for the TH-D75 firmware payloads (dumper, etc.).
 *
 * Candidate TH-D75 image layout. The byte offsets and stock descriptor
 * values are confirmed from the official V1.03 update resources. Captured
 * D75 Boot Program V1.01.00 confirms stage 0 compares FINAL_ZZZ at
 * `0x60200040`, copies `copy_length` bytes from `0x60200000` to
 * `load_address` (`0xC0000000`), and branches there.
 *
 * The primary descriptor begins at NOR offset `0x002000C0`. Stage 0
 * reads the load address at image offset `0xC8` and the copy length
 * at `0xD0`. The slot size below bounds the file supplied to the updater.
 */

/* Match the captured D75 stage-0 copy/jump contract. Making the ELF agree
 * lets static tooling catch internal drift; custom-payload acceptance still
 * needs hardware qualification. */
ENTRY(__vector_table)

MEMORY
{
    /* NOR flash main-firmware slot. We don't actually link into FLASH.
     * Recording the slot here lets tools cross-reference the candidate
     * source location; captured stage 0 copies the main slot to DDR. */
    FLASH (rx)  : ORIGIN = 0x60200000, LENGTH = 0x00280000  /* exact stock V1.03 main envelope */
    DDR   (rwx) : ORIGIN = 0xC0000000, LENGTH = 0x04000000  /* 64 MiB */
}

SECTIONS
{
    . = ORIGIN(DDR);
    __ddr_start = ORIGIN(DDR);
    __ddr_end = ORIGIN(DDR) + LENGTH(DDR);

    /* The firmware header MUST be at the start of the image:
     *   0x00 .. 0x40 : 8 ARM vector loads followed by 8 handler addresses
     *   0x40 .. 0x80 : ZZZ marker (firmware_image_finalization)
     *   0x80 .. 0x100: version + primary and secondary descriptors
     *   0x100.. 0x200: erased padding; stock code begins at 0x200
     * Captured D75 stage 0 assigns boot semantics to FINAL_ZZZ and the
     * primary descriptor fields `0xC8`/`0xD0`; it does not consume the
     * secondary descriptor or CHECKBYTES. Captured FLDM loader stage 1
     * likewise has no CHECKBYTES reference. */
    .firmware_header ORIGIN(DDR) : ALIGN(4)
    {
        /* lld treats FILL as a four-byte pattern. FILL(0xFF) expands to
         * 00 00 00 FF, not four erased bytes; spell out all 32 bits. */
        FILL(0xFFFFFFFF)
        KEEP(*(.firmware_header.vectors))
        . = ORIGIN(DDR) + 0x40;
        KEEP(*(.firmware_header.metadata))
        ASSERT(. == ORIGIN(DDR) + 0x100,
               "firmware metadata must occupy image offsets 0x40..0x100")
        /* Stock D75 code begins at image offset 0x200. Keep the full gap
         * in this loadable section so llvm-objcopy preserves it as 0xFF. */
        . = ORIGIN(DDR) + 0x200;
    } > DDR

    .text ORIGIN(DDR) + 0x200 : ALIGN(4)
    {
        __image_start = .;
        *(.text._reset)        /* reset handler first so it's easy to spot in objdump */
        *(.text .text.*)
        *(.rodata .rodata.*)
        . = ALIGN(4);
    } > DDR

    .data : ALIGN(4)
    {
        *(.data .data.*)
        . = ALIGN(4);
    } > DDR

    __image_end    = .;
    /* Linked size for the slot bound below. The stage-0 descriptor has
     * its own fixed 3 MiB copy length in dumper/src/header.rs. */
    __copy_length  = __image_end - ORIGIN(DDR);
    __flash_image_end = ORIGIN(FLASH) + __copy_length;

    .bss (NOLOAD) : ALIGN(4)
    {
        __bss_start = .;
        *(.bss .bss.*)
        *(COMMON)
        . = ALIGN(4);
        __bss_end = .;
    } > DDR

    /* The reset routine allocates banked stacks downward from here.
     * The linker does not enforce a runtime stack limit. */
    __stack_top = ORIGIN(DDR) + LENGTH(DDR);

    /DISCARD/ :
    {
        /* The payload has no unwinder. Omit unwind tables and build
         * metadata from the flat binary. */
        *(.ARM.exidx*)
        *(.ARM.extab*)
        *(.note .note.*)
        *(.comment)
        *(.debug_*)
    }
}

ASSERT(SIZEOF(.firmware_header) == 0x200,
       "firmware header must occupy offsets 0x000..0x1FF")
ASSERT(ADDR(.text) == ORIGIN(DDR) + 0x200,
       "firmware text must begin at stock D75 image offset 0x200")
ASSERT(__copy_length <= LENGTH(FLASH),
       "payload exceeds the TH-D75 main-firmware slot")
