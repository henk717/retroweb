/* Trellis encoder -> noise -> Viterbi decoder -> differential decoder. */
#include "test.h"
#include "v32_priv.h"
#include "noise.h"

#define NSYM 20000
static int qbuf[NSYM];

/* returns bit errors; *hard_err = symbol errors of plain nearest-point decisions.
 * rot = quarter turns applied to every transmitted point (the line's phase
 * ambiguity); sigma = noise per dimension, signal space units. */
static int run(int rate, double sigma, int rot, int nsym, int *hard_err, int skip)
{
    v32_enc_t e = { 0, 0 };
    v32_vit_t v;
    rng_t rng;
    uint32_t l = 12345u + (uint32_t)rate;
    int k, errs = 0, yprev = 0, n = 2 + rate, herr = 0;
    rng_seed(&rng, 77u + (uint32_t)rate);
    v32_vit_init(&v, rate);
    for (k = 0; k < nsym + V32_VDEPTH; k++) {
        int x, y, t, i, label, hard, out;
        double nx, ny;
        l = l * 1103515245u + 12345u;
        if (k < NSYM) qbuf[k] = (l >> 12) & ((1 << n) - 1);
        label = v32_encode(&e, rate, k < NSYM ? qbuf[k] : 0, &x, &y);
        for (i = 0; i < rot; i++) { t = x; x = -y; y = t; }
        /* the two noise samples drawn in a fixed order (y's first, as gcc
         * happened to evaluate them as arguments; clang takes x's first) */
        ny = rng_gauss(&rng); nx = rng_gauss(&rng);
        out = v32_vit_step(&v, (int32_t)lrint(((double)x / V32_PQ + sigma * nx) * V32_UNIT),
                               (int32_t)lrint(((double)y / V32_PQ + sigma * ny) * V32_UNIT), &hard);
        if (rot == 0 && hard != label) herr++;
        if (out >= 0) {
            int q = v32_decode_bits(rate, out, &yprev), j = k - (V32_VDEPTH - 1), d;
            if (j >= skip && j < nsym) { d = q ^ qbuf[j]; while (d) { errs += d & 1; d >>= 1; } }
        } else CHECK(k < V32_VDEPTH - 1);
    }
    if (hard_err) *hard_err = herr;
    return errs;
}

/* the slicer's tables (v32_slice_tabs.c) against the search of every
 * point, at 14400, 16800 and 19200: each subset's nearest point and its
 * distance, with the decoder's metric, on a lattice of inputs over the
 * whole held square (every 7th value of zr >> 2, so each cell's edges and
 * inside; tools/gen_slice.c checked every input when it made them) */
