/* The calling modem (v32_init_call, 6.1, 7.1) against the answering modem of
 * this directory (v32_init) over the simulated 2-wire line, the caller at
 * the network side. There is no independent V.32bis answerer to test
 * against (sim/v32call is a caller; spandsp has no V.32bis): what the
 * answerer has been checked against is sim/v32call (test_startup,
 * test_call), and here the caller is checked against the Recommendation's
 * timing (the 64 T turn-round at its line terminals, NT, the length of every
 * segment it sends) as well as by reaching data with the answerer. Rate
 * renegotiation (8) between the two, begun by either end or both, against
 * 8.1 / 8.2's segments, and data mode's default policy on a line that turns
 * noisy and quiet again. */
#include <string.h>
#include "test.h"
#include "v32_priv.h"
#include "v32line.h"

#define T (10.0 / 3)

#ifdef TEST_SHORT
#define SECS 1
#else
#define SECS 3
#endif

/* 64 zeros, a one, then a pseudo-random stream; the checker finds the one */
typedef struct { uint32_t l; int n; } src_t;
typedef struct { uint32_t l; int zeros, synced; long bits, errs; } chk_t;
static int src_bit(void *u)
{
    src_t *s = u;
    if (s->n < 65) return s->n++ == 64;
    s->l = s->l * 1103515245u + 12345u;
    return (s->l >> 16) & 1;
}
static void chk_bit(void *u, int b)
{
    chk_t *c = u;
    if (!c->synced) {
        if (!b) c->zeros++;
        else { if (c->zeros >= 48) c->synced = 1; c->zeros = 0; }
        return;
    }
    c->l = c->l * 1103515245u + 12345u;
    c->bits++;
    c->errs += b != (int)((c->l >> 16) & 1);
}

static v32_t C, A;                 /* caller (network side), answerer (far port) */
static v32line_t L;
static src_t c_src, a_src; static chk_t c_chk, a_chk;
static int16_t c_rx; static long now;
static int a_mute;
static int c_cut;                /* c_out(): the caller's R5, E and ones cut off */
static int across_shaped;        /* reneg_step: the data straight through reported, not checked */
static int across_bad, across_n; /* ... directions out of step after it, of those reported */
static int no_policy;            /* start(): cfg.no_auto_retrain, both ends */

static long n_cget, n_cput, n_aget, n_aput;   /* bits taken to send and delivered, each end, since start() */
static int  c_get(void *u) { (void)u; n_cget++; return src_bit(&c_src); }
static void c_put(void *u, int b) { (void)u; n_cput++; chk_bit(&c_chk, b); }
static int  a_get(void *u) { (void)u; n_aget++; return src_bit(&a_src); }
static void a_put(void *u, int b) { (void)u; n_aput++; chk_bit(&a_chk, b); }

static void data_reset(void)
{
    memset(&c_src, 0, sizeof c_src); memset(&a_src, 0, sizeof a_src);
    memset(&c_chk, 0, sizeof c_chk); memset(&a_chk, 0, sizeof a_chk);
    c_src.l = a_chk.l = 1; a_src.l = c_chk.l = 7;
}

static double peer(void *u, double rx)
{
    long q = lrint(rx);
    int16_t tx;
    (void)u;
    tx = v32_tick(&A, (int16_t)(q > 32767 ? 32767 : q < -32768 ? -32768 : q));
    return a_mute ? 0 : tx;
}

static void line_cfg(v32line_cfg *lc, int delay, int impaired)
{
    memset(lc, 0, sizeof *lc);
    lc->mulaw = 1; lc->loss_db = 6; lc->delay = delay; lc->seed = 1;
    lc->near_db = 15; lc->far_db = 20; lc->c_near_db = 15; lc->c_far_db = 20;
    lc->noise_a_dbm0 = lc->noise_c_dbm0 = -300;
    if (impaired) {
        lc->loss_db = 10;
        lc->near_db = 12; lc->far_db = 15; lc->c_near_db = 12; lc->c_far_db = 18;
        lc->noise_a_dbm0 = lc->noise_c_dbm0 = -45;
        lc->freq_offset = 1; lc->ppm = 100;
        /* 3000 RMS less 10 dB against -45 dBm0 is an SNR of about 20 dB:
         * 9600 (14400 needs about 25, test_call); impaired == 2: quieter */
        if (impaired == 2) lc->noise_a_dbm0 = lc->noise_c_dbm0 = -60;
    }
}

static void start(const v32line_cfg *lc, unsigned c_rates, unsigned a_rates)
{
    v32_cfg cc, ac;
    data_reset();
    memset(&cc, 0, sizeof cc);
    cc.level = 3000; cc.rates = c_rates; cc.getbit = c_get; cc.putbit = c_put; cc.no_auto_retrain = no_policy;
    v32_init_call(&C, &cc);
    memset(&ac, 0, sizeof ac);
    ac.level = 3000; ac.rates = a_rates; ac.getbit = a_get; ac.putbit = a_put; ac.no_auto_retrain = no_policy;
    v32_init(&A, &ac);
    v32line_init(&L, lc);
    c_rx = 0; now = 0; a_mute = 0;
    n_cget = n_cput = n_aget = n_aput = 0; c_cut = 0;
}

/* c_cut: the caller hears our preamble and R4 and answers with its own
 * preamble, but what it sends after (R5 from its 15th symbol, when the
 * transmitter has put the preamble's last symbol on the line, E, ones)
 * never reaches the line */
static int16_t c_out(void)
{
    int16_t tx = v32_tick(&C, c_rx);
    return c_cut && ((C.state == V32S_RN_R5 && C.seg > 14) || C.state == V32S_RN_E || C.state == V32S_RN_B1) ? 0 : tx;
}
static void run(long n) { while (n-- > 0) { c_rx = v32line_tick(&L, c_out(), peer, NULL); now++; } }

/* both ends in data mode (1), or one gave up / `ms` went by (0) */
static int to_data(long ms)
{
    long end = now + 8 * ms;
    while (now < end) {
        run(8);
        if (C.connected && !C.retraining && C.state == V32S_DATA && A.connected && !A.retraining && A.state == V32S_DATA) return 1;
        if (C.state == V32S_FAILED || A.state == V32S_FAILED) return 0;
    }
    return 0;
}

static void data(const char *what, int rate_bps)
{
    /* (not before the sync pattern that went first is past the checker) */
    run(4000);
    data_reset();
    run(8000L * SECS);
    printf("    %s: caller -> answerer %ld bits %ld errors, answerer -> caller %ld bits %ld errors\n",
           what, a_chk.bits, a_chk.errs, c_chk.bits, c_chk.errs);
    CHECK(a_chk.bits > (long)rate_bps * SECS * 3 / 4); CHECK(c_chk.bits > (long)rate_bps * SECS * 3 / 4);
    CHECK_EQ_I(a_chk.errs, 0); CHECK_EQ_I(c_chk.errs, 0);
}

