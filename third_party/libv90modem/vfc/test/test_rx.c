/* v90d/vfc: the receiver (spec 7.5, 7.7).
 *   - the decoder on points: vfc_p9's answerer data (GPA, then GPC) back to
 *     its bits; the Courier caller's own data of vfc_p7 descrambles to ones;
 *     with noise on the points, the Viterbi decoder against hard decisions;
 *     out of step (each rate's points, their cosets at random): what the
 *     link supervisor's DEAD reads (vfc.h vfc_dead_db10);
 *   - the whole receiver over a simulated line (sim/v32line: delay, loss,
 *     noise, a carrier offset, a clock offset, G.711): a test transmitter
 *     sends S, S-bar, known 4-point symbols and data; the receiver finds
 *     S-bar, trains on the known symbols and decodes the data; then the
 *     transmitter clears down as a Courier does (vfc/README.md): one point
 *     CD_PRE symbols, a reversal, and R with no rate (VFC_RATE_NONE) on
 *     4-point differential symbols through its start-up scrambler, which
 *     vfc_rx_data must report within CD_HEAR symbols of its R, and never
 *     before. Each rate over the line too: clean, with the noise its
 *     start-up estimate needs to offer it (vfc.h vfc_need_db10), and 2.5 dB
 *     more: none wrong (errors begin 3 to 5 dB under the need, README.md
 *     "Rates"). */
#include "test.h"
#include "tv.h"
#include "vfc_priv.h"
#include "v32line.h"
#include "noise.h"

static v34_params_t sh;

/* ---- the decoder on points ---- */

typedef struct { uint8_t *b; int n, max, switch_at; vfc_rx_t *r; } sink_t;
static void put_bit(void *u, int bit)
{
    sink_t *s = u;
    if (s->n < s->max) s->b[s->n] = (uint8_t)bit;
    s->n++;
    if (s->switch_at && s->n == s->switch_at) s->r->scr.tap = 18;     /* GPC from here on */
}

#define P9_BITS 28728
#define P9_HALF 14364
static uint8_t p9_src[P9_BITS], got[200000];

static void p9_bits(void)
{
    int h, i, n = 0;
    for (h = 0; h < 2; h++) {
        int end = (h + 1) * P9_HALF;
        for (i = 0; i < 1000; i++) p9_src[n++] = 1;
        for (i = 0; i < 30; i++)
            n = tv_async(p9_src, n, h ? "VFC-TEST GPC 0123456789 libv90modem\r\n" : "VFC-TEST GPA 0123456789 libv90modem\r\n");
        while (n < end) p9_src[n++] = 1;
    }
}

static void test_p9_points(void)
{
    static vfc_pt_t pts[7000];
    static vfc_rx_t r;
    int np = tv_points("vfc_data14400_p9.txt", pts, 7000), i, bad = 0, rot;
    sink_t s;
    printf("decoder: vfc_p9's points back to its bits (GPA, then GPC)\n");
    p9_bits();
    for (rot = 0; rot < 4; rot++) {
        /* any rotation by 90 degrees: the same bits (spec 7.5) */
        memset(&s, 0, sizeof s); s.b = got; s.max = (int)sizeof got; s.switch_at = P9_HALF; s.r = &r;
        vfc_rx_init(&r, &sh, V34_GPA, put_bit, &s);
        for (i = 0; i < np; i++) {
            int x = pts[i].x, y = pts[i].y, k, t;
            for (k = 0; k < rot; k++) { t = x; x = -y; y = t; }
            vfc_rx_put_point(&r, x * 256, y * 256);
        }
        vfc_rx_flush(&r);
        CHECK_EQ_I(s.n, P9_BITS);
        CHECK_EQ_I(r.viol, 0);
        CHECK_EQ_I(r.shell_bad, 0);
        CHECK_EQ_I(r.frames, np / 8);
        /* the first symbol's two bits have no reference, and the 23 after
         * them pass the descrambler: from bit 25 on, every bit */
        bad = 0;
        for (i = 25; i < P9_BITS; i++) bad += got[i] != p9_src[i];
        CHECK_EQ_I(bad, 0);
    }
}

