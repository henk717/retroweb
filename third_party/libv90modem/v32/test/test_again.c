/* A retrain that does not go through the first time, either mode, over
 * sim/v32line: the far modem asks for it again in the middle of it (7.1,
 * 7.2: its AA or AC, as in data mode), a step of it meets its limit (a piece
 * of the signal cut out), or the E is damaged. Each goes into another
 * retrain; the modem gives up, as before, after three of its own in a row.
 * A first start-up is left as it was, and no round trip of a clean call is
 * taken for such a request: not on a line that takes the band's edges, where
 * the caller's S is nearly all 1800 Hz, and not when the far modem's last
 * tone ends late. A far modem that has gone, or that never trains, has its
 * end. */
#include <math.h>
#include <string.h>
#include "test.h"
#include "v32_priv.h"
#include "v32line.h"

static v32_t C, A;                 /* caller, answerer */
static v32line_t L;
static int16_t c_rx;
static long now, cut_from, cut_to; /* the caller's signal off in [cut_from, cut_to) */
static int  a_cut;                 /* ... the answerer's instead */
static int  hold_c, hold_a, late;  /* the caller's CC, the answerer's last AC, `late` samples longer than it should be */
static int  neg;                   /* 1: the caller's signal inverted from now on */
static uint32_t lf;
static long na, nc;                /* the longest far tone measured in training (half symbols), where it counts */

static int  gb(void *u) { (void)u; lf = lf * 1103515245u + 12345u; return (int)((lf >> 16) & 1); }
static void pb(void *u, int b) { (void)u; (void)b; }
static double tone(double hz) { return sin(2 * 3.14159265358979 * hz * (double)now / 8000.0); }
static int  off(void) { return now >= cut_from && now < cut_to; }

static double peer(void *u, double rx)
{
    long q = lrint(rx);
    int s = A.state;
    int16_t y;
    (void)u;
    if (hold_a > 0) { hold_a--; return 2000 * (tone(600) + tone(3000)); }
    y = v32_tick(&A, (int16_t)(q > 32767 ? 32767 : q < -32768 ? -32768 : q));
    if (late && a_cut && s == V32S_AC2 && A.state == V32S_SILENCE && A.retraining) hold_a = late;
    return a_cut && off() ? 0 : y;
}

static void run1(void)
{
    int s = C.state;
    int16_t y;
    if (hold_c > 0) { hold_c--; y = (int16_t)(4000 * tone(1800)); }
    else {
        y = v32_tick(&C, c_rx);
        if (late && !a_cut && s == V32S_C_CC && C.state == V32S_C_LISTEN && C.retraining) hold_c = late;
    }
    c_rx = v32line_tick(&L, !a_cut && off() ? 0 : neg ? (int16_t)-y : y, peer, NULL);
    now++;
    if (A.state >= V32S_SILENCE && A.state <= V32S_B1 && A.rx.pure_run > na) na = A.rx.pure_run;
    if (C.state > V32S_C_LISTEN && C.state <= V32S_C_B1 && C.rx.ac_pure > nc) nc = C.rx.ac_pure;
}

static int both(void)
{
    return C.state == V32S_DATA && A.state == V32S_DATA && C.connected && A.connected && !C.retraining && !A.retraining;
}
static int over(void) { return C.state == V32S_FAILED || A.state == V32S_FAILED; }

/* begin(): both ways' high-pass corner, Hz (0: none), and its order; a 17-tap
 * low-pass's corner (0: none); 1: echoes of 7 and 8 dB, not 12 and 15, 2: of
 * 5 and 6 dB, behind 16 dB of loss, not 6, and 2 dB more noise; the noise's
 * seed (0: 1) */
