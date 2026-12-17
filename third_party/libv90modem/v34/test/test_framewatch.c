/* The decoder's frame watch (v34_rx_frames_lost, README
 * "Resynchronisation"): it must find the decoder out of step with the
 * encoder's frames after every slip that leaves it so, whatever the rate,
 * trellis or precoder, and never otherwise: not on a clean line, not on
 * noise as bad as the rate's 1e-3 point, not on a burst of garbage, of
 * silence or of noise in place of the signal (the timing kept), and not
 * after a slip of a whole superframe (which leaves every frame where it
 * was).
 *
 * A slip is symbols the decoder never gets (drop: a clock jerk, a sample
 * clock fast) or symbols it gets that the encoder never sent (insert: the
 * fill before a late packet played late). For each it prints the bit error
 * rate after the event and how many symbols after it the watch fired. */
#include "test.h"
#include "testutil.h"

#ifdef TEST_SHORT
#define LONG_SYMS 40000UL
#else
#define LONG_SYMS 200000UL       /* about a minute at 3200 baud */
#endif
#define PRE_SYMS  8000UL
#define POST_SYMS 16000UL        /* 5 s at 3200 baud */

static v34_params_t p;
static v34_tx_t tx;
static v34_rx_t rx;

typedef struct { unsigned S, R; int trellis, pre; const char *name; } cfg_t;
static const int16_t H_STRONG[3][2] = { { -16384, 8192 }, { 3441, -8192 }, { 0, 1720 } };

enum { NONE, DROP, INSERT, BURST, SILENCE, NOISE };
static const char *const KIND[] = { "none", "drop", "insert", "burst", "silence", "noise" };

/* Es/N0 (dB) of the 1e-3 point of the Viterbi decoder, about 3.1 dB per bit
 * per symbol (README "Performance"); with the strong precoder about 6 dB
 * more, found by trying (the whitening filter's gain on white noise, 1 +
 * the sum of the |h(k)|^2, is about 4 dB of it) */
static double snr_1e3(const cfg_t *c)
{
    return 3.1 * c->R / c->S + 2.5 + (c->pre ? 6 : 0);
}

typedef struct { long fired; unsigned long errs, bits; unsigned lost; int before; } res_t;

/* all ones (test_resync's way): whatever is delivered must be ones, so a
 * slip, which adds or removes bits, does not move the reference */
typedef struct { unsigned long n, errs; int on; } ones_t;
static int ones_get(void *u) { (void)u; return 1; }
static void ones_put(void *u, int bit)
{
    ones_t *k = (ones_t *)u;
    if (!k->on) return;
    k->n++;
    if (!(bit & 1)) k->errs++;
}

/* the event of `len` symbols after PRE_SYMS, then `post` symbols; noise
 * `db` above the 1e-3 point */
static res_t run(const cfg_t *c, int kind, unsigned len, unsigned long post, double db)
{
    v34_cfg_t vc;
    ones_t sink;
    res_t r;
    double sigma;
    unsigned long n;

    memset(&vc, 0, sizeof vc);
    vc.symbol_rate = (uint16_t)c->S; vc.data_rate = (uint16_t)c->R; vc.trellis = (uint8_t)c->trellis;
    vc.scrambler = V34_GPA;
    if (c->pre) memcpy(vc.h, H_STRONG, sizeof vc.h);
    CHECK_EQ_I(v34_params_init(&p, &vc), 0);
    sigma = sqrt(p.energy_q8 / 256.0 / (2 * pow(10, (snr_1e3(c) + db) / 10)));
    tu_seed = 0x13579BDFu + len * 7u + (unsigned)kind;
    memset(&sink, 0, sizeof sink);     /* bits counted only after the event */
    v34_tx_init(&tx, &p, ones_get, NULL);
    v34_rx_init(&rx, &p, ones_put, &sink);
    memset(&r, 0, sizeof r);
    r.fired = -1;
    for (n = 0; n < PRE_SYMS; n++) {
        v34_pt_t x;
        v34_tx_symbol(&tx, &x, NULL);
        v34_rx_put(&rx, tu_add_noise(x, sigma), NULL);
    }
    r.before = v34_rx_frames_lost(&rx);
    for (n = 0; n < len; n++) {
        v34_pt_t x, g;
        if (kind != INSERT) v34_tx_symbol(&tx, &x, NULL);
        switch (kind) {
        case BURST:
            g.re = (int16_t)lrint((2 * tu_uniform() - 1) * p.ymax * V34_ONE);
            g.im = (int16_t)lrint((2 * tu_uniform() - 1) * p.ymax * V34_ONE);
            v34_rx_put(&rx, g, NULL);
            break;
        case INSERT: case SILENCE:
            g.re = g.im = 0;
            v34_rx_put(&rx, tu_add_noise(g, sigma), NULL);
            break;
        case NOISE:
            /* noise of the signal's own power in its place */
            g.re = g.im = 0;
            v34_rx_put(&rx, tu_add_noise(g, sqrt(p.energy_q8 / 256.0 / 2)), NULL);
            break;
        default:
            break;      /* DROP: never received */
        }
    }
    for (n = 0; n < post; n++) {
        v34_pt_t x;
        v34_tx_symbol(&tx, &x, NULL);
        v34_rx_put(&rx, tu_add_noise(x, sigma), NULL);
        if (n == 8UL * p.map.P * p.map.J) {
            /* errors counted from a superframe after the event on (the
             * decoder's delay and the burst itself out of the way) */
            sink.on = 1;
        }
        if (r.fired < 0 && v34_rx_frames_lost(&rx)) r.fired = (long)n;
    }
    r.errs = sink.errs; r.bits = sink.n; r.lost = (unsigned)v34_rx_frames_lost(&rx);
    return r;
}