/* 6.1: one start-up, every segment the caller sends, then data */
static void startup(const char *name, int delay, int impaired, unsigned c_rates, unsigned a_rates, int want)
{
    v32line_cfg lc;
    int ok, rt;
    double c_turn, a_turn;
    line_cfg(&lc, delay, impaired);
    start(&lc, c_rates, a_rates);
    rt = L.oneway + L.oneway_back;
    ok = to_data(30000);
    printf("  %s: one-way %d samples; ", name, L.oneway);
    CHECK(ok);
    if (!ok) { printf("NO CONNECTION: caller state %d error %d, answerer state %d error %d\n", C.state, C.error, A.state, A.error); return; }
    printf("data at %.2f s, %d bit/s\n", now / 8000.0, C.bitrate);
    CHECK_EQ_I(C.bitrate, V32_BITRATE(want)); CHECK_EQ_I(A.bitrate, V32_BITRATE(want));
    /* 64 +- 2 T at each end's line terminals (pulse centres); the answerer is
     * the peer: its times + peer_lag are network time */
    c_turn = ((double)C.t_cc - ((double)A.t_ca + L.peer_lag + L.oneway_back)) / T;
    a_turn = ((double)A.t_ac2 + L.peer_lag - ((double)C.t_cc + L.oneway)) / T;
    if (!impaired) {
        printf("    turn-round: caller %.2f T, answerer %.2f T (64 +- 2); round trip %.1f T: NT %.1f T, MT %.1f T (less the other's 64 T: %.1f, %.1f)\n",
               c_turn, a_turn, rt / T, C.nt / T, A.mt / T, C.nt / T - a_turn, A.mt / T - c_turn);
        CHECK_NEAR(c_turn, 64.0, 2.0);
        CHECK_NEAR(a_turn, 64.0, 2.0);
        CHECK_NEAR(C.nt / T - a_turn, rt / T, 1.5);
        CHECK_NEAR((double)C.ec.bulk, rt > 96 + 28 ? rt - 28.0 : 96.0, 10.0);
    }
    /* S for NT (an even number of symbols), then S 256 T, S-bar 16 T, TRN 1280 to 8192 T */
    CHECK_EQ_I(C.seg_len[V32S_C_SNT] & 1, 0);
    CHECK_NEAR(C.seg_len[V32S_C_SNT], C.nt / T, 2.0);
    CHECK_EQ_I(C.seg_len[V32S_C_S], 256);
    CHECK_EQ_I(C.seg_len[V32S_C_SBAR], 16);
    CHECK(C.seg_len[V32S_C_TRN] >= 1280 && C.seg_len[V32S_C_TRN] <= 8192);
    /* R2 within R1 and our rates; whole sequences of R2 before E; E is 8 T */
    CHECK_EQ_I(C.r1_word, v32_rate_word(a_rates));
    CHECK_EQ_I(C.r2_word & ~v32_rate_word(a_rates & c_rates), 0);
    CHECK_EQ_I(A.r2_rates, v32_word_rates(C.r2_word));
    CHECK_EQ_I(C.r3_word, v32_rate_word(1u << want));
    CHECK_EQ_I(C.seg_len[V32S_C_R2] % 8, 0);
    CHECK_EQ_I(C.seg_len[V32S_C_E], 8);
    CHECK_EQ_I(A.rx.e_word, v32_rate_word(1u << want) | V32_RW_E);
    CHECK_EQ_I(C.rx.e_word, v32_rate_word(1u << want) | V32_RW_E);
    printf("    segments: S(NT) %u, S %u, S-bar %u, TRN %u, R2 %u, E %u T; echo attenuation %.1f dB; R2 %04x\n",
           C.seg_len[V32S_C_SNT], C.seg_len[V32S_C_S], C.seg_len[V32S_C_SBAR], C.seg_len[V32S_C_TRN],
           C.seg_len[V32S_C_R2], C.seg_len[V32S_C_E], C.erle_db10 / 10.0, C.r2_word);
    if (!impaired) CHECK(C.erle_db10 >= 300);      /* (a far echo with a carrier shift is not followed) */
    data("data", V32_BITRATE(want));
}

/* 7.1 / 7.2: a retrain from either end, data again afterwards */
static void retrain(int by_caller)
{
    v32line_cfg lc;
    long t0;
    int seen = 0;
    line_cfg(&lc, 160, 1);
    start(&lc, V32_RALL, V32_RALL);
    CHECK(to_data(30000));
    run(8000);
    CHECK_EQ_I(v32_retrain(by_caller ? &C : &A), 0);
    t0 = now;
    while (now - t0 < 8000L * 4 && !seen) { run(1); seen = C.retraining && A.retraining; }
    CHECK(seen);
    printf("  retrain asked for by the %s: both ends retraining %.0f ms later;", by_caller ? "caller" : "answerer", (now - t0) / 8.0);
    CHECK_EQ_I(C.connected, 1);
    CHECK(to_data(30000));
    printf(" data again after %.2f s at %d bit/s\n", (now - t0) / 8000.0, C.bitrate);
    CHECK_EQ_I(C.retrains, 1); CHECK_EQ_I(A.retrains, 1);
    data("after the retrain", C.bitrate);
}

/* ---- 8: rate renegotiation, either end's, and data mode's policy ---- */

/* both ends in data mode again, no renegotiation or retrain under way (1),
 * or one gave up / `ms` went by (0) */
static int back(long ms)
{
    long end = now + 8 * ms;
    while (now < end) {
        run(1);
        if (C.state == V32S_FAILED || A.state == V32S_FAILED) return 0;
        if (!C.rn && !A.rn && C.state == V32S_DATA && A.state == V32S_DATA && C.connected && A.connected
            && !C.retraining && !A.retraining) return 1;
    }
    return 0;
}

/* a call to data mode, the caller with c_rates; the policy kept out (no
 * renegotiation or retrain but those asked for) */
static int reneg_call_rates(const char *name, int delay, int impaired, unsigned c_rates, unsigned a_rates)
{
    v32line_cfg lc;
    int ok;
    line_cfg(&lc, delay, impaired);
    no_policy = 1;
    start(&lc, c_rates, a_rates);
    no_policy = 0;
    ok = to_data(30000);
    printf("  %s: data at %d bit/s\n", name, C.bitrate);
    CHECK(ok);
    return ok;
}

/* the answerer with V.32bis's five */
static int reneg_call(const char *name, int delay, int impaired, unsigned c_rates)
{
    return reneg_call_rates(name, delay, impaired, c_rates, V32_RALL);
}

/* one segment sequence of 8.1 (init) or 8.2: preamble 56 + 8 T, the rate
 * signal 64 T or more in whole sequences, E 8 T, ones 24 T */