static struct { double hp; int order; double lp; int echo; uint32_t seed; } edge;
static void begin(int delay, unsigned rates)
{
    static double taps[17];
    int i;
    v32line_cfg lc;
    v32_cfg c;
    memset(&lc, 0, sizeof lc); memset(&c, 0, sizeof c);
    lc.mulaw = 1; lc.loss_db = edge.echo == 2 ? 16 : 6; lc.delay = delay; lc.seed = edge.seed ? edge.seed : 1;
    lc.near_db = lc.c_near_db = edge.echo == 2 ? 5 : edge.echo ? 7 : 12;
    lc.far_db = lc.c_far_db = edge.echo == 2 ? 6 : edge.echo ? 8 : 15;
    lc.noise_a_dbm0 = lc.noise_c_dbm0 = edge.echo == 2 ? -58 : -60;
    c.level = 3000; c.rates = rates; c.getbit = gb; c.putbit = pb;
    lf = 1; now = 0; cut_from = cut_to = -1; a_cut = 0; c_rx = 0; na = nc = 0;
    hold_c = hold_a = late = neg = 0;
    v32_init_call(&C, &c); v32_init(&A, &c);
    lc.edge_hp_hz = edge.hp; lc.edge_hp_order = edge.order; lc.edge_both = 1;
    if (edge.lp > 0) {
        double sum = 0;
        for (i = 0; i < 17; i++) {
            double x = i - 8, w = 3.14159265358979 * x;
            taps[i] = (0.54 + 0.46 * cos(w / 8.5)) * (i == 8 ? edge.lp / 4000 : sin(w * edge.lp / 4000) / w);
            sum += taps[i];
        }
        for (i = 0; i < 17; i++) taps[i] /= sum;
        lc.taps = taps; lc.ntaps = 17;
    }
    v32line_init(&L, &lc);
}

/* both ends a second into data mode (the last line's kept, to start the next
 * case on the same line from there) */
static int start(int delay, unsigned rates)
{
    static v32_t kC, kA; static v32line_t kL;
    static int16_t k_rx; static long k_now; static uint32_t k_lf;
    static int k_delay = -1; static unsigned k_rates;
    long t0;
    if (edge.hp > 0 || edge.lp > 0) k_delay = -1;
    if (delay == k_delay && rates == k_rates) {
        C = kC; A = kA; L = kL; c_rx = k_rx; now = k_now; lf = k_lf;
        cut_from = cut_to = -1; a_cut = 0; hold_c = hold_a = late = 0;
        return 1;
    }
    begin(delay, rates);
    while (now < 8000L * 40 && !both() && !over()) run1();
    if (!both()) return 0;
    for (t0 = now; now - t0 < 8000; ) run1();
    kC = C; kA = A; kL = L; k_rx = c_rx; k_now = now; k_lf = lf;
    if (!(edge.hp > 0 || edge.lp > 0)) { k_delay = delay; k_rates = rates; }
    return 1;
}

/* one end begins a retrain in data mode and, the other in state st for
 * `at` ms, begins it again */
static void again(int delay, unsigned rates, int by_answerer, int st, int at)
{
    v32_t *who = by_answerer ? &A : &C, *other = by_answerer ? &C : &A;
    long t0, t1 = -1;
    CHECK(start(delay, rates));
    CHECK_EQ_I(v32_retrain(who), 0);
    for (t0 = now; now - t0 < 8000L * 90; ) {
        run1();
        if (t1 < 0 && (int)other->state == st && other->retraining && other->t_state >= MS(at)) { t1 = now; v32_restart(who, V32_WHY_OURS); }
        if (t1 >= 0 && (over() || (both() && now - t1 > 800))) break;
    }
    printf("  round trip %4d ms, %s again, the other in state %2d: %s %5.2f s later; %d bit/s, retrains C %d A %d\n", delay / 4,
           by_answerer ? "AC" : "AA", st, t1 < 0 ? "NOT REACHED" : both() ? "data" : "LOST", (now - t1) / 8000.0, C.bitrate, C.retrains, A.retrains);
    CHECK(both());
    CHECK(C.bitrate >= 9600); CHECK_EQ_I(A.bitrate, C.bitrate);
    CHECK_EQ_I(A.rt_again, 0); CHECK_EQ_I(C.rt_again, 0);
}

/* the caller asks again `at` ms into the retrain that end `by` began half a
 * second into data mode, in the phase it sent in (inv 0) or the other: what
 * still arrives of the answerer's AC, a round trip after the caller's CC has
 * stopped, is no request to it, however short NT was measured, and the time
 * until data is under `most` s */
