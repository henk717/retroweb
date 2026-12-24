/* Upstream decoder (digital modem side).
 *
 * The first two tests feed sequences worked out by hand (they are the
 * encoder's worked examples of test_enc.c, derived there from the
 * Recommendation), so that the decoder is not only checked against the
 * encoder of this library. */
#include <string.h>
#include "test.h"
#include "testutil.h"
#include "v92_enc.h"
#include "v92_dec.h"

#define MAXBITS 200000
static uint8_t g_tx[MAXBITS], g_rx[MAXBITS];
static int g_ntx, g_nrx;
static uint32_t g_seed;

static int get_rand(void *u)
{
    int b = (int)(tu_lcg(&g_seed) & 1);
    (void)u;
    if (g_ntx < MAXBITS) g_tx[g_ntx] = (uint8_t)b;
    g_ntx++;
    return b;
}
static int get_zeros(void *u) { (void)u; return 0; }
static void put_bit(void *u, int b)
{
    (void)u;
    if (g_nrx < MAXBITS) g_rx[g_nrx] = (uint8_t)b;
    g_nrx++;
}

static int count_diff(int from, int to)
{
    int i, n = 0;
    for (i = from; i < to; i++) if (g_tx[i] != g_rx[i]) n++;
    return n;
}

static const uint8_t M21[12] = { 4, 4, 4, 2, 4, 4, 4, 2, 4, 4, 4, 2 };

/* ---- slicer --------------------------------------------------------------- */

static void test_slice(void)
{
    v92_map_t m;
    tu_map_uniform(&m, 21, 0, M21, 4, 100);   /* -700 .. 700 step 200 */
    m.cidx[1] = 1; m.lc[1] = 3;
    m.pt[1][0] = 10; m.pt[1][1] = 50; m.pt[1][2] = 1000;
    CHECK_EQ_I(v92_slice(&m, 0, 100), 0);
    CHECK_EQ_I(v92_slice(&m, 0, 199), 0);
    CHECK_EQ_I(v92_slice(&m, 0, 201), 1);
    CHECK_EQ_I(v92_slice(&m, 0, 200), 0);     /* tie: lower index */
    CHECK_EQ_I(v92_slice(&m, 0, 0), -1);      /* tie between -100 and 100 */
    CHECK_EQ_I(v92_slice(&m, 0, 1), 0);
    CHECK_EQ_I(v92_slice(&m, 0, -1), -1);
    CHECK_EQ_I(v92_slice(&m, 0, -399), -2);
    CHECK_EQ_I(v92_slice(&m, 0, -401), -3);
    CHECK_EQ_I(v92_slice(&m, 0, 32767), 3);
    CHECK_EQ_I(v92_slice(&m, 0, -100000), -4);
    /* interval 1 and 7 use the uneven set -1000 -50 -10 10 50 1000 */
    CHECK_EQ_I(v92_slice(&m, 1, 29), 0);
    CHECK_EQ_I(v92_slice(&m, 1, 31), 1);
    CHECK_EQ_I(v92_slice(&m, 7, 524), 1);
    CHECK_EQ_I(v92_slice(&m, 7, 526), 2);
    CHECK_EQ_I(v92_slice(&m, 7, -526), -3);
    CHECK_EQ_I(v92_slice(&m, 6, 526), 2);     /* interval 6 is set 0 again: 500 */
}

/* ---- hand-derived sequences ----------------------------------------------- */

