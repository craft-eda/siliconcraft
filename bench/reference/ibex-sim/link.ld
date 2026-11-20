/* The memory of `tb.sv`: 64 KiB at 0x00100000. The core starts at the boot address plus 0x80,
   so the vector table (32 entries of 4 bytes, `mtvec` in vectored mode) fills the first 0x80. */
ENTRY(_start)

MEMORY
{
  RAM (rwx) : ORIGIN = 0x00100000, LENGTH = 64K
}

SECTIONS
{
  .vectors 0x00100000 : { KEEP(*(.vectors)) } > RAM
  .text 0x00100080 : { *(.text.start) *(.text .text.*) } > RAM
  .rodata : { *(.rodata .rodata.*) *(.srodata .srodata.*) } > RAM
  .data : { *(.data .data.*) *(.sdata .sdata.*) } > RAM
  .bss (NOLOAD) : { *(.sbss .sbss.*) *(.bss .bss.*) *(COMMON) } > RAM
  _stack_top = ORIGIN(RAM) + LENGTH(RAM);
  /DISCARD/ : { *(.comment) *(.riscv.attributes) }
}
