MEMORY {
    /*
     * Slot A packaged application image (`0x1004_0000`, 1,920 KiB total).
     * Starts at +128 B (`0x1004_0080`) right after the canonical `ImageHeader`.
     */
    FLASH : ORIGIN = 0x10040080, LENGTH = 0x1DFF80
    RAM   : ORIGIN = 0x20000000, LENGTH = 512K
    SRAM4 : ORIGIN = 0x20080000, LENGTH = 4K
    SRAM5 : ORIGIN = 0x20081000, LENGTH = 4K
}

SECTIONS {
    .bi_entries : ALIGN(4)
    {
        __bi_entries_start = .;
        KEEP(*(.bi_entries));
        . = ALIGN(4);
        __bi_entries_end = .;
    } > FLASH
} INSERT AFTER .text;
