# RetroWeb Action Arcade

An original 16-bit DOS BBS door licensed under MIT (see LICENSE.txt). Requires
an ANSI-capable terminal, at least 80 columns by 24 rows, and a live COM1 BBS
connection. It reads the caller's handle from `DORINFO1.DEF` and stores three
board-wide high scores in `ACTION.DAT`.

* **Snake:** steer with arrow keys or WASD. Eat `<>`, avoid the edges and your
  tail. Each item is worth 10 points.
* **Blocks:** clear complete horizontal lines. Left/right or A/D move; up/W
  rotates; down/S moves down; Space hard-drops. One point per locked piece and
  100 points per cleared row.
* **Road Dodge:** steer left/right or A/D to avoid falling traffic. Every
  survived step scores a point; traffic speeds up as your score increases.

P pauses; Q finishes a round and saves a new record. Press a key after a round
to return to the arcade, then Q to return to the BBS. High-score ties keep the
previous record. A corrupt or unreadable score file is not silently replaced.
Scores are saved through RetroWeb's staged door copy-back, so keep backups.
Simultaneous sessions using the same game are not merged.

The matching RetroWeb source archive contains `assets/retroweb-action/` with
C source, 16-bit DOS startup, linker script and `build.sh`. To rebuild the DOS
binary, run `./build.sh` in that source directory using GNU GCC and binutils
with x86 `-m16` support. No third-party game engine is used.
