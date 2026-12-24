/* The 64-state decoder's add-compare-select in packed words (v34_rx.c,
 * acs64) against the plain one (v34_acs), on the trellis's own predecessor
 * table: every new metric, predecessor and label, the best state and its
 * metric.
 *
 *   - the table is what acs64 reads it as: four runs of four states with
 *     the labels l, l ^ 24, l ^ 26, l ^ 2, the run in bits 3:4 of the state;
 *   - random metrics: small ones that tie all the time (the first of equal
 *     predecessors and states must win), of a call's size, and anything
 *     below 2^25;
 *   - every metric 2^25 - 1, and one alone at each of the 96 places: the
 *     largest sum acs64 packs;
 *   - the fallback: one metric of 2^25, of an unreached state (PM_INF) or of
 *     a subset without a point (2 V34_M_BIG) at each place, and the first
 *     steps of a decoder, where one state alone is reached: acs64 returns 0
 *     and has written nothing, so that v34_acs decides the step;
 *   - the constellations: without precoding the one of 4 points leaves labels
 *     without a point, and no other does (rx_trellis_step does not try acs64
 *     with it, and would in vain);
 *   - the decoder itself, with a constant added to every path metric half of
 *     the time, which puts those steps past 2^25 and so through v34_acs: the
 *     same decisions, metrics and bits as the decoder left alone.
 *
 * acs64 is static: the library's file is compiled into this one. */
#include <stdio.h>
#include <stdint.h>
#include <string.h>
#include "test.h"
#include "../v34_rx.c"

#ifdef TEST_SHORT
#define N_RAND 2000L
#define N_SYM  4000L
#else
#define N_RAND 60000L
#define N_SYM  60000L
#endif
#define LIM (1u << 25)

static uint64_t rs = 0x9e3779b97f4a7c15u;
static uint32_t rnd32(void)
{
    rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17;
    return (uint32_t)(rs >> 32);
}

typedef struct { uint32_t npm[64], best; uint8_t prev[64], lab[64]; unsigned bs; } out_t;

static v34_params_t P;
static v34_rx_t A, B;
static uint32_t pm[64], bm[32];
static long n_packed, n_fell;

static uint32_t *place(int i) { return i < 64 ? &pm[i] : &bm[i - 64]; }

/* one step both ways; packed: what acs64 must return. 1 if all is right */
static int step(int packed)
{
    out_t a, b, poison;
    const uint8_t *pp = (const uint8_t *)A.pred;
    int rc, t;
    memset(&poison, 0xA5, sizeof poison);
    a = poison; b = poison;
    a.best = v34_acs(pm, bm, pp, 64, 16, PM_INF, a.npm, a.prev, a.lab, &a.bs);
    rc = acs64(pm, bm, pp, b.npm, b.prev, b.lab, &b.bs, &b.best);
    if (rc != packed) return 0;
    if (!rc) {
        n_fell++;
        return memcmp(&b, &poison, sizeof b) == 0;
    }
    n_packed++;
    for (t = 0; t < 64; t++)
        if (a.npm[t] != b.npm[t] || a.prev[t] != b.prev[t] || a.lab[t] != b.lab[t]) return 0;
    return a.best == b.best && a.bs == b.bs;
}

static void fill(uint32_t mask)
{
    int i;
    for (i = 0; i < 96; i++) *place(i) = rnd32() & mask;
}

static void table(void)
{
    int t, r, k, bad = 0;
    static const uint8_t X[4] = { 0, 24, 26, 2 };
    for (t = 0; t < 64; t++)
        for (r = 0; r < 4; r++) {
            const uint8_t *q = A.pred[t][4 * r];
            if (q[0] & 3 || ((q[0] >> 3) & 3) != r) bad++;
            for (k = 0; k < 4; k++)
                if (q[2 * k] != q[0] + k || q[2 * k + 1] != (q[1] ^ X[k]) || q[2 * k + 1] >= 32) bad++;
        }
    printf("  the table: 64 states, four runs of four each, %d not as acs64 reads them\n", bad);
    CHECK(A.nkeys == 16 && A.nlab == 32 && bad == 0);
}

