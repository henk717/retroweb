/* Is one tone most of what is on the line? The requests for a retrain are
 * such tones: Tone A, 2400 Hz, and Tone B, 1200 Hz, for more than 50 ms
 * (V.90 9.5.1.2, V.92 9.7.1.2, and V.34 the same way; in V.34 the answer
 * modem sends Tone A, in V.90 and V.92 the analogue modem does).
 *
 * Each 10 ms block: the share of the block's power that sits at the tone's
 * frequency. A data signal leaves a few per cent there. A tone of power P
 * gives |sum|^2 = N^2 P / 2, and the tone is "on" in a block that is not
 * silent and has more than half of its power there.
 *
 * Tone A comes with an 1800 Hz guard tone (V.34 10.1.2.1): the guard at the
 * nominal power and Tone A 1 dB below it, so Tone A is only 44 % of the
 * power (a FRITZ!Box caller's retrain, 2026-11-28: 44-45 % per block,
 * the guard 55 %). For TONEDET_2400 a block is also "on" when Tone A has
 * more than 30 % and Tone A and the guard tone together more than 80 %.
 * Tone B has no guard tone (10.1.2.2). Fixed-point, 8000 samples/s. */
#ifndef V90D_MODEM_TONEDET_H
#define V90D_MODEM_TONEDET_H
#include <stdint.h>

#define TONEDET_BLOCK   80
#define TONEDET_BLOCKS  6           /* blocks in a row: more than 50 ms */
#define TONEDET_1200    0x26666666u /* 1200 / 8000 of a turn */
#define TONEDET_2400    0x4CCCCCCDu
#define TONEDET_980     0x1F5C28F6u /* 980 / 8000: TONEq (V.92 8.2.5), V.21(L) mark */
#define TONEDET_GUARD   0x3999999Au /* 1800 / 8000: Tone A's guard tone */

/* (40 bytes on every target, as before the guard tone was watched: the
 * block's sums fit 32 bits) */
typedef struct {
    uint32_t ph, dph;
    int32_t  re, im;            /* the tone's sum over the block */
    int32_t  gre, gim;          /* TONEDET_2400: the guard tone's */
    int64_t  pw;
    int      n, blocks;
} tonedet_t;
typedef char tonedet_size_check[sizeof(tonedet_t) == 40 ? 1 : -1];

void tonedet_init(tonedet_t *t, uint32_t dph);
/* one sample in; 1 while the tone has been on for TONEDET_BLOCKS blocks */
int  tonedet_tick(tonedet_t *t, int16_t x);
/* For a TONEDET_2400 watch: require the guard to account for >10% of
 * the block power, in addition to the combined-tone test. */
int  tonedet_tick_guarded(tonedet_t *t, int16_t x);

/* The same watch with a 2100 Hz tone of ours taken out first: the
 * hybrid's echo of our ANSpcm under TONEq (V.92 8.2.5, 9.2.4.3; ANS-B2,
 * audit R8). The echo is a 2100 Hz tone whose sign turns every 451.5 ms at
 * the line's delay, so it can only hide a 980 Hz tone, never make one.
 *  - A notch at 2100 Hz (zeros on the unit circle, poles at 0.9: about
 *    250 Hz wide, -0.1 dB at 980 Hz) before the watch: the echo gone from
 *    the block's power and from its 980 Hz sum alike (a power taken off
 *    afterwards leaves their cross terms, as large as a TONEq 14 dB under
 *    the echo).
 *  - A sign turn passes the notch for some 10 samples, a 2100 Hz burst
 *    twice the echo's amplitude: that block is not "on". The input's own
 *    2100 Hz sum over each quarter block (20 samples), on the running
 *    phase, is about the same each quarter for a steady tone; a turn moves
 *    it, against the quarter before or the one after, by at least its
 *    |sum|. A block where that is seen, where the echo is over half the
 *    input's power and that is not "on", neither counts in the run nor
 *    ends it: one such block every 451.5 ms, or two when the turn is at a
 *    block's end.
 * At most TONEDET_KEEP_MAX blocks are held in one run (l->kept, which
 * says how many; a run the hold kept is that many blocks longer than
 * t->blocks counts). Only power at 980 Hz makes a block "on", as before.
 * (64 bytes on x86-64, 60 on i386; kept beside the tonedet_t, which keeps
 * its 40.) */
#define TONEDET_2100    0x43333333u /* 2100 / 8000: ANSam, ANSpcm */
#define TONEDET_KEEP_MAX 2          /* held blocks in one run: a turn flags at most two */
typedef struct {
    uint32_t ph;
    int32_t  re, im;            /* the quarter block's 2100 Hz sum (input) */
    int32_t  pre, pim;          /* the quarter before's */
    int32_t  turn;              /* a turn seen in this block */
    int32_t  kept;              /* blocks held this run (at most TONEDET_KEEP_MAX) */
    int32_t  x1, x2, y1, y2;    /* the notch */
    int64_t  best;              /* the largest quarter's |sum|^2 so far */
    int64_t  pw;                /* the input's power over the block so far */
} tonedet_less_t;
void tonedet_less_init(tonedet_less_t *l);
/* tonedet_tick on the input less l's tone; l starts with t */
int  tonedet_tick_less(tonedet_t *t, tonedet_less_t *l, int16_t x);

#endif