static void rn_segments(const v32_t *m, int init)
{
    uint32_t rs = m->seg_len[init ? V32S_RN_R4 : V32S_RN_R5];
    CHECK_EQ_I(m->seg_len[V32S_RN_PRE1], 56); CHECK_EQ_I(m->seg_len[V32S_RN_PRE2], 8);
    CHECK(rs >= 64); CHECK_EQ_I(rs % 8, 0);
    CHECK_EQ_I(m->seg_len[V32S_RN_E], 8); CHECK_EQ_I(m->seg_len[V32S_RN_B1], 24);
}

/* A rate renegotiation begun by the answerer (who 0), the caller (1), or
 * both in the same sample (2), asking for rates up to ask_a / ask_c; both
 * ends end at want (-1: a cleardown, 8 Note 2). Data both ways is checked
 * before (every bit right up to the request), straight through it (the
 * checkers not set back: nothing lost or added) and after (from 0.5 s on). */
static void reneg_step(const char *what, int who, int ask_a, int ask_c, int want)
{
    long t0;
    int ok, ro_a = A.reneg_ours, ro_c = C.reneg_ours, rf_a = A.renegotiations, rf_c = C.renegotiations;
    int rt_a = A.retrains, rt_c = C.retrains;
    long fly_ac, fly_ca;               /* bits in flight each way before it (sent less delivered) */
    run(4000L + L.oneway + L.oneway_back);
    data_reset();
    run(8000L + L.oneway + L.oneway_back);         /* (a second of data, and the round trip to get it going) */
    CHECK(a_chk.bits > (long)C.bitrate * 3 / 4); CHECK(c_chk.bits > (long)C.bitrate * 3 / 4);
    CHECK_EQ_I(a_chk.errs, 0); CHECK_EQ_I(c_chk.errs, 0);
    fly_ac = n_aget - n_cput; fly_ca = n_cget - n_aput;
    t0 = now;
    if (who != 1) CHECK_EQ_I(v32_renegotiate(&A, ask_a), 0);
    if (who != 0) CHECK_EQ_I(v32_renegotiate(&C, ask_c), 0);
    CHECK_EQ_I(v32_renegotiate(who == 1 ? &C : &A, 4), -1);      /* one at a time */
    ok = back(3000);
    printf("  %s: R4 %04x, R5 %04x; E for %d bit/s both ways; data again after %.0f ms",
           what, who == 1 ? C.r4_word : A.r4_word, who == 1 ? C.r5_word : A.r5_word,
           A.rn_rate >= 0 ? V32_BITRATE(A.rn_rate) : 0, (now - t0) / 8.0);
    if (want < 0) {
        /* nothing in common: E repeated for 64 T, then a cleardown, both ends */
        while (now - t0 < 8000L * 4 && (C.state != V32S_FAILED || A.state != V32S_FAILED)) run(8);
        printf("; ended: caller error %d, answerer error %d\n", C.error, A.error);
        CHECK(!ok);
        CHECK_EQ_I(C.state, V32S_FAILED); CHECK_EQ_I(C.error, V32_ERR_NO_RATE);
        CHECK_EQ_I(A.state, V32S_FAILED); CHECK_EQ_I(A.error, V32_ERR_NO_RATE);
        CHECK(C.seg_len[V32S_RN_E] >= 64); CHECK(A.seg_len[V32S_RN_E] >= 64);
        return;
    }
    printf(", %d / %d bit/s\n", C.bitrate, A.bitrate);
    /* data straight through it: the checkers were not set back, so a bit
     * lost, or one of the preamble's symbols delivered as data, would put
     * every bit after it out of step (about half of them wrong). The last
     * data symbols before the far preamble are decided by the Viterbi
     * decoder with the preamble behind them: a few wrong bits there are
     * allowed (two symbols' worth), none after them */
    {
        long ab = a_chk.bits, cb = c_chk.bits, ae, ce;
        run(4000);
        ae = a_chk.errs; ce = c_chk.errs;
        printf("    across it: caller -> answerer %ld bits %ld errors, answerer -> caller %ld bits %ld errors; in flight %+ld / %+ld bits on before\n",
               a_chk.bits, a_chk.errs, c_chk.bits, c_chk.errs, (n_cget - n_aput) - fly_ca, (n_aget - n_cput) - fly_ac);
        CHECK(a_chk.bits > ab); CHECK(c_chk.bits > cb);
        if (!across_shaped) { CHECK(ae <= 12); CHECK(ce <= 12); }
        run(8000);
        if (!across_shaped) { CHECK_EQ_I(a_chk.errs, ae); CHECK_EQ_I(c_chk.errs, ce); }
        else {
            /* reported: bits lost or added put every bit after them out of
             * step, about half of them wrong */
            printf("      0.5 s on: %s / %s\n", a_chk.errs > ae ? "OUT OF STEP" : "in step", c_chk.errs > ce ? "OUT OF STEP" : "in step");
            across_bad += (a_chk.errs > ae) + (c_chk.errs > ce); across_n += 2;
        }
    }
    CHECK_EQ_I(C.bitrate, V32_BITRATE(want)); CHECK_EQ_I(A.bitrate, V32_BITRATE(want));
    CHECK_EQ_I(A.rx.e_word, v32_rate_word(1u << want) | V32_RW_E);
    CHECK_EQ_I(C.rx.e_word, v32_rate_word(1u << want) | V32_RW_E);
    CHECK_EQ_I(A.retrains, rt_a); CHECK_EQ_I(C.retrains, rt_c);
    CHECK_EQ_I(A.reneg_ours, ro_a + (who != 1)); CHECK_EQ_I(C.reneg_ours, ro_c + (who != 0));
    CHECK_EQ_I(A.renegotiations, rf_a + (who == 1)); CHECK_EQ_I(C.renegotiations, rf_c + (who == 0));
    CHECK_EQ_I(A.rn_why, who != 1 ? V32_WHY_OURS : V32_WHY_FAR);
    CHECK_EQ_I(C.rn_why, who != 0 ? V32_WHY_OURS : V32_WHY_FAR);
    /* both rate signals as each end read them */
    if (who == 2) { CHECK_EQ_I(A.r5_word, C.r4_word); CHECK_EQ_I(C.r5_word, A.r4_word); }
    else { CHECK_EQ_I(A.r4_word, C.r4_word); CHECK_EQ_I(A.r5_word, C.r5_word); }
    rn_segments(&A, who != 1);
    rn_segments(&C, who != 0);
    data("then", V32_BITRATE(want));
}

/* Lines whose group delay turns 600 and 3000 Hz of the answerer's AC over 2
 * symbols or more apart (ac_detect's second rule, v32_rx.c): without it
 * neither reversal is counted and there is no start-up. CC is later than
 * 6.1's 64 +- 2 T there, by up to 6 T more */