static void test_worked(void)
{
    /* test_enc.c, test_worked_frame: with N = 8 points +-100..700,
     * M = 4 4 4 2 x 3, K = 21 and 16 states, a first data frame of 21 binary
     * ones is u = -100 -100 300 300  100 -300 -100 -100  300 100 100 -300,
     * and all-zero data is u = 100 for ever. Here the frame of ones is
     * followed by zeros going into the scrambler; what the transmitter then
     * sends comes from the encoder, only the first frame is checked. */
    static const int32_t u0[12] = { -100, -100, 300, 300, 100, -300, -100, -100,
                                    300, 100, 100, -300 };
    v92_map_t m;
    v92_dec_t d;
    int n, i, bad;
    int32_t tent;

    tu_map_uniform(&m, 21, 0, M21, 4, 100);

    /* all zeros */
    g_nrx = 0;
    CHECK_EQ_I(v92_dec_init(&d, &m, put_bit, NULL), 0);
    for (n = 1; n <= V92_DEC_DELAY + 12 * 4; n++) {
        v92_dec_put(&d, 100, &tent);
        CHECK_EQ_I(tent, 100);
        /* data frame f comes out with symbol V92_DEC_DELAY + 12 f, not before */
        if (n == V92_DEC_DELAY - 1) CHECK_EQ_I(g_nrx, 0);
        if (n == V92_DEC_DELAY) CHECK_EQ_I(g_nrx, 21);
        if (n == V92_DEC_DELAY + 11) CHECK_EQ_I(g_nrx, 21);
        if (n == V92_DEC_DELAY + 12) CHECK_EQ_I(g_nrx, 42);
    }
    CHECK_EQ_I(g_nrx, 21 * 5);
    for (i = 0, bad = 0; i < g_nrx; i++) if (g_rx[i]) bad++;
    CHECK_EQ_I(bad, 0);
    CHECK_EQ_I(d.frames, 5);
    CHECK_EQ_I(d.bad_frames, 0);
    CHECK_EQ_I(v92_dec_quality(&d), 0);

    /* the index v92_dec_put returns is the slicer's of the point it gives,
     * in every interval, whatever the symbol, in both modes */
    for (i = 0, bad = 0; i < 2; i++) {
        CHECK_EQ_I(v92_dec_init(&d, &m, put_bit, NULL), 0);
        v92_dec_set_hard(&d, i);
        for (n = 0; n < 4000; n++) {
            int iv = d.i_in, eta;
            g_nrx = 0;
            eta = v92_dec_put(&d, (int32_t)(n * 7919L % 1201) - 600, &tent);
            if (eta != v92_slice(&m, iv, tent) || tent != v92_point(&m, iv, eta)) bad++;
        }
    }
    CHECK_EQ_I(bad, 0);

    /* the frame of ones, in hard mode: no delay, bits out with symbol 12 */
    g_nrx = 0;
    CHECK_EQ_I(v92_dec_init(&d, &m, put_bit, NULL), 0);
    v92_dec_set_hard(&d, 1);
    for (n = 0; n < 12; n++) {
        CHECK_EQ_I(g_nrx, 0);
        v92_dec_put(&d, u0[n], NULL);
    }
    CHECK_EQ_I(g_nrx, 21);
    for (i = 0, bad = 0; i < 21; i++) if (!g_rx[i]) bad++;
    CHECK_EQ_I(bad, 0);

    /* the same through the Viterbi decoder; the tail is any valid
     * continuation (here: the encoder fed with ones then zeros) */
    {
        v92_enc_t e;
        v92_sym_t s;
        int ones = 21;
        g_nrx = 0;
        CHECK_EQ_I(v92_dec_init(&d, &m, put_bit, NULL), 0);
        CHECK_EQ_I(v92_enc_init(&e, &m, NULL, get_zeros, NULL), 0);
        /* frame 0 by hand; the encoder is run in step only to continue the
         * sequence from the right state */
        {
            static const uint8_t k0[12] = { 3, 3, 1, 0, 0, 2, 3, 1, 1, 0, 0, 1 };
            v92_enc_force_k(&e, k0);
        }
        for (n = 0; n < 12; n++) {
            (void)v92_enc_symbol(&e, &s);
            CHECK_EQ_I(s.u, u0[n]);
            v92_dec_put(&d, u0[n], NULL);
        }
        for (n = 12; n < V92_DEC_DELAY; n++)
            v92_dec_put(&d, v92_enc_symbol(&e, NULL), NULL);
        CHECK_EQ_I(g_nrx, 21);
        for (i = 0, bad = 0; i < ones; i++) if (!g_rx[i]) bad++;
        CHECK_EQ_I(bad, 0);
    }
}

/* ---- noiseless round trips ------------------------------------------------ */

typedef struct { uint32_t seed; } pick_t;
static int pick_rand(void *user, int i, const int16_t *eta, int n)
{
    pick_t *p = (pick_t *)user;
    (void)i; (void)eta;
    return (int)(tu_lcg(&p->seed) % (uint32_t)n);
}

