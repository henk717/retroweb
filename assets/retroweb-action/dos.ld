OUTPUT_FORMAT(binary)
ENTRY(_start)
SECTIONS {
  . = 0x100;
  .text : {
    *(.text.start) *(.text*) *(.rodata*) *(.data*)
    *(.bss*) *(COMMON)
    BYTE(0)
  }
  /DISCARD/ : { *(.eh_frame*) *(.note*) *(.comment*) }
}