static void test_p7_points(void)
{
    static vfc_pt_t pts[7000];
    static vfc_rx_t r;
    int np = tv_points("vfc_data14400_p7.txt", pts, 7000), i, zeros = 0;
    sink_t s;
    printf("decoder: the Courier caller's data (vfc_p7, GPC) is all ones\n");
    CHECK_EQ_I(np, 6848);
    memset(&s, 0, sizeof s); s.b = got; s.max = (int)sizeof got;
    vfc_rx_init(&r, &sh, V34_GPC, put_bit, &s);
    for (i = 0; i < np; i++) vfc_rx_put_point(&r, pts[i].x * 256, pts[i].y * 256);
    vfc_rx_flush(&r);
    CHECK_EQ_I(r.viol, 0);
    CHECK_EQ_I(r.shell_bad, 0);
    CHECK_EQ_I(s.n, (np / 40) * 168 + 33);     /* 171 superframes and a frame 0 (K 17) */
    for (i = 25; i < s.n; i++) zeros += got[i] == 0;
    CHECK_EQ_I(zeros, 0);
}

/* the same points with Gaussian noise: hard decisions err, the trellis
 * code corrects (spec 7.5: a Viterbi decoder adds margin) */
static void test_noisy_points(void)
{
    static vfc_pt_t pts[7000];
    static vfc_rx_t r;
    int np = tv_points("vfc_data14400_p9.txt", pts, 7000), i, k, hard_err = 0, bad;
    static const int sig100[2] = { 40, 45 };
    sink_t s;
    rng_t g;
    printf("decoder: noisy points, Viterbi against hard decisions\n");
    for (k = 0; k < 2; k++) {
        double sigma = sig100[k] / 100.0;
        rng_seed(&g, 7u + (unsigned)k);
        memset(&s, 0, sizeof s); s.b = got; s.max = (int)sizeof got; s.switch_at = P9_HALF; s.r = &r;
        vfc_rx_init(&r, &sh, V34_GPA, put_bit, &s);
        hard_err = 0;
        for (i = 0; i < np; i++) {
            double nx = rng_gauss(&g) * sigma, ny = rng_gauss(&g) * sigma;
            int32_t X = (int32_t)lround((pts[i].x + nx) * 256), Y = (int32_t)lround((pts[i].y + ny) * 256);
            int hx = (int)floor((pts[i].x + nx) / 2) * 2 + 1, hy = (int)floor((pts[i].y + ny) / 2) * 2 + 1;
            hard_err += hx != pts[i].x || hy != pts[i].y;
            vfc_rx_put_point(&r, X, Y);
        }
        vfc_rx_flush(&r);
        bad = 0;
        for (i = 25; i < P9_BITS; i++) bad += got[i] != p9_src[i];
        printf("  sigma %.2f: %d of %d hard decisions wrong, %d trellis violations; %d bits wrong after Viterbi\n",
               sigma, hard_err, np, (int)r.viol, bad);
        CHECK(hard_err > 100);
        CHECK(r.viol > 0);
        CHECK_EQ_I(bad, 0);
    }
}

/* out of step: what the decoder reads of a signal it cannot follow (one
 * whose symbols are not the rate's points: a far modem's slip, or its
 * timing lost), as Gaussian points of the rate's mean power; and of the
 * rate's own points in cosets at random (no trellis path), which reads
 * higher. Both against vfc_dead_db10 and vfc_limit_db10 */
static int rnd_bit(void *u) { uint32_t *x = u; *x = *x * 1103515245u + 12345u; return (int)((*x >> 16) & 1u); }
static void put_none(void *u, int b) { (void)u; (void)b; }
static void test_out_of_step(void)
{
    unsigned i, kind;
    printf("decoder: out of step at each rate (vfc_dead_db10)\n");
    for (i = 0; i < VFC_NRATES; i++)
        for (kind = 0; kind < 2; kind++) {
            static v34_params_t rsh;
            static vfc_enc_t e;
            static vfc_rx_t r;
            const vfc_rate_t *rt = &vfc_rates[i];
            uint32_t seed = 99u + i, cs = 7u + i;
            double sd = sqrt(22.5556 / 2) * 32768.0 / rt->scale;     /* the rate's power, units */
            int n, lo = 1000, hi = -1000;
            long sum = 0;
            rng_t g;
            rng_seed(&g, 3u + i);
            vfc_shell_init(&rsh, rt);
            vfc_enc_init(&e, &rsh, rt, V34_GPC, rnd_bit, &seed);
            vfc_rx_init(&r, &rsh, V34_GPC, put_none, NULL);
            vfc_rx_data_begin(&r, rt);
            for (n = 0; n < 6000; n++) {
                if (kind == 0) {
                    /* y drawn first, then x, in their own statements: as two
                     * arguments of one call the order was the compiler's (gcc
                     * on x86-64 drew y first, clang x; the golden is gcc's) */
                    double gy = rng_gauss(&g), gx = rng_gauss(&g);
                    vfc_rx_put_point(&r, (int32_t)lround(gx * sd * 256), (int32_t)lround(gy * sd * 256));
                } else {
                    vfc_pt_t p = vfc_enc_symbol(&e), q;
                    cs = cs * 1103515245u + 12345u;
                    q = vfc_point((unsigned)vfc_pair(p.x, p.y), cs >> 29);
                    vfc_rx_put_point(&r, q.x * 256, q.y * 256);
                }
                if (n >= 2000) {
                    int d = vfc_rx_data_snr_db10(&r);
                    if (d < lo) lo = d;
                    if (d > hi) hi = d;
                    sum += d;
                }
            }
            printf("  %5u, %s: %.1f to %.1f dB, mean %.1f (dead under %.1f, the limit %.1f)\n", rt->bps,
                   kind ? "its points, cosets at random" : "Gaussian", lo / 10.0, hi / 10.0, sum / 4000 / 10.0,
                   vfc_dead_db10(rt->bps) / 10.0, vfc_limit_db10(rt->bps) / 10.0);
            if (kind == 0) CHECK(sum / 4000 <= vfc_dead_db10(rt->bps));
            CHECK(hi < vfc_limit_db10(rt->bps));
        }
}