static void make_map2(v92_map_t *m, int tr)
{
    /* two sets, uneven moduli: as test_enc.c test_invariants */
    static const uint8_t M[12] = { 7, 5, 8, 4, 6, 3, 7, 6, 5, 8, 6, 8 };
    int e0;
    tu_map_uniform(m, 30, tr, M, 8, 50);
    m->cidx[1] = m->cidx[4] = 1;
    m->lc[1] = 6;
    for (e0 = 0; e0 < 6; e0++) m->pt[1][e0] = (uint16_t)(40 + 90 * e0 + e0 * e0);
}

/* sign = -1 inverts the line. skip = bits not compared at the start. */
static void run_clean(int tr, int randpick, int sign, int hard, int skip)
{
    v92_map_t m;
    v92_enc_t e;
    v92_dec_t d;
    pick_t pk;
    int n, frames = 400;

    make_map2(&m, tr);
    g_seed = 77u + (uint32_t)tr; g_ntx = g_nrx = 0;
    pk.seed = 3;
    CHECK_EQ_I(v92_enc_init(&e, &m, NULL, get_rand, NULL), 0);
    if (randpick) v92_enc_set_pick(&e, pick_rand, &pk);
    CHECK_EQ_I(v92_dec_init(&d, &m, put_bit, NULL), 0);
    if (hard) v92_dec_set_hard(&d, 1);
    for (n = 0; n < 12 * frames; n++)
        v92_dec_put(&d, sign * v92_enc_symbol(&e, NULL), NULL);
    if (!hard) {
        CHECK_EQ_I(g_nrx, 30 * (frames - (V92_DEC_DELAY + 11) / 12 + 1));
        v92_dec_flush(&d);
    }
    CHECK_EQ_I(g_ntx, 30 * frames);
    CHECK_EQ_I(g_nrx, 30 * frames);
    CHECK_EQ_I(count_diff(skip, 30 * frames), 0);
    CHECK_EQ_I(d.frames, frames);
    if (sign > 0) CHECK_EQ_I(d.bad_frames, 0);
    if (!hard) CHECK_EQ_I(v92_dec_quality(&d), 0);
}

static void test_clean(void)
{
    int tr;
    for (tr = 0; tr < 3; tr++) {
        run_clean(tr, 0, 1, 0, 0);
        run_clean(tr, 1, 1, 0, 0);     /* any member of the class decodes */
        run_clean(tr, 1, 1, 1, 0);     /* hard decisions */
        /* inverted line: the differential sign of 6.4.1 takes one frame to
         * settle, the descrambler 23 more bits, and the trellis decoder was
         * started in the wrong state for the inverted sequence: allow four
         * data frames */
        run_clean(tr, 1, -1, 1, 4 * 30);
        run_clean(tr, 1, -1, 0, 4 * 30);
    }
}

/* ---- error correction ----------------------------------------------------- */

/* A single symbol pushed 60 % of the way to its neighbour is a symbol error
 * for the slicer; the trellis decoder corrects it (the parity of the index
 * sum alone already detects a single step). */