static void again_at(int delay, unsigned rates, int echo, int by, int inv, int at, double most)
{
    long t0;
    edge.echo = echo;
    begin(delay, rates);
    while (now < 8000L * 40 && !both() && !over()) run1();
    CHECK(both());
    for (t0 = now; now - t0 < 4000; ) run1();
    CHECK_EQ_I(v32_retrain(by ? &A : &C), 0);
    for (t0 = now; now - t0 < at * 8L; ) run1();
    v32_restart(&C, V32_WHY_OURS);
    neg = inv;
    for (t0 = now; now - t0 < 8000L * 90 && !over() && !(now - t0 > 800 && both()); ) run1();
    printf("  round trip %3d ms%s, the caller asks again %4d ms into %s retrain, its phase %s: %s %5.2f s later; retrains C %d A %d\n", delay / 4,
           echo ? ", strong echoes" : "", at, by ? "the answerer's" : "its", inv ? "the other" : "the same",
           both() ? "data" : "LOST", (now - t0) / 8000.0, C.retrains, A.retrains);
    CHECK(both());
    CHECK((double)(now - t0) < 8000 * most);
    memset(&edge, 0, sizeof edge);
    neg = 0;
}

/* the caller begins a retrain; one end's signal is off for `ms`, from `at`
 * ms after the answerer is in state st */
static void cut(int ans, int st, int at, int ms)
{
    long t0;
    int seen = 0;
    CHECK(start(160, V32_RALL));
    CHECK_EQ_I(v32_retrain(&C), 0);
    a_cut = ans;
    for (t0 = now; now - t0 < 8000L * 90; ) {
        run1();
        if (!seen && (int)A.state == st && A.retraining) { seen = 1; cut_from = now + at * 8L; cut_to = cut_from + ms * 8L; }
        if (over() || (seen && both())) break;
    }
    printf("  the %s's signal off %5d ms, %2d ms into the answerer's state %2d: %s after %5.2f s; retrains C %d A %d, errors C %d A %d\n",
           ans ? "answerer" : "caller", ms, at, st, both() ? "data" : "LOST", (now - t0) / 8000.0, C.retrains, A.retrains, C.error, A.error);
    CHECK(seen);
    CHECK(both());
}

/* a damaged E (no rate in it) heard in R3 */
static void bad_e(uint16_t w)
{
    long t0;
    int done = 0;
    CHECK(start(160, V32_RALL));
    CHECK_EQ_I(v32_retrain(&C), 0);
    for (t0 = now; now - t0 < 8000L * 60; ) {
        run1();
        if (!done && A.state == V32S_R3 && A.retraining && A.rx.mode == V32_RX_DD4) { done = 1; A.rx.e_word = w; }
        if (over() || (done && both())) break;
    }
    printf("  E %04x: %s after %.2f s, error %d\n", w, both() ? "data" : "ended", (now - t0) / 8000.0, A.error);
    CHECK(done);
    CHECK(both());
}

/* the far modem gone in a retrain: how long until we give up; and a first
 * start-up's limit, as it always was */
static void gone(int call, int first)
{
    v32_t *m = call ? &C : &A;
    long t0;
    if (first) begin(160, V32_RALL);
    else {
        CHECK(start(160, V32_RALL));
        CHECK_EQ_I(v32_retrain(m), 0);
    }
    while (now < 8000L * 60 && m->state != (call ? V32S_C_LISTEN : V32S_R1)) run1();
    a_cut = call; cut_from = now; cut_to = now + 8000L * 300;
    for (t0 = now; now - t0 < 8000L * 200 && m->state != V32S_FAILED; ) run1();
    printf("  the far modem gone in %s's %s: given up after %.2f s, retrains %d, error %d\n", call ? "the caller" : "the answerer",
           first ? "first start-up" : "retrain", (now - t0) / 8000.0, m->retrains, m->error);
    CHECK_EQ_I(m->state, V32S_FAILED);
    if (first) { CHECK_EQ_I(m->retrains, 0); CHECK(now - t0 < 8000L * 11); CHECK_EQ_I(m->error, V32_ERR_TRAIN); }
    else { CHECK_EQ_I(m->retrains, 2); CHECK_EQ_I(m->error, V32_ERR_NO_TONE); CHECK(now - t0 < 8000L * 20); }
}

/* the caller is there, but its S never gets through: three more retrains of
 * ours, then the end */