static void metrics(void)
{
    static const uint32_t MASK[] = { 0, 1, 3, 0xFFF, 0xFFFFF, 0xFFFFFF, LIM - 1 };
    static const uint32_t OVER[] = { LIM, LIM + 1, 2 * V34_M_BIG, PM_INF };
    unsigned m, o;
    int i;
    long n, bad = 0;
    for (m = 0; m < sizeof MASK / sizeof MASK[0]; m++)
        for (n = 0; n < N_RAND; n++) { fill(MASK[m]); bad += !step(1); }
    printf("  random metrics below 2^25: %ld steps, %ld differ\n", n_packed, bad);
    CHECK(bad == 0);

    bad = 0;
    for (i = 0; i < 96; i++) *place(i) = LIM - 1;
    bad += !step(1);
    for (i = 0; i < 96; i++) { fill(0xFFFF); *place(i) = LIM - 1; bad += !step(1); }
    for (i = 0; i < 96; i++) { fill(0); for (m = 0; m < 96; m++) if ((int)m != i) *place((int)m) = LIM - 1; bad += !step(1); }
    printf("  2^25 - 1 everywhere, at one place and at all but one: %ld differ\n", bad);
    CHECK(bad == 0);

    bad = 0;
    for (o = 0; o < sizeof OVER / sizeof OVER[0]; o++)
        for (i = 0; i < 96; i++) { fill(0xFFFF); *place(i) = OVER[o]; bad += !step(0); }
    fill(0xFFFF);
    for (i = 1; i < 64; i++) pm[i] = PM_INF;
    bad += !step(0);
    printf("  2^25 and more at one place, and a start: %ld steps left to v34_acs, %ld not or not untouched\n", n_fell, bad);
    CHECK(bad == 0 && n_fell == 4 * 96 + 1);
}

static void points(void)
{
    static const unsigned SR[] = { 2400, 2743, 2800, 3000, 3200, 3429 };
    v34_params_t p;
    v34_cfg_t c;
    unsigned i, r, e, n = 0, four = 0, bad = 0;
    int k, x, y;
    memset(&c, 0, sizeof c);
    c.trellis = V34_TRELLIS_64; c.scrambler = V34_GPA;
    for (i = 0; i < 6; i++)
        for (r = 2400; r <= 33600; r += 2400)
            for (e = 0; e < 2; e++) {
                unsigned have = 0, labels = 0;
                c.symbol_rate = (uint16_t)SR[i]; c.data_rate = (uint16_t)r; c.expanded = (uint8_t)e;
                if (v34_params_init(&p, &c) != 0) continue;
                for (y = -45; y <= 45; y += 2)
                    for (x = -45; x <= 45; x += 2)
                        if (v34_inside(&p, x, y)) have |= 1u << v34_fig9[((y + 67) >> 1) & 3][((x + 67) >> 1) & 3];
                for (k = 0; k < A.npairs; k++) {
                    unsigned pr = A.pairlist[k];
                    if ((have >> (pr >> 3) & 1) && (have >> (pr & 7) & 1)) labels |= 1u << A.pairidx[pr];
                }
                n++;
                four += p.npts == 1;
                bad += (labels == 0xFFFFFFFFu) == (p.npts == 1);
            }
    printf("  %u constellations, %u of 4 points: %u with labels without a point and more than 4, or the other way round\n", n, four, bad);
    CHECK(n > 50 && four > 0 && bad == 0);
}

static uint32_t ha, hb;
static void put_a(void *u, int bit) { (void)u; ha = (ha ^ (uint32_t)bit) * 16777619u; }
static void put_b(void *u, int bit) { (void)u; hb = (hb ^ (uint32_t)bit) * 16777619u; }

/* noise for a signal: the paths' decisions are what is compared */
static void decoder(void)
{
    long n, lifted = 0, own = 0, bad = 0;
    int i;
    ha = hb = 2166136261u;
    v34_rx_init(&A, &P, put_a, NULL);
    v34_rx_init(&B, &P, put_b, NULL);
    for (n = 0; n < N_SYM; n++) {
        v34_pt_t y;
        uint32_t lift = 0;
        y.re = (int16_t)((int32_t)(rnd32() >> 18) - 8192);
        y.im = (int16_t)((int32_t)(rnd32() >> 18) - 8192);
        /* (a step ends with the odd symbol; the least metric is taken off
         * each one's, so what is added goes again) */
        if ((n & 1) && n > 200 && (rnd32() & 1)) {
            lift = LIM;
            for (i = 0; i < 64; i++) B.pm[i] += lift;
            lifted++;
        }
        v34_rx_put(&A, y, NULL);
        v34_rx_put(&B, y, NULL);
        if (n & 1) {
            for (i = 0; i < 64; i++) if (A.pm[i] >= LIM) { own++; break; }
            if (memcmp(A.pm, B.pm, sizeof A.pm) || A.best != B.best || memcmp(A.hist, B.hist, sizeof A.hist)) bad++;
        }
    }
    printf("  the decoder, %ld symbols, %ld steps of it put through v34_acs, %ld more left to it by a state not reached: %ld differ, bits %s\n",
           (long)N_SYM, lifted, own, bad, ha == hb ? "the same" : "DIFFER");
    CHECK(bad == 0 && ha == hb && lifted > N_SYM / 5);
}

int main(void)
{
    v34_cfg_t c;
    memset(&c, 0, sizeof c);
    c.symbol_rate = 3200; c.data_rate = 28800; c.trellis = V34_TRELLIS_64; c.scrambler = V34_GPA;
    CHECK(v34_params_init(&P, &c) == 0);
    v34_rx_init(&A, &P, put_a, NULL);
    table();
    metrics();
    points();
    decoder();
    T_REPORT("test_acs64");
}