int main(void)
{
    static const cfg_t CFG[] = {
        { 3200, 19200, V34_TRELLIS_16, 0, "16 states" },
        { 3200, 4800, V34_TRELLIS_16, 0, "16 states, no shell mapper" },
        { 2400, 9600, V34_TRELLIS_16, 0, "16 states" },
        { 3429, 33600, V34_TRELLIS_16, 0, "16 states, J = 8" },
        { 3200, 19200, V34_TRELLIS_16, 1, "16 states, strong precoder" },
#ifndef TEST_SHORT              /* (under qemu: the five above) */
        { 3200, 28800, V34_TRELLIS_16, 0, "16 states" },
        { 3000, 24000, V34_TRELLIS_16, 0, "16 states" },
        { 3200, 19200, V34_TRELLIS_32, 0, "32 states" },
        { 3200, 19200, V34_TRELLIS_64, 0, "64 states" },
        { 2743, 24000, V34_TRELLIS_16, 0, "16 states, J = 8" },
        { 2800, 21600, V34_TRELLIS_16, 0, "16 states" },
#endif
    };
    /* slips, in symbols: odd, 4D, mapping frame, half and whole data frame,
     * 10 and 20 ms at 3200 baud, 5 ms (an HT802v2 jerk) */
    static const unsigned SLIP[] = { 1, 2, 3, 6, 8, 16, 32, 40, 64, 128 };
    unsigned ci, si, worst = 0;
    int kind;
    res_t r;

    printf("  frame watch: symbols after the event until v34_rx_frames_lost (- never), BER after it\n");
    for (ci = 0; ci < sizeof CFG / sizeof CFG[0]; ci++) {
        const cfg_t *c = &CFG[ci];
        unsigned sf;
        {
            v34_cfg_t vc;
            memset(&vc, 0, sizeof vc);
            vc.symbol_rate = (uint16_t)c->S; vc.data_rate = (uint16_t)c->R; vc.trellis = (uint8_t)c->trellis;
            CHECK_EQ_I(v34_params_init(&p, &vc), 0);
            sf = 8u * p.map.P * p.map.J;            /* a superframe, symbols */
        }
        printf("  %u/%u, %s (superframe %u symbols), noise 5 dB better than the 1e-3 point:\n", c->S, c->R, c->name, sf);
        /* nothing, then the slips both ways */
        r = run(c, NONE, 0, LONG_SYMS, 5);
        printf("    clean, %lu symbols: watch %s, BER %.1e\n", LONG_SYMS, r.lost ? "FIRED" : "quiet", (double)r.errs / (r.bits ? r.bits : 1));
        CHECK(r.lost == 0 && !r.before);
        CHECK(r.errs == 0);
        for (kind = DROP; kind <= INSERT; kind++) {
            printf("    %-6s", KIND[kind]);
            for (si = 0; si < sizeof SLIP / sizeof SLIP[0]; si++) {
                r = run(c, kind, SLIP[si], POST_SYMS, 5);
                printf(" %u:%ld", SLIP[si], r.fired);
                CHECK(!r.before);
                /* found within 4 s: two windows of the watch (2.6 s at
                 * 3200 baud), three for the 32-state code after a slip of
                 * 6 symbols */
                CHECK(r.fired >= 0 && r.fired < (long)(c->S * 4));
                if (r.fired > (long)worst) worst = (unsigned)r.fired;
            }
            /* a whole superframe: every frame where it was, nothing to find */
            r = run(c, kind, sf, POST_SYMS, 5);
            printf(" superframe:%ld (BER %.1e)\n", r.fired, (double)r.errs / (r.bits ? r.bits : 1));
            CHECK(r.fired < 0 && r.errs == 0);
        }
        /* the timing kept: garbage, silence, noise in place of the signal */
        printf("    timing kept:");
        for (kind = BURST; kind <= NOISE; kind++) {
            static const unsigned LEN[] = { 32, 400, 9600 };
            for (si = 0; si < 3; si++) {
                r = run(c, kind, LEN[si], POST_SYMS, 5);
                printf(" %s %u:%s", KIND[kind], LEN[si], r.lost ? "FIRED" : "quiet");
                CHECK(r.lost == 0);
            }
        }
        printf("\n");
        /* noise as bad as the rate's 1e-3 point, and 2 dB worse */
        r = run(c, NONE, 0, LONG_SYMS, 0);
        printf("    at the 1e-3 point, %lu symbols: watch %s, BER %.1e\n", LONG_SYMS, r.lost ? "FIRED" : "quiet",
               (double)r.errs / (r.bits ? r.bits : 1));
        CHECK(r.lost == 0);
        r = run(c, NONE, 0, LONG_SYMS, -2);
        printf("    2 dB under it: watch %s, BER %.1e\n", r.lost ? "FIRED" : "quiet", (double)r.errs / (r.bits ? r.bits : 1));
        CHECK(r.lost == 0);
    }
    printf("  the slowest find: %u symbols after the slip\n", worst);
    T_REPORT("test_framewatch");
}