/* ---- the whole receiver over a line ---- */

#define N_S     420
#define N_SBAR  17
#define N_KNOWN 1500
#define N_DATA  20000
#define CD_PRE  57
#define N_CD    1200
#define CD_HEAR 100

typedef struct {
    vfc_mod_t m;
    vfc_enc_t e;
    uint32_t  lfsr;
    int       k;            /* symbols pushed */
    uint8_t  *q;            /* the known symbols */
    const uint8_t *bits; int nbits, bi;
    v34_scr_t cs;           /* the cleardown's: the start-up scrambler */
    unsigned  cq;           /* its last symbol */
} caller_t;

static int caller_bit(void *u) { caller_t *c = u; return c->bi < c->nbits ? c->bits[c->bi++] : (c->bi++, 1); }

/* the cleardown's symbol i: CD_PRE of one point, its reversal, then R with
 * no rate, B0 first, through the start-up scrambler on the training's
 * differential map (spec 5.2: 00 +3, 10 0, 11 +1, 01 +2) */
static unsigned cleardown_q(caller_t *c, int i)
{
    static const uint8_t step[4] = { 3, 0, 2, 1 };     /* [first | second << 1] */
    unsigned j, b = 0;
    if (i == 0) { c->cq = 0; v34_scr_init(&c->cs, V34_GPC); }
    if (i < CD_PRE) return c->cq;
    if (i == CD_PRE) return c->cq = (c->cq + 2u) & 3u;
    for (j = 0; j < 2; j++) {
        unsigned bit = (unsigned)(2 * (i - CD_PRE - 1) + (int)j) % 16u;
        b |= (unsigned)vfc_scr_startup(&c->cs, (int)((VFC_RATE_NONE >> bit) & 1u)) << j;
    }
    return c->cq = (c->cq + step[b]) & 3u;
}

static double caller_tick(void *u, double rx)
{
    caller_t *c = u;
    (void)rx;
    while (vfc_mod_want(&c->m)) {
        int k = c->k++;
        if (k < N_S) vfc_mod_push_q(&c->m, (unsigned)k & 1u);
        else if (k < N_S + N_SBAR) vfc_mod_push_q(&c->m, 2u + ((unsigned)(k - N_S) & 1u));
        else if (k < N_S + N_SBAR + N_KNOWN) vfc_mod_push_q(&c->m, c->q[k - N_S - N_SBAR]);
        else if (k < N_S + N_SBAR + N_KNOWN + N_DATA) vfc_mod_push_pt(&c->m, c->e.rate, vfc_enc_symbol(&c->e), 1);
        else if (k < N_S + N_SBAR + N_KNOWN + N_DATA + N_CD) vfc_mod_push_q(&c->m, cleardown_q(c, k - (N_S + N_SBAR + N_KNOWN + N_DATA)));
        else break;
    }
    return vfc_mod_out(&c->m);
}

typedef struct { const char *name; double noise, foff, ppm, loss; int mulaw, delay; int max_bad; unsigned rate; } line_case;

