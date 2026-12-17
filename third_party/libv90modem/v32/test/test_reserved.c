/* V.32bis's reserved rate-signal bits (Table 5, Note 2): B13 and B14 "shall
 * be set to zero when transmitting and ignored during the reception of a
 * rate signal". Our modems, in both roles, with nothing beyond V.32bis
 * offered, against a peer that sets them in every rate signal it sends
 * (R1, R2, R3 and E): the call connects at 14400 as it does against a peer
 * that does not, data flows, and every rate signal of ours has them 0. This
 * is the fallback a V.32terbo offer relies on (issue #42), pinned from our
 * side and independent of which bits a terbo peer uses.
 *
 * Answering: the independent calling peer (sim/v32call) with
 * v32call_set_reserved. Calling: the answering modem of this directory, its
 * rate words ORed with the bits after every tick (it has no peer of that
 * kind to test against: sim/v32call is a caller). */
#include <string.h>
#include "test.h"
#include "calltest.h"
#include "v32_priv.h"

#define B13_B14 0x0006u              /* B0 is the most significant bit of the 16-bit word */

static call_t k;
static long n_words, n_dirty;       /* ticks of ours sending a rate signal, those with B13 or B14 set */

/* ---- answering ---- */
static void answering(const char *name, unsigned a_rates, unsigned c_rates, int want_rate)
{
    v32line_cfg lc;
    int ok = 0;
    line_defaults(&lc);
    lc.near_db = 15; lc.far_db = 20; lc.c_near_db = 15; lc.c_far_db = 20;
    call_init(&k, &lc, a_rates, c_rates, 3000, 3000);
    v32call_set_reserved(&k.c, B13_B14);
    n_words = n_dirty = 0;
    while (k.n < 8000L * 20) {
        call_tick(&k);
        if (k.m.tx.mode == V32_TX_RATE) { n_words++; if (k.m.tx.rword & B13_B14) n_dirty++; }
        if (k.m.connected && k.c.connected) { ok = 1; break; }
        if (k.m.state == V32S_FAILED || k.c.state == VCS_FAILED) break;
    }
    printf("  %s: answerer %s, %d bit/s\n", name, ok ? "connected" : "NOT CONNECTED", k.m.bitrate);
    CHECK(ok);
    if (!ok) return;
    CHECK_EQ_I(k.m.bitrate, V32_BITRATE(want_rate));
    CHECK_EQ_I(k.c.bitrate, V32_BITRATE(want_rate));
    /* the peer did send them, and we took the rates it offered all the same */
    CHECK_EQ_I(k.m.rx.rate_word & B13_B14, B13_B14);
    CHECK_EQ_I(k.m.rx.e_word & B13_B14, B13_B14);
    CHECK_EQ_I(k.m.r2_rates, a_rates & c_rates);
    /* ours stay 0: R1, R3, E */
    CHECK(n_words > 100); CHECK_EQ_I(n_dirty, 0);
    CHECK_EQ_I(k.c.r1 & B13_B14, 0); CHECK_EQ_I(k.c.r3 & B13_B14, 0); CHECK_EQ_I(k.c.e_word & B13_B14, 0);
    CHECK_EQ_I(k.c.r1, v32_rate_word(a_rates));
    CHECK_EQ_I(k.c.r3, v32_rate_word(1u << want_rate));
    call_run(&k, 8000 * 2);
    CHECK(k.a_chk.bits > V32_BITRATE(want_rate) * 3 / 2); CHECK_EQ_I(k.a_chk.errs, 0);
    CHECK(k.c_chk.bits > V32_BITRATE(want_rate) * 3 / 2); CHECK_EQ_I(k.c_chk.errs, 0);
}

/* ---- calling ---- */
static v32_t C, A;
static v32line_t L;
static src_t c_src, a_src; static chk_t c_chk, a_chk;
static int  cl_get(void *u) { (void)u; return src_bit(&c_src); }
static void cl_put(void *u, int b) { (void)u; chk_bit(&c_chk, b); }
static int  an_get(void *u) { (void)u; return src_bit(&a_src); }
static void an_put(void *u, int b) { (void)u; chk_bit(&a_chk, b); }