static void test_single_error(void)
{
    v92_map_t m;
    v92_enc_t e;
    v92_dec_t dv, dh;
    static uint8_t rxv[MAXBITS];
    int tr, n, nv, errs_h, errs_v, i;

    for (tr = 0; tr < 3; tr++) {
        make_map2(&m, tr);
        g_seed = 1000u + (uint32_t)tr; g_ntx = 0;
        CHECK_EQ_I(v92_enc_init(&e, &m, NULL, get_rand, NULL), 0);
        CHECK_EQ_I(v92_dec_init(&dv, &m, put_bit, NULL), 0);
        CHECK_EQ_I(v92_dec_init(&dh, &m, put_bit, NULL), 0);
        v92_dec_set_hard(&dh, 1);
        /* Viterbi run, keeping its output */
        g_nrx = 0;
        {
            v92_enc_t e2 = e;
            uint32_t seed2 = g_seed;
            int ntx2 = g_ntx;
            for (n = 0; n < 12 * 300; n++) {
                int32_t u = v92_enc_symbol(&e, NULL);
                if (n % 240 == 100 + (n / 240) % 12) u += 60;   /* spacing 100 or ~90 */
                v92_dec_put(&dv, u, NULL);
            }
            v92_dec_flush(&dv);
            nv = g_nrx;
            memcpy(rxv, g_rx, (size_t)nv);
            /* same symbols through the slicer */
            g_seed = seed2; g_ntx = ntx2; g_nrx = 0;
            for (n = 0; n < 12 * 300; n++) {
                int32_t u = v92_enc_symbol(&e2, NULL);
                if (n % 240 == 100 + (n / 240) % 12) u += 60;
                v92_dec_put(&dh, u, NULL);
            }
        }
        CHECK_EQ_I(nv, 30 * 300);
        CHECK_EQ_I(g_nrx, 30 * 300);
        errs_h = count_diff(0, 30 * 300);
        for (i = 0, errs_v = 0; i < nv; i++) if (rxv[i] != g_tx[i]) errs_v++;
        CHECK(errs_h > 15);            /* 15 damaged symbols, each a frame of errors */
        CHECK_EQ_I(errs_v, 0);
        CHECK_EQ_I(dv.bad_frames, 0);
        CHECK(v92_dec_quality(&dv) > 0);
    }
}

/* ---- loss of alignment shows in the quality figure ------------------------ */

static void test_quality(void)
{
    v92_map_t m;
    v92_enc_t e;
    v92_dec_t d;
    int n;
    uint32_t q_ok, q_slip;

    make_map2(&m, 0);
    g_seed = 5; g_ntx = g_nrx = 0;
    CHECK_EQ_I(v92_enc_init(&e, &m, NULL, get_rand, NULL), 0);
    CHECK_EQ_I(v92_dec_init(&d, &m, put_bit, NULL), 0);
    for (n = 0; n < 2400; n++) v92_dec_put(&d, v92_enc_symbol(&e, NULL) + (n & 1 ? 7 : -7), NULL);
    q_ok = v92_dec_quality(&d);
    CHECK(q_ok >= 30 && q_ok <= 60);           /* 7^2 = 49 */
    (void)v92_enc_symbol(&e, NULL);            /* drop one symbol: frame slip */
    for (n = 0; n < 2400; n++) v92_dec_put(&d, v92_enc_symbol(&e, NULL), NULL);
    q_slip = v92_dec_quality(&d);
    CHECK(q_slip > 10 * q_ok);
}

/* ---- a slip (0.9.0, #68): v92_dec_fit tells the numbering, v92_dec_erase
 * takes a dropped symbol's place -------------------------------------------- */

static uint32_t fit3(const v92_dec_t *d, const int32_t *y, int i0, uint32_t f[3])
{
    f[0] = v92_dec_fit(d, y, 192, i0 % 12);             /* as numbered */
    f[1] = v92_dec_fit(d, y, 192, (i0 + 1) % 12);       /* a symbol later */
    f[2] = v92_dec_fit(d, y, 192, (i0 + 11) % 12);      /* a symbol earlier */
    return f[0];
}