static void test_line(const line_case *lc, int rockwell)
{
    static uint8_t q[N_KNOWN], tx_bits[200000];
    static caller_t c;
    static vfc_rx_t r;
    static v32line_t line;
    static v34_params_t lsh;
    const vfc_rate_t *rt = &vfc_rates[lc->rate];
    v32line_cfg cfg;
    sink_t s;
    uint32_t lfsr = 0x1234567u;
    int i, n, synced = 0, nsym, bad = 0, cmp, snr = 0, heard = -1;
    uint32_t viol = 0, shell_bad = 0;
    const int r_at = N_KNOWN + N_DATA + CD_PRE + 1;       /* the receiver's symbol of its first R */
    int total = (N_S + N_SBAR + N_KNOWN + N_DATA + N_CD + 600) * 7 / 3;
    printf("line %s: %u bit/s, %.1f dBm0 noise, %.1f Hz, %.0f ppm, %s\n", lc->name, rt->bps, lc->noise, lc->foff, lc->ppm,
           lc->mulaw ? "mu-law" : "linear");
    vfc_shell_init(&lsh, rt);
    for (i = 0; i < N_KNOWN; i++) { lfsr = lfsr * 1103515245u + 12345u; q[i] = (uint8_t)(lfsr >> 29 & 3u); }
    for (i = 0; i < (int)sizeof tx_bits; i++) { lfsr = lfsr * 1103515245u + 12345u; tx_bits[i] = (uint8_t)(lfsr >> 30 & 1u); }
    memset(&c, 0, sizeof c);
    vfc_mod_init(&c.m, 4096);
    if (rockwell) vfc_mod_rockwell(&c.m);
    c.q = q; c.bits = tx_bits; c.nbits = (int)sizeof tx_bits;
    vfc_enc_init(&c.e, &lsh, rt, V34_GPC, caller_bit, &c);
    memset(&cfg, 0, sizeof cfg);
    cfg.loss_db = lc->loss; cfg.delay = lc->delay; cfg.mulaw = lc->mulaw;
    cfg.near_db = cfg.far_db = cfg.c_near_db = cfg.c_far_db = 300;
    cfg.noise_a_dbm0 = lc->noise; cfg.noise_c_dbm0 = -300;
    cfg.freq_offset = lc->foff; cfg.ppm = lc->ppm; cfg.seed = 5;
    v32line_init(&line, &cfg);
    memset(&s, 0, sizeof s); s.b = got; s.max = (int)sizeof got;
    vfc_rx_init(&r, &lsh, V34_GPC, put_bit, &s);
    for (n = 0; n < total; n++) {
        int16_t x = v32line_tick(&line, 0, caller_tick, &c);
        if (!synced) {
            if (vfc_rx_sdet(&r, x)) { vfc_rx_sync(&r, 2 * N_SBAR + 1); synced = 1; }
            (void)vfc_rx_tick(&r, x);       /* the input's power for the AGC */
            continue;
        }
        if (!vfc_rx_tick(&r, x)) continue;
        nsym = r.q.nsym - 1;
        if (nsym < N_KNOWN) {
            vfc_rx_known(&r, q[nsym], QRX_EQ | QRX_CARRIER | (nsym > 300 ? QRX_TIMING : 0), nsym < 600 ? 10 : 11);
            if (nsym == N_KNOWN - 1) {
                printf("  trained: %.1f dB\n", vfc_rx_snr_db10(&r) / 10.0);
                vfc_rx_data_begin(&r, rt);
            }
        } else {
            if (vfc_rx_data(&r, QRX_EQ | QRX_CARRIER | QRX_TIMING, 12) && heard < 0) heard = nsym;
            if (nsym == N_KNOWN + N_DATA - 50) { snr = vfc_rx_data_snr_db10(&r); viol = r.viol; shell_bad = r.shell_bad; }
        }
    }
    CHECK(synced);
    cmp = (N_DATA - 200) / 40 * (rt->bps * 7 / 600);
    CHECK(s.n >= cmp);
    if (rockwell) {
        /* Include the handoff from training. The first two differential
         * bits and the following 23 descrambler bits are idle ones. */
        for (i = 0; i < 25 && i < s.n; i++) CHECK_EQ_I(got[i], 1);
        CHECK_EQ_I(shell_bad, 0);
    }
    for (i = rockwell ? 25 : 64; i < cmp && i < s.n; i++) bad += got[i] != tx_bits[i];
    printf("  data: %.1f dB, %d of %d bits wrong, %u trellis violations, %u shell errors\n",
           snr / 10.0, bad, cmp - (rockwell ? 25 : 64), (unsigned)viol, (unsigned)shell_bad);
    CHECK(bad <= lc->max_bad);
    CHECK(snr >= vfc_dead_db10(rt->bps));
    printf("  the cleardown heard %d symbols into its R\n", heard - r_at);
    CHECK(heard >= r_at && heard < r_at + CD_HEAR);
}