static double peer(void *u, double rx)
{
    long q = lrint(rx);
    int16_t tx = v32_tick(&A, (int16_t)(q > 32767 ? 32767 : q < -32768 ? -32768 : q));
    (void)u;
    /* every rate signal of the answerer's from here on has B13 and B14 set */
    if (A.tx.mode == V32_TX_RATE) A.tx.rword |= B13_B14;
    return tx;
}

static void calling(const char *name, unsigned c_rates, unsigned a_rates, int want_rate)
{
    v32_cfg cc, ac;
    v32line_cfg lc;
    int16_t c_rx = 0;
    long now = 0;
    int ok = 0;
    memset(&c_src, 0, sizeof c_src); memset(&a_src, 0, sizeof a_src);
    memset(&c_chk, 0, sizeof c_chk); memset(&a_chk, 0, sizeof a_chk);
    c_src.l = a_chk.l = 1; a_src.l = c_chk.l = 7;
    memset(&cc, 0, sizeof cc);
    cc.level = 3000; cc.rates = c_rates; cc.getbit = cl_get; cc.putbit = cl_put;
    v32_init_call(&C, &cc);
    memset(&ac, 0, sizeof ac);
    ac.level = 3000; ac.rates = a_rates; ac.getbit = an_get; ac.putbit = an_put;
    v32_init(&A, &ac);
    memset(&lc, 0, sizeof lc);
    lc.mulaw = 1; lc.loss_db = 6; lc.delay = 40; lc.seed = 1;
    lc.near_db = 15; lc.far_db = 20; lc.c_near_db = 15; lc.c_far_db = 20;
    lc.noise_a_dbm0 = lc.noise_c_dbm0 = -300;
    v32line_init(&L, &lc);
    n_words = n_dirty = 0;
    while (now < 8000L * 30) {
        int16_t tx = v32_tick(&C, c_rx);
        if (C.tx.mode == V32_TX_RATE) { n_words++; if (C.tx.rword & B13_B14) n_dirty++; }
        c_rx = v32line_tick(&L, tx, peer, NULL);
        now++;
        if (C.connected && !C.retraining && C.state == V32S_DATA && A.connected && !A.retraining && A.state == V32S_DATA) { ok = 1; break; }
        if (C.state == V32S_FAILED || A.state == V32S_FAILED) break;
    }
    printf("  %s: caller %s, %d bit/s\n", name, ok ? "connected" : "NOT CONNECTED", C.bitrate);
    CHECK(ok);
    if (!ok) return;
    CHECK_EQ_I(C.bitrate, V32_BITRATE(want_rate));
    CHECK_EQ_I(A.bitrate, V32_BITRATE(want_rate));
    /* the far end's R1 and E did carry them, and our R2 is within its rates */
    CHECK_EQ_I(C.r1_word & B13_B14, B13_B14);
    CHECK_EQ_I(C.rx.e_word & B13_B14, B13_B14);
    CHECK_EQ_I(C.r2_word & B13_B14, 0);
    CHECK_EQ_I(C.r2_word, v32_rate_word(c_rates & a_rates));
    CHECK(n_words > 100); CHECK_EQ_I(n_dirty, 0);
    {
        long i;
        for (i = 0; i < 8000L * 2; i++) {
            int16_t tx = v32_tick(&C, c_rx);
            if (C.tx.mode == V32_TX_RATE && (C.tx.rword & B13_B14)) n_dirty++;
            c_rx = v32line_tick(&L, tx, peer, NULL);
        }
    }
    CHECK(a_chk.bits > V32_BITRATE(want_rate) * 3 / 2); CHECK_EQ_I(a_chk.errs, 0);
    CHECK(c_chk.bits > V32_BITRATE(want_rate) * 3 / 2); CHECK_EQ_I(c_chk.errs, 0);
    CHECK_EQ_I(n_dirty, 0);
}

int main(void)
{
    answering("answering, all rates", V32_RALL, V32_RALL, 4);
    answering("answering, up to 9600 each", V32_R4800 | V32_R7200 | V32_R9600, V32_R4800 | V32_R7200 | V32_R9600, 2);
    calling("calling, all rates", V32_RALL, V32_RALL, 4);
    calling("calling, the answerer up to 9600", V32_RALL, V32_R4800 | V32_R7200 | V32_R9600, 2);
    T_REPORT("test_reserved");
}