static void never(void)
{
    long t0;
    CHECK(start(160, V32_RALL));
    CHECK_EQ_I(v32_retrain(&A), 0);
    for (t0 = now; now - t0 < 8000L * 120 && A.state != V32S_FAILED; ) {
        run1();
        if (A.state == V32S_WAIT || A.state == V32S_RXTRAIN) { cut_from = now; cut_to = now + 2; }
    }
    printf("  the caller's S never heard: given up after %.2f s, retrains %d, error %d\n", (now - t0) / 8000.0, A.retrains, A.error);
    CHECK_EQ_I(A.state, V32S_FAILED); CHECK_EQ_I(A.error, V32_ERR_TRAIN); CHECK_EQ_I(A.retrains, 1 + 3);
    CHECK(now - t0 <= 8000L * 61);
}

/* ... and a caller that asks again whenever ours has waited 9 s: the whole
 * of it has one limit */
static void asks(int delay)
{
    long t0;
    CHECK(start(delay, V32_RALL));
    CHECK_EQ_I(v32_retrain(&A), 0);
    for (t0 = now; now - t0 < 8000L * 250 && A.state != V32S_FAILED && C.state != V32S_FAILED; ) {
        run1();
        if (A.state == V32S_RXTRAIN) {
            if (C.state != V32S_C_AA) { cut_from = now; cut_to = now + 2; }
            if (A.t_state > MS(9000) && C.state != V32S_C_AA) v32_restart(&C, V32_WHY_OURS);
        }
    }
    printf("  round trip %3d ms, the caller never trains and asks every 9 s: given up after %.2f s, retrains %d, error %d\n", delay / 4,
           (now - t0) / 8000.0, A.retrains, A.error);
    CHECK(now - t0 <= 8000L * 61);
    CHECK(A.state == V32S_FAILED || C.state == V32S_FAILED);
}

/* the far modem's last tone, the caller's CC or the answerer's second AC,
 * `ms` longer than it should be */
static void late_end(int delay, int ans, int ms)
{
    long t0;
    CHECK(start(delay, V32_RALL));
    CHECK_EQ_I(v32_retrain(ans ? &C : &A), 0);
    a_cut = ans; late = ms * 8;
    for (t0 = now; now - t0 < 8000L * 120 && !over() && !(now - t0 > 4000 && both()); ) run1();
    printf("  round trip %3d ms, the %s's last tone %4d ms too long: %s after %5.2f s; retrains C %d A %d\n", delay / 4,
           ans ? "answerer" : "caller", ms, both() ? "data" : "LOST", (now - t0) / 8000.0, C.retrains, A.retrains);
    CHECK(both());
    CHECK_EQ_I(A.retrains, 1); CHECK_EQ_I(C.retrains, 1);
}

/* a retrain with nothing wrong, begun by `by` (0 the caller), on a line with
 * a high-pass of `order` at hp Hz and a low-pass at lp Hz (0: none) */
static void plain(int delay, int by, unsigned rates, double hp, int order, double lp, int echo, uint32_t seed)
{
    long t0;
    edge.hp = hp; edge.order = order; edge.lp = lp; edge.echo = echo; edge.seed = seed;
    CHECK(start(delay, rates));
    na = nc = 0;
    CHECK_EQ_I(v32_retrain(by ? &A : &C), 0);
    for (t0 = now; now - t0 < 8000L * 60 && !over() && !(now - t0 > 800 && both()); ) run1();
    printf("  round trip %3d ms, %3.0f to %4.0f Hz%s, by the %s: %s %5.2f s later; retrains C %d A %d; far tone: answerer %ld, caller %ld\n",
           delay / 4, hp, lp > 0 ? lp : 4000, echo ? ", strong echoes" : "", by ? "answerer" : "caller",
           both() ? "data" : "LOST", (now - t0) / 8000.0, C.retrains, A.retrains, na, nc);
    CHECK(both());
    CHECK_EQ_I(A.retrains, 1); CHECK_EQ_I(C.retrains, 1);
    CHECK(na < 136); CHECK(nc < 136);
    memset(&edge, 0, sizeof edge);
}

