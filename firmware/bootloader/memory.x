MEMORY {
    /*
     * Stage 2 Bootloader partition on RP2350A (Pico 2 W, 4 MiB flash).
     * Strictly bounded to the first 128 KiB (`0x1000_0000..0x1002_0000`),
     * followed by MetaA (`0x1002_0000`), MetaB (`0x1002_1000`),
     * UpdateRequest (`0x1002_2000`), SlotA (`0x1004_0000`), SlotB (`0x1022_0000`).
     */
    FLASH : ORIGIN = 0x10000000, LENGTH = 128K
    RAM   : ORIGIN = 0x20000000, LENGTH = 512K
    SRAM4 : ORIGIN = 0x20080000, LENGTH = 4K
    SRAM5 : ORIGIN = 0x20081000, LENGTH = 4K
}

SECTIONS {
    .start_block : ALIGN(4)
    {
        __start_block_addr = .;
        KEEP(*(.start_block));
        KEEP(*(.boot_info));
    } > FLASH
} INSERT AFTER .vector_table;

_stext = ADDR(.start_block) + SIZEOF(.start_block);

SECTIONS {
    .bi_entries : ALIGN(4)
    {
        __bi_entries_start = .;
        KEEP(*(.bi_entries));
        . = ALIGN(4);
        __bi_entries_end = .;
    } > FLASH
} INSERT AFTER .text;

SECTIONS {
    .end_block : ALIGN(4)
    {
        __end_block_addr = .;
        KEEP(*(.end_block));
    } > FLASH
} INSERT AFTER .uninit;

PROVIDE(start_to_end = __end_block_addr - __start_block_addr);
PROVIDE(end_to_start = __start_block_addr - __end_block_addr);
