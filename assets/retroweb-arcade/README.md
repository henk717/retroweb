# RetroWeb Arcade

An original, tiny DOS BBS door, licensed under MIT (see LICENSE.txt). The
prebuilt `ARCADE.COM` is installed here; its 16-bit source is in the matching
RetroWeb source archive under `assets/retroweb-arcade/`. It uses COM1 and
DORINFO1.DEF, and stores one board-wide record for each of three games in
`ARCADE.DAT`. Number Guess awards 100 points in one guess down to 40 in seven;
High-Low scores a streak of up to 99; Math awards 10 points per correct
answer, up to 100. Ties on the scoreboard do not replace the first record.

Build the DOS binary with GNU binutils:

```
as --32 arcade.s -o arcade.o
ld -m elf_i386 -Ttext 0x100 --oformat binary -e _start arcade.o -o ARCADE.COM
```

The game is not a security or concurrency boundary. Back up high-score data.
RetroWeb stages the door and copies saves back on normal return or a managed
hangup; it does not merge simultaneous sessions. A malformed or unreadable
score file is left unchanged and a warning is shown. The random generator is
for games, not security.