static void mild(void)
{
    static const double gd[] = { 0.9, 1.2, 2, 3 };
    unsigned i;
    int d;
    printf("group delay at the band's edges, both ways\n");
    for (i = 0; i < sizeof gd / sizeof gd[0]; i++) for (d = 160; d < 163; d += 2) {
#ifdef TEST_SHORT
        if (i != 1 || d != 160) continue;
#endif
        v32line_cfg lc;
        double c_turn, trip;
        int ok;
        line_cfg(&lc, d, 0);
        lc.noise_a_dbm0 = lc.noise_c_dbm0 = -65;
        lc.edge_hp_hz = 300; lc.edge_hp_order = 2; lc.edge_gd_ms = gd[i]; lc.edge_both = 1;
        start(&lc, V32_RALL, V32_RALL);
        ok = to_data(30000);
        c_turn = ((double)C.t_cc - ((double)A.t_ca + L.peer_lag + L.oneway_back)) / T;
        trip = (L.oneway + L.oneway_back) / T;
        printf("  %.1f ms, one-way %d samples: %s at %.2f s, %d bit/s; caller's turn-round %.1f T, NT %.1f T, MT %.1f T over the trip\n", gd[i], L.oneway,
               ok ? "data" : "NO CONNECTION", now / 8000.0, ok ? C.bitrate : 0, c_turn, C.nt / T - trip, A.mt / T - trip);
        CHECK(ok);
        if (!ok) continue;
        CHECK(c_turn > 62 && c_turn < 72);
        CHECK_NEAR((double)C.ec.bulk, L.oneway + L.oneway_back - 28.0, 32.0);     /* the far echo inside the 96 taps */
        run(8000L * 6);          /* the policy's first step down, where the line needs it */
        data("data", 4800);
    }
}

#ifndef TEST_SHORT
/* Data straight through on lines that are not flat (0.9.0 review): the cut
 * where the preamble began (V32_RX_DLY) was measured on flat lines; a loop
 * filter or the band edge's group delay moves the equaliser's main tap off
 * its centre, and with it the moment each symbol is decided. Reported, not
 * checked: how many directions came out of step (a bit lost or added) */
static void reneg_shaped(void)
{
    static const double loop4[] = { 0.3, 1.0, -0.5, 0.3 };
    static const struct { const char *name; int taps; double gd; int both; } sh[] = {
        { "loop filter 0.3 1 -0.5 0.3", 1, 0, 0 },
        { "band edge group delay 0.25 ms toward the answerer", 0, 0.25, 0 },
        { "band edge group delay 0.5 ms toward the answerer", 0, 0.5, 0 },
        { "band edge group delay 0.25 ms both ways, and the loop filter", 1, 0.25, 1 },
        { "band edge group delay 0.5 ms both ways", 0, 0.5, 1 },
        { "band edge group delay 1 ms toward the answerer", 0, 1.0, 0 },
    };
    unsigned i;
    across_shaped = 1; across_bad = 0; across_n = 0;
    for (i = 0; i < sizeof sh / sizeof sh[0]; i++) {
        v32line_cfg lc;
        line_cfg(&lc, 160, 0);
        if (sh[i].taps) { lc.taps = loop4; lc.ntaps = 4; }
        lc.edge_gd_ms = sh[i].gd; lc.edge_both = sh[i].both;
        no_policy = 1;
        start(&lc, V32_RALL, V32_RALL);
        no_policy = 0;
        if (!to_data(30000)) {
            /* (the start-up's own limit, not the renegotiation's) */
            printf("  %s: no start-up (caller error %d, answerer error %d)\n", sh[i].name, C.error, A.error);
            continue;
        }
        printf("  %s: data at %d bit/s\n", sh[i].name, C.bitrate);
        reneg_step("the caller's at the same rate", 1, 0, C.rate, C.rate);
        reneg_step("the answerer's, down to 4800", 0, 0, 0, 0);
        reneg_step("the caller's, up from 4800 to 9600", 1, 0, 2, 2);
    }
    printf("  lines not flat: %d of %d directions out of step after a renegotiation\n", across_bad, across_n);
    across_shaped = 0;
}
#endif

#ifndef TEST_SHORT
/* data mode's policy (the default): the line turns noisy, a renegotiation
 * down (no retrain); quiet again, back up once the hold-off (1 min) and
 * 10 s with room to spare are over, not before */
static void policy_line(void)
{
    v32line_cfg lc;
    long t0, t_drop, t_up = -1;
    int ok;
    line_cfg(&lc, 160, 0);
    start(&lc, V32_RALL, V32_RALL);
    CHECK(to_data(30000));
    run(8000L * 2);
    CHECK_EQ_I(C.bitrate, 14400);
    /* noise into the answerer: some 17 dB (14400 needs about 21) */
    L.cfg.noise_a_dbm0 = L.cfg.noise_c_dbm0 = -38;
    t0 = now;
    ok = 0;
    while (now - t0 < 8000L * 10 && !ok && !C.retrains && !A.retrains) {
        run(80);
        ok = !C.rn && !A.rn && C.state == V32S_DATA && A.state == V32S_DATA && C.rate < 4 && A.rate < 4
             && C.tx_ready && C.rx_ready && A.tx_ready && A.rx_ready;
    }
    t_drop = now;
    printf("  the line turns noisy (some 17 dB): renegotiated down after %.2f s to %d bit/s (ours: answerer %d, caller %d; retrains %d / %d)\n",
           (now - t0) / 8000.0, C.bitrate, A.reneg_ours, C.reneg_ours, A.retrains, C.retrains);
    CHECK(ok);
    CHECK_EQ_I(A.retrains, 0); CHECK_EQ_I(C.retrains, 0);
    CHECK(A.reneg_ours + C.reneg_ours >= 1);
    CHECK(now - t0 > 8000L * 2 && now - t0 < 8000L * 4);         /* 2 s of a poor error, then the exchange */
    CHECK_EQ_I(C.bitrate, A.bitrate); CHECK(C.bitrate < 14400 && C.bitrate >= 7200);
    CHECK_EQ_I(A.rn_why == V32_WHY_RX_ERRORS || C.rn_why == V32_WHY_RX_ERRORS, 1);
    data("on the noisy line", C.bitrate);
    /* quiet again: no raise inside the hold-off */
    L.cfg.noise_a_dbm0 = L.cfg.noise_c_dbm0 = -300;
    while (now - t_drop < 8000L * 90 && t_up < 0) {
        run(80);
        if (C.rate == 4 && A.rate == 4 && !C.rn && !A.rn && C.state == V32S_DATA && A.state == V32S_DATA) t_up = now;
    }
    printf("  quiet again: back at %d bit/s %.1f s after the drop (ours: answerer %d, caller %d; retrains %d / %d)\n",
           C.bitrate, (t_up - t_drop) / 8000.0, A.reneg_ours, C.reneg_ours, A.retrains, C.retrains);
    CHECK(t_up > 0);
    CHECK(t_up - t_drop > 8000L * 68 && t_up - t_drop < 8000L * 75);     /* 60 s held off, then 10 s of room */
    CHECK_EQ_I(A.retrains, 0); CHECK_EQ_I(C.retrains, 0);
    CHECK_EQ_I(C.bitrate, 14400); CHECK_EQ_I(A.bitrate, 14400);
    data("back up", 14400);
}


