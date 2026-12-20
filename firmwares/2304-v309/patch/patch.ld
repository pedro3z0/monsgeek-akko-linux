/* Linker script for FUN60 Pro (dev_id 2304, fw v309) standard-RT patch.
 * Patch zone: free flash after firmware code ends at 0x0801e6fc.
 * Next 2KB-aligned sector: 0x0801e800.  AT32F405RCT7 has 256KB flash, 96KB SRAM (0x20000000-0x20017FFF).
 * Stock firmware .data/.bss/heap/stack spans 0x20000000-0x2000BEC8; place PATCH_SRAM safely at 0x20010000. */
MEMORY {
    PATCH      (rx) : ORIGIN = 0x0801e700, LENGTH = 4352
    /* 32KB erased gap between the firmware image (ends 0x0801e6fc) and the
     * config header (0x08028000). It is inside the app region the bootloader
     * erases on update and holds no stock data, so cold/large handlers live
     * here instead of fighting for bytes in the 4KB hole. */
    PATCH2     (rx) : ORIGIN = 0x08020000, LENGTH = 32768
    DEAD_ADC   (rx) : ORIGIN = 0x08005ca4, LENGTH = 388
    DEAD_EXIT  (rx) : ORIGIN = 0x080063d4, LENGTH = 180
    DEAD2      (rx) : ORIGIN = 0x08005784, LENGTH = 108
    PATCH_SRAM (rw) : ORIGIN = 0x20010000, LENGTH = 4096
}
SECTIONS {
    /* Must come before the .text* wildcard so .text2 input sections are not
     * swallowed by it. */
    .text2 : {
        *(.text2*)
    } > PATCH2
    .text : {
        *(.text*)
    } > PATCH
    .rodata : {
        *(.rodata*)
    } > PATCH
    .cold_adc : {
        *(.cold_adc*)
    } > DEAD_ADC
    .dead_exit : {
        *(.dead_exit*)
    } > DEAD_EXIT
    .dead2 : {
        *(.dead2*)
    } > DEAD2
    .bss (NOLOAD) : {
        __patch_bss_start = .;
        *(.rtt*)
        *(.bss*)
        *(COMMON)
        __patch_bss_end = .;
    } > PATCH_SRAM
    /* There is no startup copy from flash, so an initialized static would
     * silently read garbage. Fail the build instead of discarding it. */
    .data_check : {
        *(.data*)
    } > PATCH_SRAM
    ASSERT(SIZEOF(.data_check) == 0,
           "initialized data is not supported in the patch; use zero-initialized BSS")
    /DISCARD/ : {
        *(.ARM.*)
        *(.comment)
        *(.note*)
    }
}