int main(void)
{
#ifdef TEST_SHORT
#define SOME(i) ((i) % 3 == 2)              /* (under qemu: a few of the steps, one round trip) */
    enum { D0 = 1, D1 = 2 };
#else
#define SOME(i) ((void)(i), 1)
    enum { D0 = 0, D1 = 4 };
#endif
    static const int rtt[] = { 0, 200, 400, 800 };
    static const int as[] = { V32S_AC2, V32S_TRN1, V32S_R1, V32S_WAIT, V32S_RXTRAIN, V32S_S2, V32S_TRN2, V32S_R3 };
    static const int cs[] = { V32S_C_LISTEN, V32S_C_SNT, V32S_C_S, V32S_C_TRN, V32S_C_R2 };
    static const int at[] = { 1825, 3525, 2725 };
    static const int ms[] = { 1100, 1200, 2500 };
    unsigned i, d;
    printf("the retrain asked for again in the middle of it\n");
    for (d = D0; d < D1; d++) {
        for (i = 0; i < sizeof as / sizeof *as; i++) if (SOME(i)) again(rtt[d] * 4, V32_RALL, 0, as[i], rtt[d] ? 50 : 5);
        for (i = 0; i < sizeof cs / sizeof *cs; i++) if (SOME(i)) again(rtt[d] * 4, V32_RALL, 1, cs[i], rtt[d] ? 50 : 5);
    }
    printf("V.32terbo\n");
    again(160, V32_RALL | V32_RTERBO, 0, V32S_R1, 50);
    again(160, V32_RALL | V32_RTERBO, 0, V32S_RXTRAIN, 50);
    again(160, V32_RALL | V32_RTERBO, 1, V32S_C_LISTEN, 50);
    again(160, V32_RALL | V32_RTERBO, 1, V32S_C_R2, 50);
    printf("the answerer's last AC, still arriving, is no request\n");
    again_at(800, V32_RALL, 0, 0, 0, 2225, 8);
    for (i = 0; i < 3; i++) again_at(800, V32_RALL | V32_RTERBO, 2, i == 2, 1, at[i], 12);
    printf("NT measured short: the caller's S is as long as the round trip all the same\n");
    again_at(3200, V32_RALL, 0, 0, 0, 4425, 10);
    again_at(3200, V32_RALL | V32_RTERBO, 2, 0, 0, 1225, 10);
    again_at(1600, V32_RALL, 0, 0, 0, 2825, 8);
    printf("a step that fails\n");
    cut(0, V32S_R1, 0, 400);
    cut(0, V32S_WAIT, 0, 200);
    cut(0, V32S_WAIT, 40, 60);
    cut(0, V32S_WAIT, 40, 400);
    cut(0, V32S_R3, 0, 60);
    cut(1, V32S_S1, 0, 400);
    cut(1, V32S_S2, 0, 400);
    cut(1, V32S_R3, 0, 200);
    printf("the E\n");
    bad_e((uint16_t)(v32_rate_word(0) | V32_RW_E));
    printf("giving up\n");
    gone(0, 0); gone(1, 0); gone(0, 1); gone(1, 1);
    never();
    for (d = D0; d < D1; d++) asks(rtt[d] * 4);
    printf("the far modem's last tone ends late\n");
    for (d = D0; d < D1; d += 2) for (i = 0; i < sizeof ms / sizeof *ms; i++) { late_end(rtt[d] * 4, 0, ms[i]); late_end(rtt[d] * 4, 1, ms[i]); }
    printf("nothing wrong: one retrain; the longest far tone in it (a request is over 272 half symbols)\n");
    for (d = D0; d < D1; d++) plain(rtt[d] * 4, 0, V32_RALL, 0, 0, 0, 0, 0);
    /* the caller's S, NT and 256 T of it, nearly all at 1800 Hz: */
    plain(160, 0, V32_RALL, 800, 4, 0, 0, 0); plain(1600, 0, V32_RALL, 800, 4, 0, 0, 0);
    for (i = 0; i < 2; i++) {
        plain(1600, (int)i, V32_RALL, 650, 2, 2900, 0, 0);
        plain(1600, (int)i, V32_RALL | V32_RTERBO, 650, 2, 2900, 0, 0);
#ifndef TEST_SHORT
        plain(160, (int)i, V32_RALL, 600, 2, 2750, 0, 0);
        plain(3200, (int)i, V32_RALL, 600, 2, 2750, 0, 0);
        plain(3200, (int)i, V32_RALL, 850, 2, 3100, 1, 5);
#endif
    }
    T_REPORT("test_again");
}