/* V.32terbo and the policy. (a) Both ends have it, the call starts on a
 * line the answerer takes 16800 on gets quieter: the policy raises it to 19200
 * (past the first hold-off, 60 s of data, then 10 s of room). (b) Our terbo
 * answerer, a V.32bis caller (R2 without B13 or B14), a quiet line: 19200
 * would fit with 3 dB to spare, but a caller that sent neither bit has
 * neither, and every raise would be a renegotiation its R5 holds at 14400,
 * again at every hold-off; the answerer asks for none (the caller, knowing
 * R1, still may) */
static void policy_terbo(void)
{
    v32line_cfg lc;
    long t0, t_up = -1;
    line_cfg(&lc, 160, 0);
    lc.noise_c_dbm0 = -47;      /* some 26 dB into the answerer (the line's far port here): its R3 16800 */
    start(&lc, V32_RALL | V32_RTERBO, V32_RALL | V32_RTERBO);
    CHECK(to_data(30000));
    printf("  V.32terbo both ends, some 26 dB into the answerer: data at %d bit/s;", C.bitrate);
    CHECK_EQ_I(C.bitrate, 16800);
    L.cfg.noise_a_dbm0 = L.cfg.noise_c_dbm0 = -300;
    t0 = now;
    while (now - t0 < 8000L * 80 && t_up < 0) {
        run(80);
        if (C.rate == 6 && A.rate == 6 && !C.rn && !A.rn && C.state == V32S_DATA && A.state == V32S_DATA) t_up = now;
    }
    printf(" quiet: at %d bit/s %.1f s later (ours: answerer %d, caller %d; retrains %d / %d; R4 %04x R5 %04x; mse now %d / %d)\n",
           C.bitrate, (t_up - t0) / 8000.0, A.reneg_ours, C.reneg_ours, A.retrains, C.retrains, A.r4_word, A.r5_word, (int)A.rx.mse, (int)C.rx.mse);
    CHECK(t_up > 0);
    CHECK(t_up - t0 > 8000L * 66 && t_up - t0 < 8000L * 75);   /* (the hold-off counts from data mode) */
    CHECK_EQ_I(A.retrains, 0); CHECK_EQ_I(C.retrains, 0);
    data("raised", 19200);

    line_cfg(&lc, 160, 0);
    start(&lc, V32_RALL, V32_RALL | V32_RTERBO);
    CHECK(to_data(30000));
    t0 = now;
    run(8000L * 80);
    printf("  our terbo answerer, a V.32bis caller, a quiet line: %d bit/s, 80 s on (past the hold-off): renegotiations ours: answerer %d, caller %d; retrains %d / %d\n",
           C.bitrate, A.reneg_ours, C.reneg_ours, A.retrains, C.retrains);
    CHECK_EQ_I(C.bitrate, 14400);
    CHECK_EQ_I(A.reneg_ours, 0); CHECK_EQ_I(C.reneg_ours, 0);
    CHECK_EQ_I(A.retrains, 0); CHECK_EQ_I(C.retrains, 0);
    data("still", 14400);
}


/* the answerer's policy against callers with few rates (review 0.9.0):
 * noise into the answerer that 14400 does not carry. A drop is asked for
 * only to a rate the caller's R2 had; with none lower, a retrain. Never 8
 * Note 2's cleardown. noise_s: seconds of it, then quiet again */
static void policy_few_rates(const char *name, unsigned c_rates, int noise_s)
{
    v32line_cfg lc;
    long t0;
    int ok, rate0;
    line_cfg(&lc, 160, 0);
    start(&lc, c_rates, V32_RALL);
    CHECK(to_data(30000));
    run(8000L * 2);
    rate0 = C.rate;
    L.cfg.noise_a_dbm0 = L.cfg.noise_c_dbm0 = -38;
    t0 = now;
    while (now - t0 < 8000L * noise_s && A.state != V32S_FAILED && C.state != V32S_FAILED) run(80);
    L.cfg.noise_a_dbm0 = L.cfg.noise_c_dbm0 = -300;
    ok = to_data(30000);
    printf("  %s, %d s of noise into the answerer: %s at %d bit/s (was %d); answerer: renegotiations ours %d, retrains %d (why %d); caller error %d\n",
           name, noise_s, ok ? "data" : "NO DATA", C.bitrate, V32_BITRATE(rate0), A.reneg_ours, A.retrains, A.rt_why, C.error);
    CHECK(ok);
    CHECK(A.state != V32S_FAILED && C.state != V32S_FAILED);
    CHECK(A.error != V32_ERR_NO_RATE && C.error != V32_ERR_NO_RATE);
    CHECK(A.reneg_ours + A.retrains >= 1);
    if (ok) {
        /* (what it dropped to: a rate both have) */
        CHECK(c_rates & (1u << C.rate));
        data("after", C.bitrate);
    }
}

/* 8.2: the responder's R5 reaches at least the lowest rate of R4 it has (with
 * all of its rates below it), whatever its
 * error says: the caller (12000 and 14400 only) asks for 12000, R4 12000
 * alone; the answerer's receiver, in noise, takes 9600 at most, so its R5
 * by the error alone would have nothing in common with R4 (8 Note 2's
 * cleardown); with 12000 kept in it, the exchange ends at 12000 */
#define RL_NOISE -32     /* dBm0: the answerer's error some 1600, 9600 at most */
static void responder_lowest(void)
{
    v32line_cfg lc;
    long t0;
    int ok;
    line_cfg(&lc, 160, 0);
    no_policy = 1;
    start(&lc, V32_R12000 | V32_R14400, V32_RALL);
    no_policy = 0;
    CHECK(to_data(30000));
    run(8000);
    L.cfg.noise_a_dbm0 = L.cfg.noise_c_dbm0 = RL_NOISE;    /* (into the answerer: test_caller's mu-law line) */
    run(8000);
    t0 = now;
    CHECK_EQ_I(v32_renegotiate(&C, 3), 0);
    ok = back(3000);
    printf("  the caller's R4 12000 alone, the answerer's error %d (9600 at most): R5 %04x, E for %d bit/s, %s after %.0f ms\n",
           A.mse_data, A.r5_word, A.rn_rate >= 0 ? V32_BITRATE(A.rn_rate) : 0, ok ? "data" : "no data", (now - t0) / 8.0);
    CHECK(A.mse_data > v32_rate_mse[3] && A.mse_data <= v32_rate_mse[2]);
    CHECK_EQ_I(C.r4_word, v32_rate_word(V32_R12000));
    CHECK_EQ_I(v32_word_rates(A.r5_word), V32_R4800 | V32_R7200 | V32_R9600 | V32_R12000);
    CHECK(ok); CHECK_EQ_I(C.bitrate, 12000); CHECK_EQ_I(A.bitrate, 12000);
    CHECK(A.state != V32S_FAILED && C.state != V32S_FAILED);
}