static void test_slip(void)
{
    enum { N = 12 * 300, P = 12 * 100 + 5 };
    static int32_t ys[N];
    v92_map_t m;
    v92_enc_t e;
    v92_dec_t d;
    uint32_t f[3];
    int tr, hard, n, err_frame, err_rest;

    for (tr = 0; tr < 3; tr++)
        for (hard = 0; hard < 2; hard++) {
            make_map2(&m, tr);
            g_seed = 2000u + (uint32_t)tr; g_ntx = g_nrx = 0;
            CHECK_EQ_I(v92_enc_init(&e, &m, NULL, get_rand, NULL), 0);
            CHECK_EQ_I(v92_dec_init(&d, &m, put_bit, NULL), 0);
            if (hard) v92_dec_set_hard(&d, 1);
            for (n = 0; n < N; n++) ys[n] = v92_enc_symbol(&e, NULL) + (n & 1 ? 7 : -7);
            /* in step: the numbering in use fits best, by far */
            fit3(&d, ys + 605, 605, f);
            CHECK((uint64_t)f[0] * 8 < (uint64_t)f[1] * 7 && (uint64_t)f[0] * 8 < (uint64_t)f[2] * 7);
            CHECK(f[0] >= 4 * 30 && f[0] <= 4 * 60);    /* four symbols of 7^2 */
            CHECK_EQ_I(v92_dec_fit(&d, ys, 9, 0), 0xFFFFFFFF);    /* no frame past the settling */
            /* symbol P dropped: what follows is a symbol later than numbered */
            fit3(&d, ys + P + 1, P, f);
            CHECK((uint64_t)f[1] * 8 < (uint64_t)f[0] * 7 && (uint64_t)f[1] * 8 < (uint64_t)f[2] * 7);
            /* ... and decoded with an erasure in its place: P's data frame
             * alone wrong (and the descrambler's memory of it, 23 bits) */
            for (n = 0; n < N; n++) {
                if (n == P) v92_dec_erase(&d);
                else v92_dec_put(&d, ys[n], NULL);
            }
            if (!hard) v92_dec_flush(&d);
            CHECK_EQ_I(g_nrx, 30 * 300);
            CHECK_EQ_I(d.frames, 300);
            err_frame = count_diff(30 * (P / 12), 30 * (P / 12 + 1) + 23);
            err_rest = count_diff(0, 30 * (P / 12)) + count_diff(30 * (P / 12 + 1) + 23, 30 * 300);
            CHECK(err_frame <= 30 + 23);
            CHECK_EQ_I(err_rest, 0);
            /* without it, every later frame decoded out of step */
            g_seed = 2000u + (uint32_t)tr; g_ntx = g_nrx = 0;
            CHECK_EQ_I(v92_enc_init(&e, &m, NULL, get_rand, NULL), 0);
            CHECK_EQ_I(v92_dec_init(&d, &m, put_bit, NULL), 0);
            if (hard) v92_dec_set_hard(&d, 1);
            for (n = 0; n < N; n++) {
                int32_t u = v92_enc_symbol(&e, NULL) + (n & 1 ? 7 : -7);
                if (n != P) v92_dec_put(&d, u, NULL);
            }
            if (!hard) v92_dec_flush(&d);
            CHECK(count_diff(30 * (P / 12 + 1) + 23, g_nrx < 30 * 300 ? g_nrx : 30 * 300) > 1000);
            if (tr == 0) printf("  slip: trellis %d %s: the erased frame %d bits wrong, the rest %d\n",
                                16 << tr, hard ? "hard" : "soft", err_frame, err_rest);
        }
}

static void test_init(void)
{
    v92_map_t m;
    v92_dec_t d;
    int tr;
    for (tr = 0; tr < 3; tr++) {
        make_map2(&m, tr);
        CHECK_EQ_I(v92_dec_init(&d, &m, put_bit, NULL), 0);
        CHECK_EQ_I(d.nstates, 16 << tr);
        CHECK_EQ_I(d.nin, 4 << tr);
    }
    m.K = 31;
    CHECK_EQ_I(v92_dec_init(&d, &m, put_bit, NULL), V92_ERR_RANGE);
}

/* ---- one trellis step against its plain form ------------------------------- */

/* 6.4.2 with no shortcut: the better of the two residue pairs of each 2D
 * subset, the best pair of 2D subsets for each label, the best branch into
 * each state, the first of equal ones everywhere. m: the class metrics of the
 * frame's four symbols; pm: in and out. Returns the least new metric */