static int slice_full(int rate, int32_t zr, int32_t zi, int k, int32_t *dist)
{
    const int8_t (*c)[2] = v32_constel(rate);
    const int16_t (*cq)[2] = v32_constel_q(rate);
    int per = 1 << rate, j, best = 0;
    int32_t bd = 0x7fffffff;
    for (j = 0; j < per; j++) {
        int i = k * per + j;
        int32_t dx = c ? zr - c[i][0] * V32_UNIT : zr - cq[i][0] * (V32_UNIT / V32_PQ);
        int32_t dy = c ? zi - c[i][1] * V32_UNIT : zi - cq[i][1] * (V32_UNIT / V32_PQ);
        int32_t d = (dx >> 2) * (dx >> 2) + (dy >> 2) * (dy >> 2);
        if (d < bd) { bd = d; best = i; }
    }
    *dist = bd;
    return best;
}
static int slice_table(int rate, int32_t zr, int32_t zi, int k, int32_t *dist)
{
    const int8_t (*c)[2] = v32_constel(rate);
    const int16_t (*cq)[2] = v32_constel_q(rate);
    const uint16_t *off = rate == 4 ? v32_slice_off14400 : rate == 5 ? v32_slice_off16800 : v32_slice_off19200;
    const uint8_t *idx = rate == 4 ? v32_slice_idx14400 : rate == 5 ? v32_slice_idx16800 : v32_slice_idx19200;
    int per = 1 << rate, cx = ((zr >> 2) + 2048) / 256, cy = ((zi >> 2) + 2048) / 256, j, best = 0;
    int32_t bd = 0x7fffffff;
    if (cx > V32_SLICE_N - 1) cx = V32_SLICE_N - 1;
    if (cy > V32_SLICE_N - 1) cy = V32_SLICE_N - 1;
    off += (cx * V32_SLICE_N + cy) * 8;
    for (j = off[k]; j < off[k + 1]; j++) {
        int i = k * per + idx[j];
        int32_t dx = c ? zr - c[i][0] * V32_UNIT : zr - cq[i][0] * (V32_UNIT / V32_PQ);
        int32_t dy = c ? zi - c[i][1] * V32_UNIT : zi - cq[i][1] * (V32_UNIT / V32_PQ);
        int32_t d = (dx >> 2) * (dx >> 2) + (dy >> 2) * (dy >> 2);
        if (d < bd) { bd = d; best = i; }
    }
    *dist = bd;
    return best;
}
static void test_slice_tables(void)
{
    int rate;
    for (rate = 4; rate < V32_NRATES; rate++) {
        long n = 0, bad = 0;
        int32_t zr, zi, lim = 16 * V32_UNIT;
        for (zr = -lim; zr <= lim; zr += 28)
            for (zi = -lim; zi <= lim; zi += 28) {
                int k;
                for (k = 0; k < 8; k++) {
                    int32_t df, dt;
                    int lf = slice_full(rate, zr, zi, k, &df), lt = slice_table(rate, zr, zi, k, &dt);
                    n++;
                    if (lf != lt || df != dt) bad++;
                }
            }
        printf("  %5d bit/s, the slicer's tables: %ld differences in %ld\n", V32_BITRATE(rate), bad, n);
        CHECK_EQ_I((int)bad, 0);
    }
}

int main(void)
{
    int rate, rot;
    test_slice_tables();
    /* no noise: exact, every rate, every rotation of the constellation (the
     * first symbol's quadrant bits have no reference) */
    for (rate = 1; rate < V32_NRATES; rate++)
        for (rot = 0; rot < 4; rot++)
            CHECK_EQ_I(run(rate, 0.0, rot, 4000, 0, rot ? 40 : 0), 0);
    /* coding gain: at a noise level where plain decisions are wrong for a few
     * symbols in a hundred, the decoder is nearly clean */
    for (rate = 1; rate < V32_NRATES; rate++) {
        /* minimum distance: sqrt(2) on the staggered grids, 2 on the square
         * ones, in each figure's own scale (x2 for 7200 and 9600); V.32terbo's
         * (16800, 19200): its table's, two sites at the centre */
        double dmin = (rate == 2) ? 2 * 1.41421356 : (rate == 4) ? 1.41421356 : (rate == 1) ? 4.0 : 2.0;
        double sigma;
        int herr, errs;
        if (rate >= V32_NRATES_BIS) {
            int i, j, x, y, u, w;
            dmin = 1e9;
            for (i = 0; i < 1 << (3 + rate); i++)
                for (j = i + 1; j < 1 << (3 + rate); j++) {
                    v32_point_q(rate, i, &x, &y); v32_point_q(rate, j, &u, &w);
                    if (hypot(x - u, y - w) / V32_PQ < dmin) dmin = hypot(x - u, y - w) / V32_PQ;
                }
        }
        /* (terbo: the warp spreads the outer points, fewer neighbours lie at
         * the least distance; a little more noise for the same few errors) */
        sigma = dmin / 2 / (rate >= V32_NRATES_BIS ? 2.1 : 2.3);
        errs = run(rate, sigma, 0, NSYM, &herr, 0);
        printf("  %5d bit/s, sigma %.3f: plain decisions %d symbol errors in %d, decoder %d bit errors in %d bits\n",
               V32_BITRATE(rate), sigma, herr, NSYM, errs, NSYM * (2 + rate));
        CHECK(herr > NSYM / 50);
        CHECK(errs * 20 < herr);
    }
    T_REPORT("test_viterbi");
}