/* 8 Note 3: a far end that hears our preamble and answers it with its own,
 * but whose R5 never arrives (cut off here). Our exchange runs out of time
 * (3 s and the round trip) and becomes a retrain, which counts as one of
 * the policy's retrains; we ask that far end for no renegotiation again,
 * and nothing loops. */
static void far_never_completes(void)
{
    v32line_cfg lc;
    long t0;
    int rt;
    line_cfg(&lc, 160, 0);
    start(&lc, V32_RALL, V32_RALL);
    CHECK(to_data(30000));
    run(8000L * 2);
    c_cut = 1;
    L.cfg.noise_a_dbm0 = L.cfg.noise_c_dbm0 = -38;
    t0 = now;
    while (now - t0 < 8000L * 10 && !A.retrains && A.state != V32S_FAILED) run(80);
    printf("  the caller's R5 cut off, the line noisy: our renegotiation %d (heard the far preamble %d), retrain %.2f s after the noise (why %d), deaf %d;",
           A.reneg_ours, A.rn_heard, (now - t0) / 8000.0, A.rt_why, A.reneg_deaf);
    CHECK_EQ_I(A.reneg_ours, 1); CHECK_EQ_I(A.rn_heard, 1); CHECK_EQ_I(C.renegotiations, 1);
    CHECK_EQ_I(A.retrains, 1); CHECK_EQ_I(A.rt_why, V32_WHY_OURS); CHECK_EQ_I(A.reneg_deaf, 1);
    CHECK(now - t0 > 8000L * 5 && now - t0 < 8000L * 6);   /* 2 s of a poor error, 3 s and the round trip */
    CHECK(to_data(30000));
    run(80);                                             /* (the policy told at its next 10 ms) */
    printf(" data again at %d bit/s, the policy's retrains %d\n", C.bitrate, A.pol.auto_rt);
    CHECK_EQ_I(A.pol.auto_rt, 1);
    /* the line stays noisy for 30 s: no renegotiation of ours again, the
     * retrains (if any) capped */
    rt = A.retrains;
    t0 = now;
    while (now - t0 < 8000L * 30 && A.state != V32S_FAILED) run(80);
    printf("    30 s more: renegotiations ours %d, retrains %d more, state %d\n", A.reneg_ours, A.retrains - rt, A.state);
    CHECK_EQ_I(A.reneg_ours, 1);
    CHECK(A.retrains - rt <= V32POL_RT_MAX);
}
/* a raise the far end's R5 refuses (8 Note 1: the caller has 9600 at most)
 * doubles the hold-off: one try after a minute and 10 s, the next 2 min
 * later, never a flap */
static void policy_refused(void)
{
    v32line_cfg lc;
    long t0, t1 = -1, t2 = -1, other = 0;
    line_cfg(&lc, 160, 0);
    start(&lc, V32_R4800 | V32_R7200 | V32_R9600, V32_RALL);
    CHECK(to_data(30000));
    CHECK_EQ_I(C.bitrate, 9600);
    t0 = now;
    while (now - t0 < 8000L * 215) {
        run(80);
        if (t1 < 0 && A.reneg_ours == 1) t1 = now;
        if (t2 < 0 && A.reneg_ours == 2) t2 = now;
        if (C.bitrate != 9600 || A.bitrate != 9600) other++;      /* (never another rate) */
    }
    printf("  raises refused by the caller's R5 (9600 at most): the answerer asked at %.1f s and %.1f s of data mode, %d in all; hold-off now %u s; retrains %d / %d\n",
           (t1 - t0) / 8000.0, (t2 - t0) / 8000.0, A.reneg_ours, A.pol.hold_ms / 1000, A.retrains, C.retrains);
    CHECK(t1 - t0 > 8000L * 69 && t1 - t0 < 8000L * 72);
    CHECK(t2 - t1 > 8000L * 129 && t2 - t1 < 8000L * 132);
    CHECK_EQ_I(A.reneg_ours, 2); CHECK_EQ_I(C.reneg_ours, 0); CHECK_EQ_I(C.renegotiations, 2);
    CHECK_EQ_I((int)A.pol.hold_ms, 240000);
    CHECK_EQ_I(A.retrains, 0); CHECK_EQ_I(C.retrains, 0);
    CHECK_EQ_I(A.bitrate, 9600); CHECK_EQ_I((int)other, 0);
    data("still", 9600);
}
#endif



/* Our V.32terbo caller against an answerer without it: a V.32bis one, or a
 * V.32 one (this directory's answering mode made V.32 by v32_set_v32: R1
 * in V.32's format, 4800 and trellis-coded 9600). Data at the answerer's
 * best rate both ways, no errors; no terbo rate in our R2; to a V.32
 * answerer our R2 and E in V.32's format (Table 6/V.32: B4 clear) */
static void against(const char *name, int a_v32, int want)
{
    v32line_cfg lc;
    int ok, rbit = 1 << want;
    line_cfg(&lc, 160, 0);
    start(&lc, V32_RALL | V32_RTERBO, V32_RALL);
    if (a_v32) v32_set_v32(&A);
    ok = to_data(30000);
    printf("  %s: ", name);
    CHECK(ok);
    if (!ok) { printf("NO CONNECTION: caller state %d error %d, answerer state %d error %d\n", C.state, C.error, A.state, A.error); return; }
    printf("data at %d bit/s; R1 %04x, our R2 %04x (it took %02x), R3 %04x, E %04x / %04x\n", C.bitrate, C.r1_word, C.r2_word,
           A.r2_rates, C.r3_word, A.rx.e_word, C.rx.e_word);
    CHECK_EQ_I(C.bitrate, V32_BITRATE(want)); CHECK_EQ_I(A.bitrate, V32_BITRATE(want));
    CHECK_EQ_I(C.v32_only, a_v32); CHECK_EQ_I(A.v32_only, a_v32);
    CHECK_EQ_I(C.r1_word, a_v32 ? 0x0791 : v32_rate_word(V32_RALL));
    CHECK_EQ_I(C.r2_word & (V32_RW_B4 * a_v32 | 0x0006u), 0);
    CHECK_EQ_I(A.r2_rates & V32_RTERBO, 0);
    CHECK_EQ_I(A.r2_rates, v32_word_rates(C.r2_word) & (a_v32 ? V32_R4800 | V32_R9600 : V32_RALL));
    CHECK_EQ_I(C.r3_word, a_v32 ? v32_rate_word_v32(rbit) : v32_rate_word(rbit));
    CHECK_EQ_I(A.rx.e_word, (a_v32 ? v32_rate_word_v32(rbit) : v32_rate_word(rbit)) | V32_RW_E);
    CHECK_EQ_I(C.rx.e_word, (a_v32 ? v32_rate_word_v32(rbit) : v32_rate_word(rbit)) | V32_RW_E);
    data("data", V32_BITRATE(want));
}