static uint32_t plain_step(const v92_dec_t *d, uint32_t m[4][4], uint32_t pm[64], uint8_t prev[64], uint8_t res[64])
{
    uint32_t m2[2][8], lm[32], npm[64], least = 0xFFFFFFFFu;
    uint8_t r2[2][8], lr[32];
    unsigned hf, s, j, n;
    for (hf = 0; hf < 2; hf++)
        for (s = 0; s < 8; s++)
            for (j = 0; j < 2; j++) {
                unsigned r = d->subres[s][j];
                uint32_t v = m[2 * hf][r & 3] + m[2 * hf + 1][r >> 2];
                if (j == 0 || v < m2[hf][s]) { m2[hf][s] = v; r2[hf][s] = (uint8_t)r; }
            }
    for (j = 0; j < 32; j++) { lm[j] = 0xFFFFFFFFu; lr[j] = 0xFF; }
    for (n = 0; n < 64; n++) {
        uint32_t v = m2[0][n >> 3] + m2[1][n & 7];
        j = d->pairlab[n];
        if (v < lm[j]) { lm[j] = v; lr[j] = (uint8_t)(r2[0][n >> 3] | r2[1][n & 7] << 4); }
    }
    for (s = 0; s < d->nstates; s++) {
        npm[s] = 0xFFFFFFFFu;
        for (j = 0; j < d->nin; j++) {
            const uint8_t *b = d->pred[s][j];
            uint32_t v = pm[b[0]] + lm[b[1]];
            if (v < npm[s]) { npm[s] = v; prev[s] = b[0]; res[s] = lr[b[1]]; }
        }
        if (npm[s] < least) least = npm[s];
    }
    for (s = 0; s < d->nstates; s++) pm[s] = npm[s] - least > 0x7FFFFFFFu ? 0x7FFFFFFFu : npm[s] - least;
    return least;
}

/* what the newest step decided, from the first of the best states: 1 if the
 * frame of Ki it delivered is that */
static int delivered(const v92_dec_t *d, const v92_map_t *m, const uint32_t pm[64])
{
    unsigned st = 0, s, n, slot = (d->head + V92_VIT_DEPTH - 1u) % V92_VIT_DEPTH;
    int k, ok = 1;
    for (s = 1; s < d->nstates; s++) if (pm[s] < pm[st]) st = s;
    for (n = 1; n < V92_VIT_DEPTH; n++) { st = d->hist[slot].prev[st]; slot = (slot + V92_VIT_DEPTH - 1u) % V92_VIT_DEPTH; }
    for (k = 0; k < 4; k++) {
        int i = (d->i_out + 8 + k) % 12;
        ok &= d->ki[i] == v92_eta_to_k(m, i, d->hist[slot].idx[k][(d->hist[slot].res[st] >> (2 * k)) & 3]);
    }
    return ok;
}

/* the decoder's metrics, predecessors, residue classes, error average and
 * decisions after every frame, and v92_dec_fit's sum, the same as the plain form's: in
 * noise, with metrics that tie (the points' own grid), erasures, clipped
 * distances and classes without a point */
static void test_step(void)
{
    int tr, set, n, k, frames = 0, bad = 0, badfit = 0, nolab = 0;
    for (tr = 0; tr < 3; tr++)
        for (set = 0; set < 4; set++) {
            static const uint8_t M2[12] = { 2, 2, 2, 1, 2, 2, 2, 1, 2, 2, 2, 1 };
            enum { FIT = 4 * 40 };
            int32_t y[FIT];
            v92_map_t m;
            v92_dec_t d;
            uint32_t pm[64], avg = 0, rs = 40u + (uint32_t)(4 * tr + set);
            uint64_t sum = 0;
            make_map2(&m, tr);
            if (set == 3) tu_map_uniform(&m, 9, tr, M2, 1, 3000);     /* 2 points: two classes have none */
            CHECK_EQ_I(v92_dec_init(&d, &m, put_bit, NULL), 0);
            nolab += tu_labels_without_pair(d.pairlab, d.nlab);
            memcpy(pm, d.pm, sizeof pm);
            for (n = 0; n < 4 * 1500; n++) {
                unsigned slot = d.head;
                uint32_t r = tu_lcg(&rs);
                if (r % 29 == 0) v92_dec_erase(&d);
                else v92_dec_put(&d, set == 0 ? (int32_t)(r % 1601) - 800 : set == 1 ? ((int32_t)(r % 33) - 16) * 50
                                   : set == 2 ? (int32_t)(r % 0x200001) - 0x100000 : ((int32_t)(r % 5) - 2) * 3000, NULL);
                if (n % 4 == 3) {
                    uint8_t prev[64], res[64];
                    uint32_t g = plain_step(&d, d.m, pm, prev, res) >> 2;
                    if (g > 1u << 25) g = 1u << 25;
                    avg = avg - (avg >> 6) + g;
                    frames++;
                    if (memcmp(pm, d.pm, d.nstates * sizeof pm[0]) || memcmp(prev, d.hist[slot].prev, d.nstates)
                        || memcmp(res, d.hist[slot].res, d.nstates) || avg != d.err_avg
                        || (d.nsteps >= V92_VIT_DEPTH && !delivered(&d, &m, pm))) bad++;
                }
            }
            /* the fit, from any state, over the last of the same kind of input */
            CHECK_EQ_I(v92_dec_init(&d, &m, put_bit, NULL), 0);
            v92_dec_any_start(&d);
            memcpy(pm, d.pm, sizeof pm);
            for (n = 0; n < FIT; n++) {
                y[n] = set == 2 ? (int32_t)(tu_lcg(&rs) % 0x200001) - 0x100000 : ((int32_t)(tu_lcg(&rs) % 33) - 16) * 50;
                v92_dec_put(&d, y[n], NULL);
                if (n % 4 == 3) {
                    uint8_t prev[64], res[64];
                    uint32_t g = plain_step(&d, d.m, pm, prev, res);
                    if (n / 4 >= V92_FIT_SETTLE) sum += g;
                }
            }
            k = FIT / 4 - V92_FIT_SETTLE;
            if (v92_dec_fit(&d, y, FIT, 0) != (uint32_t)(sum / (unsigned)k)) badfit++;
        }
    printf("  step: %d frames, %d not as the plain form; %d fits of 12 not; %d labels without a pair\n", frames, bad, badfit, nolab);
    CHECK(bad == 0);
    CHECK(badfit == 0);
    CHECK(nolab == 0);
}

