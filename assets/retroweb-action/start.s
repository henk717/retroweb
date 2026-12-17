/* DOS COM entry, 386 real-mode, 32-bit GCC calling convention. */
.code16gcc
.section .text.start,"ax"
.global _start
.extern app_main
_start:
    cli
    movw %cs, %ax
    movw %ax, %ds
    movw %ax, %es
    movw %ax, %ss
    mov $0xfffc, %esp
    sti
    cld
    call app_main
    mov $0x4c00, %ax
    int $0x21