/* Opt-in longer run ("test_caller --sweep"). A fresh init in the same
 * storage on every call. Limit one end only, vary the relative start by
 * samples, one-way delay, echo, signal and noise levels, offset and drift. */
static void sweep(void)
{
    static const int delay[] = { 0, 1, 7, 20, 64, 160, 320, 800, 1600 };
    static const int level[] = { 3000, 4200, 2100 };
    static const int skew[] = { 0, 1, -1, 19, -23, 480, -960 };
    int rate, role, i, n;
    for (rate = 0; rate < V32_NRATES_BIS; rate++) for (role = 0; role < 2; role++) {
        for (i = 0; i < 378; i++) {
            v32line_cfg lc;
            v32_cfg ac;
            int off = skew[i / 27 % 7];
            line_cfg(&lc, delay[i % 9], i >= 189 ? 2 : 0);
            lc.seed = 1 + i;
            start(&lc, role ? V32_RALL : 1u << rate, role ? 1u << rate : V32_RALL);
            ac = A.cfg; ac.level = level[i / 9 % 3]; v32_init(&A, &ac);
            for (n = 0; n < (off < 0 ? -off : off); n++) v32_tick(off < 0 ? &A : &C, 0);
            if (!to_data(18000))
                printf("failed rate %d role %d case %d C %d/%d A %d/%d\n",
                       rate, role, i, C.failed_state, C.error, A.failed_state, A.error);
            CHECK(C.connected && A.connected && C.rate == rate && A.rate == rate);
        }
    }
}

/* Exact nonredundant mode against an automatic peer, either way round.
 * Tables 6 and 7/V.32: B6 on, B4/B5/B8 off, only B7/B11/B15 for sync. */
static void nr_call(int force)
{
    v32line_cfg lc;
    line_cfg(&lc, 160, 0);
    start(&lc, V32_RALL, V32_RALL);
    if (force & 1) v32_set_uncoded(&C);
    if (force & 2) v32_set_uncoded(&A);
    CHECK(to_data(18000));
    CHECK_EQ_I(C.bitrate, 9600); CHECK_EQ_I(A.bitrate, 9600);
    CHECK_EQ_I(C.r1_word, force & 2 ? 0x0311 : 0x0ff9);
    CHECK_EQ_I(C.r2_word, 0x0311); CHECK_EQ_I(C.r3_word, 0x0311);
    CHECK_EQ_I(A.rx.e_word, 0xf311); CHECK_EQ_I(C.rx.e_word, 0xf311);
    if (A.connected && C.connected) {
        data("V.32 nonredundant", 9600);
        CHECK_EQ_I(v32_retrain(&C), 0);
        CHECK(to_data(18000));
        CHECK_EQ_I(C.rx.e_word, 0xf311);
        data("after retrain", 9600);
    }
}

