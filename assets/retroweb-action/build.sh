#!/bin/sh
# Rebuild with Linux GNU gcc and binutils; no DOS SDK or external libraries.
set -eu
cd "$(dirname "$0")"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
as --32 start.s -o "$work/start.o"
gcc -m16 -march=i386 -Os -ffreestanding -fno-pic -fno-pie -fno-stack-protector -fno-asynchronous-unwind-tables -fno-unwind-tables -fno-builtin -Wall -Wextra -c arcade.c -o "$work/arcade.o"
ld -m elf_i386 -T dos.ld "$work/start.o" "$work/arcade.o" -o ACTION.COM
