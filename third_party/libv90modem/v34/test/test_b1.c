/* B1's check in the decoder (v34_rx_t.b1_ok): B1 passes if, at some
 * mapping-frame boundary k from ceil(P/2) to P, frames 0..k-1 are at most
 * one bit in eight wrong. V.34 10.1.3.1 makes B1 one data frame of
 * scrambled ones, but that is the sender's duty: nothing in 11.4.1.x.5
 * asks the receiver to check it. A D-Modem build of 2026-11 sends ones for
 * 10 of the 15 mapping frames, then data at the agreed rate with the
 * superframe of a full B1 (dmodem-rt 2026-12, dmrt-11..18): 144 of 1092
 * bits wrong over the whole frame, 14 of 582 over its first 8 frames.
 *
 * For every symbol rate and data rate, with a clean line:
 *  - a full B1 passes at k = P (the whole-frame rule of 0.8.15 and before);
 *  - a B1 of k >= ceil(P/2) frames of ones, then data, passes (b1_ok >= k);
 *  - a B1 of 0 to 2 frames of ones, then data, fails (about half wrong);
 *  - B1 under the other scrambler polynomial (a Courier's, usrb1) fails;
 *  - ones for ceil(P/2) + 1 frames, then noise, passes, where the
 *    whole-frame rule failed: the rule's cost, a B1 garbled late; the
 *    data-mode watches catch such a line after it;
 * and in every case b1_ok is what the rule gives on the decoder's own
 * counts at each frame boundary (the largest k that passed; 0 none). */
#include "test.h"
#include "testutil.h"

static v34_params_t ptx, prx;
static v34_tx_t tx;
static v34_rx_t rx;

typedef struct {
    unsigned b1_ok, P;
    uint32_t bits[17], errs[17];    /* the counts after frame m - 1 (m frames) */
    unsigned seen;                  /* boundaries recorded, 1..P */
    int whole_ok;                   /* the 0.8.15 rule over the whole frame */
} res_t;

/* ones for `ones` mapping frames (P: a full B1), then data; the decoder
 * under the other polynomial if wrong_poly; noise of sigma (in V34_ONE
 * units) on every symbol from mapping frame noise_from on (P or more:
 * none) */
static res_t run(unsigned S, unsigned R, unsigned ones, int wrong_poly,
                 unsigned noise_from, double sigma)
{
    v34_cfg_t c;
    tu_src_t src;
    tu_sink_t sink;
    res_t r;
    unsigned long n, nsym;
    uint32_t frames = 0;

    memset(&r, 0, sizeof r);
    memset(&c, 0, sizeof c);
    c.symbol_rate = (uint16_t)S; c.data_rate = (uint16_t)R;
    c.trellis = V34_TRELLIS_16; c.scrambler = V34_GPA;
    if (v34_params_init(&ptx, &c)) { CHECK(0); return r; }
    c.scrambler = wrong_poly ? V34_GPC : V34_GPA;
    if (v34_params_init(&prx, &c)) { CHECK(0); return r; }
    r.P = ptx.map.P;
    CHECK(r.P <= 16);
    if (r.P > 16) return r;
    tu_pair_init(&src, &sink, 0x5EEDB100u ^ (S * 131 + R + ones));
    tu_seed = 0x0B1B1B1Bu ^ S ^ R;
    v34_tx_init(&tx, &ptx, tu_getbit, &src);
    v34_rx_init(&rx, &prx, tu_putbit, &sink);
    nsym = 3UL * 8 * r.P;               /* B1 and two data frames */
    for (n = 0; n < nsym; n++) {
        v34_pt_t x, t;
        /* the sender's B1 stops after `ones` frames of its first data
         * frame; its frame and superframe timing go on as for a full one */
        if (tx.b1 && tx.pos >= 8 && tx.mf >= ones) tx.b1 = 0;
        v34_tx_symbol(&tx, &x, NULL);
        if (n >= 8UL * noise_from && n < 8UL * r.P) x = tu_add_noise(x, sigma);
        v34_rx_put(&rx, x, &t);
        if (rx.frames != frames) {
            CHECK_EQ_I(rx.frames, frames + 1);
            frames = rx.frames;
            if (frames <= r.P) {
                r.bits[frames] = rx.b1_bits; r.errs[frames] = rx.b1_errors;
                r.seen = frames;
            }
        }
    }
    CHECK_EQ_I(r.seen, r.P);
    CHECK_EQ_I(rx.b1_bits, ptx.map.N);
    r.b1_ok = rx.b1_ok;
    r.whole_ok = rx.b1_errors * 8 <= rx.b1_bits;
    return r;
}

/* the rule, on the counts at each boundary */
static unsigned rule(const res_t *r)
{
    unsigned k, best = 0;
    for (k = (r->P + 1) / 2; k <= r->P; k++)
        if (r->errs[k] * 8 <= r->bits[k]) best = k;
    return best;
}

int main(void)
{
    unsigned s, R, k, cases = 0, late_saved = 0;

    for (s = 0; s < 6; s++) {
        unsigned S = tu_srates[s];
        for (R = tu_min_rate(S); R <= tu_max_rate(S); R += 2400) {
            res_t r = run(S, R, 99, 0, 99, 0);
            unsigned P = r.P, half = (P + 1) / 2;
            /* a full B1: clean, passes at P */
            CHECK_EQ_I(r.b1_ok, P); CHECK_EQ_I(r.errs[P], 0); CHECK(r.whole_ok);
            for (k = 0; k < P; k++) {
                r = run(S, R, k, 0, 99, 0);
                CHECK_EQ_I(r.b1_ok, rule(&r));
                if (k >= half) {
                    CHECK(r.b1_ok >= k);
                    CHECK_EQ_I(r.errs[k], 0);
                }
                if (k <= 2) CHECK_EQ_I(r.b1_ok, 0);
                if (r.b1_ok != rule(&r) || (k >= half && r.b1_ok < k) || (k <= 2 && r.b1_ok))
                    printf("  %u sym/s %u bit/s, %u of %u frames ones: b1_ok %u, rule %u\n",
                           S, R, k, P, r.b1_ok, rule(&r));
                cases++;
            }
            /* the other polynomial: garbage throughout */
            r = run(S, R, 99, 1, 99, 0);
            CHECK_EQ_I(r.b1_ok, 0); CHECK(!r.whole_ok);
            CHECK_EQ_I(r.b1_ok, rule(&r));
            /* ones, garbled from frame half + 1 on */
            r = run(S, R, 99, 0, half + 1, 3.0);
            CHECK_EQ_I(r.b1_ok, rule(&r));
            CHECK(r.b1_ok >= half);
            if (!r.whole_ok) late_saved++;
            cases += 3;
        }
    }
    /* the late-noise case must have failed the whole-frame rule somewhere,
     * or it tests nothing the old rule did not already pass */
    CHECK(late_saved > 0);
    printf("  B1 prefix rule: %u cases; late-garbled B1s the whole-frame rule failed: %u\n",
           cases, late_saved);
    T_REPORT("test_b1");
}