static uint8_t g_fr[MAXBITS];
static int g_nfr, g_fr_odd;
static void put_frame(void *u, const uint8_t *bits, int nbits)
{
    int i;
    (void)u;
    if (nbits != 30) g_fr_odd++;
    for (i = 0; i < nbits; i++) {
        if (bits[i] > 1) g_fr_odd++;
        if (g_nfr < MAXBITS) g_fr[g_nfr] = bits[i];
        g_nfr++;
    }
}

/* frame mode (v92_dec_set_frame): the bits of put(), K a call and put()
 * not called, descrambled or not, on a line with errors */
static void test_frame(void)
{
    int tr, desc;
    for (tr = 0; tr < 3; tr++)
        for (desc = 0; desc < 2; desc++) {
            v92_map_t m;
            v92_enc_t e;
            v92_dec_t db, df;
            uint32_t ns = 5u + (uint32_t)tr;
            int n, frames = 300;
            make_map2(&m, tr);
            g_seed = 91u + (uint32_t)tr; g_ntx = g_nrx = g_nfr = g_fr_odd = 0;
            CHECK_EQ_I(v92_enc_init(&e, &m, NULL, get_rand, NULL), 0);
            CHECK_EQ_I(v92_dec_init(&db, &m, put_bit, NULL), 0);
            CHECK_EQ_I(v92_dec_init(&df, &m, put_bit, NULL), 0);
            v92_dec_set_frame(&df, put_frame);
            v92_dec_set_descramble(&db, desc);
            v92_dec_set_descramble(&df, desc);
            for (n = 0; n < 12 * frames; n++) {
                int32_t y = v92_enc_symbol(&e, NULL) + (int32_t)(tu_lcg(&ns) % 1201) - 600;
                v92_dec_put(&db, y, NULL);
                v92_dec_put(&df, y, NULL);
            }
            v92_dec_flush(&db);
            v92_dec_flush(&df);
            CHECK_EQ_I(g_nrx, 30 * frames);
            CHECK_EQ_I(g_nfr, g_nrx);
            CHECK_EQ_I(g_fr_odd, 0);
            CHECK(memcmp(g_rx, g_fr, (size_t)g_nrx) == 0);
            CHECK_EQ_I(df.frames, db.frames);
            CHECK_EQ_I(df.bad_frames, db.bad_frames);
            if (desc) CHECK(count_diff(0, 30 * frames) > 0);   /* the line had errors */
        }
}

int main(void)
{
    test_slice();
    test_worked();
    test_clean();
    test_single_error();
    test_quality();
    test_slip();
    test_init();
    test_frame();
    test_step();
    T_REPORT("test_dec");
}