/* vfc_rx_pred, the Viterbi decoder's table of predecessors, is the
 * trellis (vfc_trellis_next) backwards, in the order its comment gives */
static void test_pred(void)
{
    unsigned w, sp, n[32] = { 0 }, bad = 0;
    for (w = 0; w < 32; w++)
        for (sp = 0; sp < 4; sp++) {
            unsigned s = sp & 1u, p = sp >> 1, c = (s ^ (w & 1u)) | s << 1 | p << 2, ns = vfc_trellis_next(w, s, p);
            if (n[ns] > 3 || vfc_rx_pred[ns][n[ns]++] != (w << 3 | c)) bad++;
        }
    for (w = 0; w < 32; w++) if (n[w] != 4) bad++;
    printf("trellis backwards (vfc_rx_pred): %u differences\n", bad);
    CHECK_EQ_I(bad, 0);
}

/* points far outside the constellation (a diverged equaliser, a line hit):
 * at 14400 a corner cell outside the 40 points sends the hard decision to a
 * search of every point, whose squared distances must not overflow. What
 * catches that is make check-ubsan; here each rate takes them and goes on */
static void test_far_points(void)
{
    static const int32_t far[][2] = {
        { 1 << 28, 1 << 28 }, { -(1 << 28), 1 << 28 }, { 1 << 20, -(1 << 20) },
        { INT32_MAX, INT32_MAX }, { INT32_MIN, INT32_MIN }, { INT32_MAX, INT32_MIN },
    };
    unsigned i, k;
    printf("decoder: points far outside the constellation at each rate\n");
    for (i = 0; i < VFC_NRATES; i++) {
        static v34_params_t rsh;
        static vfc_rx_t r;
        const vfc_rate_t *rt = &vfc_rates[i];
        vfc_shell_init(&rsh, rt);
        vfc_rx_init(&r, &rsh, V34_GPC, put_none, NULL);
        vfc_rx_data_begin(&r, rt);
        for (k = 0; k < sizeof far / sizeof far[0]; k++) vfc_rx_put_point(&r, far[k][0], far[k][1]);
        CHECK(vfc_rx_data_snr_db10(&r) > -1000);
    }
}

int main(void)
{
    static const line_case lines[] = {
        { "clean",       -70, 0.0,   0, 6, 0, 40, 0, 0 },
        { "noise 21 dB", -44, 0.0,   0, 6, 0, 40, 0, 0 },
        { "noise 17 dB", -40, 0.0,   0, 6, 0, 40, 0, 0 },     /* a quarter of the hard decisions off the trellis */
        { "offsets",     -50, 4.0,  20, 9, 1, 300, 0, 0 },
        { "offsets -",   -50, -6.0, -30, 3, 1, 777, 0, 0 },
    };
    unsigned i;
    vfc_shell_init(&sh, VFC_R14400);
    test_pred();
    test_far_points();
    test_p9_points();
    test_p7_points();
    test_noisy_points();
    test_out_of_step();
    for (i = 0; i < sizeof lines / sizeof lines[0]; i++) test_line(&lines[i], 0);
    /* each rate over 14400: clean, as the start-up needs it (the signal
     * 23.3 dBm0 down: -17.3 sent, 6 dB lost), 2.5 dB under that */
    for (i = 1; i < VFC_NRATES; i++) {
        int need = vfc_need_db10(vfc_rates[i].bps);
        line_case lc[3] = {
            { "clean", -80, 0.0, 0, 6, 0, 40, 0, 0 },
            { "as needed", 0, 1.0, 10, 6, 0, 40, 0, 0 },
            { "2.5 dB under", 0, -2.0, -20, 6, 1, 40, 0, 0 },
        };
        unsigned j;
        lc[1].noise = -23.3 - need / 10.0;
        lc[2].noise = -23.3 - need / 10.0 + 2.5;
        for (j = 0; j < 3; j++) { lc[j].rate = i; test_line(&lc[j], 0); }
    }
    /* Run the Rockwell transmit table through timing recovery, the
     * trellis decoder and cleardown at both top D-Modem rates. */
    for (i = 4; i <= 5; i++) {
        line_case lc = { "Rockwell clock", -80, 0.0, 0, 6, 1, 40, 0, i };
        test_line(&lc, 1);
    }
    T_REPORT("vfc test_rx");
}
