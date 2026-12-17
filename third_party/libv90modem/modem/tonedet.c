/* Single tone watch. See tonedet.h. */
#include <string.h>
#include "tonedet.h"
#include "sintab.h"

void tonedet_init(tonedet_t *t, uint32_t dph)
{
    memset(t, 0, sizeof *t);
    t->dph = dph;
}

void tonedet_less_init(tonedet_less_t *l)
{
    memset(l, 0, sizeof *l);
}

/* tonedet_tick_less's: tonedet_tick, but for keep: a block that is not "on"
 * leaves the run as it is. (tonedet_tick keeps its own copy, as before
 * 0.8.0: x2 and K56flex run it every sample in data mode, and a shared
 * out-of-line body cost x2 0.07 % there) */
static int tick(tonedet_t *t, int16_t x, int keep, int require_guard)
{
    int32_t c = sintab[((t->ph >> 22) + SIN_N / 4) & SIN_MASK], s = sintab[(t->ph >> 22) & SIN_MASK];
    t->ph += t->dph;
    /* (each term is at most 2^15 and a block 80 of them: no overflow) */
    t->re += (x * c) >> 15; t->im += (x * s) >> 15;
    t->pw += (int32_t)x * x;
    if (t->dph == TONEDET_2400) {
        /* Tone A's guard tone, on the block's own phase (its start does
         * not matter to |sum|) */
        uint32_t g = (uint32_t)t->n * TONEDET_GUARD;
        t->gre += (x * sintab[((g >> 22) + SIN_N / 4) & SIN_MASK]) >> 15;
        t->gim += (x * sintab[(g >> 22) & SIN_MASK]) >> 15;
    }
    if (++t->n < TONEDET_BLOCK) return 0;
    {
        /* a tone's share of the block's power is 2 |sum|^2 / (N pw) */
        int64_t pw = t->pw;
        int64_t m = (int64_t)t->re * t->re + (int64_t)t->im * t->im;
        int64_t mg = (int64_t)t->gre * t->gre + (int64_t)t->gim * t->gim;
        int64_t npw = pw * TONEDET_BLOCK;
        int on = pw > (int64_t)TONEDET_BLOCK * 400
                 && (m * 4 > npw                                    /* more than half */
                     || (m * 20 > npw * 3 && (m + mg) * 5 > npw * 2));  /* over 30 %, with the guard over 80 % */
        if (require_guard)
            on = pw > (int64_t)TONEDET_BLOCK * 400
                 && m * 20 > npw * 3 && mg * 20 > npw && (m + mg) * 5 > npw * 2;
        if (on) t->blocks = t->blocks < INT32_MAX ? t->blocks + 1 : t->blocks;
        else if (!keep) t->blocks = 0;
        t->n = 0; t->re = t->im = t->gre = t->gim = 0; t->pw = 0;
    }
    return t->blocks >= TONEDET_BLOCKS;
}

int tonedet_tick_guarded(tonedet_t *t, int16_t x)
{
    return tick(t, x, 0, 1);
}

int tonedet_tick(tonedet_t *t, int16_t x)
{
    int32_t c = sintab[((t->ph >> 22) + SIN_N / 4) & SIN_MASK], s = sintab[(t->ph >> 22) & SIN_MASK];
    t->ph += t->dph;
    /* (each term is at most 2^15 and a block 80 of them: no overflow) */
    t->re += (x * c) >> 15; t->im += (x * s) >> 15;
    t->pw += (int32_t)x * x;
    if (t->dph == TONEDET_2400) {
        /* Tone A's guard tone, on the block's own phase (its start does
         * not matter to |sum|) */
        uint32_t g = (uint32_t)t->n * TONEDET_GUARD;
        t->gre += (x * sintab[((g >> 22) + SIN_N / 4) & SIN_MASK]) >> 15;
        t->gim += (x * sintab[(g >> 22) & SIN_MASK]) >> 15;
    }
    if (++t->n < TONEDET_BLOCK) return 0;
    {
        /* a tone's share of the block's power is 2 |sum|^2 / (N pw) */
        int64_t m = (int64_t)t->re * t->re + (int64_t)t->im * t->im;
        int64_t mg = (int64_t)t->gre * t->gre + (int64_t)t->gim * t->gim;
        int64_t npw = t->pw * TONEDET_BLOCK;
        int on = t->pw > (int64_t)TONEDET_BLOCK * 400
                 && (m * 4 > npw                                    /* more than half */
                     || (m * 20 > npw * 3 && (m + mg) * 5 > npw * 2));  /* over 30 %, with the guard over 80 % */
        t->blocks = on ? (t->blocks < INT32_MAX ? t->blocks + 1 : t->blocks) : 0;
        t->n = 0; t->re = t->im = t->gre = t->gim = 0; t->pw = 0;
    }
    return t->blocks >= TONEDET_BLOCKS;
}

/* the notch, Q15: y = x - 2 cos(w0) x1 + x2 + 2 r cos(w0) y1 - r^2 y2,
 * w0 = 2 pi 2100 / 8000, r = 0.9 */
#define NOTCH_B1   5142         /* -2 cos(w0) */
#define NOTCH_A1 (-4628)        /* 2 r cos(w0) */
#define NOTCH_A2 (-26542)       /* -r^2 */
#define QUARTER  (TONEDET_BLOCK / 4)

int tonedet_tick_less(tonedet_t *t, tonedet_less_t *l, int16_t x)
{
    int32_t c = sintab[((l->ph >> 22) + SIN_N / 4) & SIN_MASK], s = sintab[(l->ph >> 22) & SIN_MASK];
    int32_t y;
    int keep = 0;
    l->ph += TONEDET_2100;
    l->re += (x * c) >> 15; l->im += (x * s) >> 15;
    l->pw += (int32_t)x * x;
    if ((t->n + 1) % QUARTER == 0) {
        /* a quarter's end: a steady tone of amplitude A gives |sum|^2 of
         * about (10 A)^2 a quarter and power 40 A^2 a block */
        int64_t p = (int64_t)l->re * l->re + (int64_t)l->im * l->im;
        int64_t q = (int64_t)l->pre * l->pre + (int64_t)l->pim * l->pim;
        int64_t dr = (int64_t)l->re - l->pre, di = (int64_t)l->im - l->pim;
        if ((dr * dr + di * di) * 2 > (p > q ? p : q)) l->turn = 1;
        if (p > l->best) l->best = p;
        l->pre = l->re; l->pim = l->im;
        l->re = l->im = 0;
        if (t->n == TONEDET_BLOCK - 1) {
            /* the echo, best * 2 / 5, over half the block's power */
            keep = l->turn && l->best * 4 > l->pw * 5 && l->kept < TONEDET_KEEP_MAX;
            l->best = 0; l->turn = 0; l->pw = 0;
        }
    }
    {
        int64_t acc = (int64_t)NOTCH_B1 * l->x1 + (int64_t)NOTCH_A1 * l->y1 + (int64_t)NOTCH_A2 * l->y2;
        y = (int32_t)x + l->x2 + (int32_t)(acc >> 15);
        l->x2 = l->x1; l->x1 = x;
        l->y2 = l->y1; l->y1 = y;
    }
    {
        int32_t before = t->blocks, r = tick(t, (int16_t)(y > 32767 ? 32767 : y < -32768 ? -32768 : y), keep, 0);
        if (t->blocks == 0) l->kept = 0;
        else if (keep && t->n == 0 && t->blocks == before) l->kept++;     /* a block held, not on */
        return r;
    }
}