int main(int argc, char **argv)
{
    if (argc == 2 && !strcmp(argv[1], "--sweep")) {
        sweep();
        T_REPORT("V.32bis start-up sweep");
    }

    nr_call(1); nr_call(2); nr_call(3);
    v32line_cfg lc;
    printf("V.32bis calling modem against the answering modem\n");
    startup("clean, mu-law, echoes 15 / 20 dB", 40, 0, V32_RALL, V32_RALL, 4);
    startup("10 dB loss, echoes 12-18 dB, -45 dBm0 noise, 1 Hz, 100 ppm", 160, 1, V32_RALL, V32_RALL, 2);
    startup("the same, -60 dBm0 noise", 160, 2, V32_RALL, V32_RALL, 3);
#ifndef TEST_SHORT
    startup("100 ms round trip", 400, 0, V32_RALL, V32_RALL, 4);
    startup("a satellite hop, the answerer up to 9600", 2400, 0, V32_RALL, V32_R4800 | V32_R7200 | V32_R9600, 2);
    startup("caller 9600 only", 160, 1, V32_R9600, V32_RALL, 2);
    startup("caller 4800 only", 160, 1, V32_R4800, V32_RALL, 0);
#endif
    /* V.32terbo (docs/v32terbo-spec.md): both ends, then either end alone
     * (14400), then both on the impaired line (its rate by the error) */
    startup("V.32terbo both ends", 40, 0, V32_RALL | V32_RTERBO, V32_RALL | V32_RTERBO, 6);
    startup("V.32terbo the caller only", 40, 0, V32_RALL | V32_RTERBO, V32_RALL, 4);
#ifndef TEST_SHORT
    startup("V.32terbo the answerer only", 160, 0, V32_RALL, V32_RALL | V32_RTERBO, 4);
    startup("V.32terbo both, 16800 the top", 400, 0, V32_RALL | V32_R16800, V32_RALL | V32_RTERBO, 5);
    startup("V.32terbo both, the impaired line, -60 dBm0 noise", 160, 2, V32_RALL | V32_RTERBO, V32_RALL | V32_RTERBO, 3);
#endif
    /* our V.32terbo caller falls back to what the answerer has */
    against("V.32terbo caller, a V.32bis answerer", 0, 4);
    against("V.32terbo caller, a V.32 answerer", 1, 2);
    retrain(0);
    retrain(1);
    if (reneg_call("rate renegotiation, clean line", 160, 0, V32_RALL)) {
        reneg_step("the answerer's, down to 9600", 0, 2, 0, 2);
        reneg_step("the answerer's, up to 14400", 0, 4, 0, 4);
        reneg_step("the caller's, down to 7200", 1, 0, 1, 1);
        reneg_step("the caller's, up to 14400", 1, 0, 4, 4);
        reneg_step("the answerer's, down to 4800", 0, 0, 0, 0);
        reneg_step("both at once, the answerer's for 14400, the caller's for 9600", 2, 4, 2, 2);
        reneg_step("the caller's at the same rate", 1, 0, 2, 2);
    }
    if (reneg_call("the caller up to 9600", 160, 0, V32_R4800 | V32_R7200 | V32_R9600)) {
        reneg_step("the answerer's for 14400: the caller's R5 holds it (8 Note 1)", 0, 4, 0, 2);
        reneg_step("the caller's for 14400: its own R4 stops at 9600", 1, 0, 4, 2);
    }
    if (reneg_call("10 dB loss, -45 dBm0 noise, 1 Hz, 100 ppm", 160, 1, V32_RALL)) {
        reneg_step("the answerer's for 14400: the caller's R5 by its receiver's error", 0, 4, 0, 2);
        reneg_step("the caller's for 14400: the answerer's R5 the same", 1, 0, 4, 2);
    }
    /* data straight through on other lines: round trips of 10 ms to a
     * satellite hop, the impaired line quieter, both cuts (trellis, 4800) */
    {
        static const struct { const char *name; int delay, impaired; } ln[] = {
            { "5 ms each way", 40, 0 }, { "50 ms each way", 400, 0 },
            { "a satellite hop", 2400, 0 }, { "impaired, -60 dBm0 noise", 160, 2 },
        };
        unsigned i;
        for (i = 0; i < sizeof ln / sizeof ln[0]; i++) {
#ifdef TEST_SHORT
            if (i != 1) continue;
#endif
            if (!reneg_call(ln[i].name, ln[i].delay, ln[i].impaired, V32_RALL)) continue;
            reneg_step("the caller's at the same rate", 1, 0, C.rate, C.rate);
            reneg_step("the answerer's, down to 4800", 0, 0, 0, 0);
            reneg_step("the caller's, up from 4800 to 9600", 1, 0, 2, 2);
        }
    }
    mild();
#ifndef TEST_SHORT
    reneg_shaped();
#endif
    /* V.32terbo (docs/v32terbo-spec.md): renegotiation to and from 16800 and
     * 19200, R4 / R5 / E carrying B13 and B14; and against an end without
     * them, where every request stops at 14400 */
    if (reneg_call_rates("V.32terbo both ends, clean line", 160, 0, V32_RALL | V32_RTERBO, V32_RALL | V32_RTERBO)) {
        CHECK_EQ_I(C.bitrate, 19200);
        reneg_step("the answerer's, down to 16800", 0, 5, 0, 5);
        reneg_step("the caller's, down to 14400", 1, 0, 4, 4);
        reneg_step("the answerer's, up to 19200", 0, 6, 0, 6);
#ifndef TEST_SHORT
        reneg_step("the caller's, down to 9600", 1, 0, 2, 2);
        reneg_step("the caller's, up to 16800", 1, 0, 5, 5);
        reneg_step("both at once, the answerer's for 19200, the caller's for 14400", 2, 6, 4, 4);
        reneg_step("the answerer's, up to 19200 again", 0, 6, 0, 6);
#endif
    }
#ifndef TEST_SHORT
    if (reneg_call_rates("V.32terbo the caller only", 160, 0, V32_RALL | V32_RTERBO, V32_RALL)) {
        CHECK_EQ_I(C.bitrate, 14400);
        reneg_step("the answerer's, down to 9600", 0, 2, 0, 2);
        reneg_step("the caller's for 19200: the answerer's R5 holds it at 14400", 1, 0, 6, 4);
    }
    if (reneg_call_rates("V.32terbo the answerer only", 160, 0, V32_RALL, V32_RALL | V32_RTERBO)) {
        CHECK_EQ_I(C.bitrate, 14400);
        reneg_step("the caller's, down to 12000", 1, 0, 3, 3);
        reneg_step("the answerer's for 19200: the caller's R5 holds it at 14400", 0, 6, 0, 4);
    }
#endif
    if (reneg_call("the caller 14400 only", 160, 0, V32_R14400)) {
        /* R2 had 14400 alone: no R4 up to 9600 can meet it, so none is begun */
        CHECK_EQ_I(v32_renegotiate(&A, 2), -1); CHECK_EQ_I(A.rn, 0); CHECK_EQ_I(A.reneg_ours, 0);
        printf("  the answerer's for 9600, the caller's R2 14400 alone: refused (%d), no cleardown\n", A.rn);
        data("still", 14400);
        /* made to (as though R2 had more): the exchange ends as 8 Note 2 has it */
        A.r2_rates = V32_RALL;
        reneg_step("the answerer's for 9600 all the same: nothing in common (8 Note 2)", 0, 2, 0, -1);
    }
#ifndef TEST_SHORT
    policy_line();
    policy_terbo();
    policy_refused();
    policy_few_rates("the caller 14400 only", V32_R14400, 3);
    policy_few_rates("the caller 4800, 12000 and 14400", V32_R4800 | V32_R12000 | V32_R14400, 6);
    policy_few_rates("the caller 7200 and 14400", V32_R7200 | V32_R14400, 6);
    responder_lowest();
    far_never_completes();
#endif

    printf("  v32_retrain outside data mode: ");
    line_cfg(&lc, 40, 0);
    start(&lc, V32_RALL, V32_RALL);
    run(8000);
    CHECK_EQ_I(v32_retrain(&C), -1);
    printf("%d\n", v32_retrain(&C));

    /* the answerer goes away in data mode */
    line_cfg(&lc, 160, 1);
    start(&lc, V32_RALL, V32_RALL);
    CHECK(to_data(30000));
    run(8000);
    a_mute = 1;
    {
        long t0 = now;
        while (now - t0 < 8000L * 3 && C.state != V32S_FAILED) run(8);
        printf("  the answerer silent: caller state %d error %d after %.0f ms\n", C.state, C.error, (now - t0) / 8.0);
        CHECK_EQ_I(C.state, V32S_FAILED); CHECK_EQ_I(C.error, V32_ERR_CARRIER); CHECK_EQ_I(C.connected, 0);
        CHECK(now - t0 > 8 * 2400 && now - t0 < 8 * 2800);
    }

    /* no rate in common: R2 calls for a cleardown, so does R3 */
    line_cfg(&lc, 160, 0);
    start(&lc, V32_R14400, V32_R4800 | V32_R9600);
    CHECK(!to_data(30000));
    while (now < 8000L * 30 && C.state != V32S_FAILED) run(8);
    printf("  nothing in common: R2 %04x; caller state %d error %d, answerer error %d\n", C.r2_word, C.state, C.error, A.error);
    CHECK_EQ_I(C.r2_word, v32_rate_word(0));
    CHECK_EQ_I(C.state, V32S_FAILED); CHECK_EQ_I(C.error, V32_ERR_NO_RATE); CHECK_EQ_I(C.connected, 0);

    /* rates in common, but the answerer's R3 calls for a cleardown (it found
     * the line too poor for any of them: here it is made to) */
    line_cfg(&lc, 160, 0);
    start(&lc, V32_RALL, V32_RALL);
    while (now < 8000L * 30 && A.state != V32S_S2 && A.state != V32S_FAILED) run(1);
    A.r2_rates = 0;
    CHECK(!to_data(30000));
    while (now < 8000L * 30 && C.state != V32S_FAILED) run(8);
    printf("  R3 calling for a cleardown: caller state %d error %d\n", C.state, C.error);
    CHECK_EQ_I(C.state, V32S_FAILED); CHECK_EQ_I(C.error, V32_ERR_NO_RATE);
    {
        long i; double pw = 0;
        for (i = 0; i < 4000; i++) { int16_t tx = v32_tick(&C, 0); pw += (double)tx * tx; }
        CHECK(pw == 0);                          /* and silent */
    }

    /* no AC at all */
    line_cfg(&lc, 40, 0);
    start(&lc, V32_RALL, V32_RALL);
    a_mute = 1;
    run(8000L * 21);
    printf("  no answerer: caller state %d error %d\n", C.state, C.error);
    CHECK_EQ_I(C.state, V32S_FAILED); CHECK_EQ_I(C.error, V32_ERR_NO_TONE);
    T_REPORT("test_caller");
}
