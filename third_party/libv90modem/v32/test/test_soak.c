/* 30 minutes of data mode between this directory's calling and answering
 * modems on a clean line at 4800 bit/s, the policy off (no renegotiation or
 * retrain is asked for by either end), counting what each end's preamble
 * detector takes for the far end's renegotiation (8.2) in the data: the
 * calling end's AC detector (its reversal, ac_rev), the answering end's
 * 1800 Hz detector (rev_count). Each such false start stalls the data for
 * up to 3 s and the round trip and then retrains. Also counted: how often a
 * receiver held its data back for a suspected preamble (v32rx_hold), and
 * whether every bit came through right (each hold must give back what it
 * held, in order). Reports; it asserts only that the call stays up and the
 * data is right outside any false start (0.9.0 review: a model of the AC
 * detector predicts about one false reversal in 25 to 45 min at 4800). */
#include <string.h>
#include "test.h"
#include "v32_priv.h"
#include "v32line.h"

#ifdef TEST_SHORT
#define MINUTES 1
#else
#define MINUTES 30
#endif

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

static v32_t C, A;
static v32line_t L;
static src_t c_src, a_src; static chk_t c_chk, a_chk;
static int16_t c_rx;

static int  c_get(void *u) { (void)u; return src_bit(&c_src); }
static void c_put(void *u, int b) { (void)u; chk_bit(&c_chk, b); }
static int  a_get(void *u) { (void)u; return src_bit(&a_src); }
static void a_put(void *u, int b) { (void)u; chk_bit(&a_chk, b); }

static double peer(void *u, double rx)
{
    long q = lrint(rx);
    (void)u;
    return v32_tick(&A, (int16_t)(q > 32767 ? 32767 : q < -32768 ? -32768 : q));
}

int main(void)
{
    v32line_cfg lc;
    v32_cfg cc, ac;
    long n, end, c_holds = 0, a_holds = 0;
    int c_was = 0, a_was = 0;
    printf("V.32bis soak: %d min of data mode at 4800, clean line, the policy off\n", MINUTES);
    memset(&lc, 0, sizeof lc);
    lc.mulaw = 1; lc.loss_db = 6; lc.delay = 160; lc.seed = 1;
    lc.near_db = 15; lc.far_db = 20; lc.c_near_db = 15; lc.c_far_db = 20;
    lc.noise_a_dbm0 = lc.noise_c_dbm0 = -300;
    memset(&c_src, 0, sizeof c_src); memset(&a_src, 0, sizeof a_src);
    memset(&c_chk, 0, sizeof c_chk); memset(&a_chk, 0, sizeof a_chk);
    c_src.l = a_chk.l = 1; a_src.l = c_chk.l = 7;
    memset(&cc, 0, sizeof cc);
    cc.level = 3000; cc.rates = V32_R4800; cc.getbit = c_get; cc.putbit = c_put; cc.no_auto_retrain = 1;
    v32_init_call(&C, &cc);
    memset(&ac, 0, sizeof ac);
    ac.level = 3000; ac.rates = V32_RALL; ac.getbit = a_get; ac.putbit = a_put; ac.no_auto_retrain = 1;
    v32_init(&A, &ac);
    v32line_init(&L, &lc);
    c_rx = 0;
    for (n = 0; n < 8000L * 30 && !(C.connected && A.connected); n++) c_rx = v32line_tick(&L, v32_tick(&C, c_rx), peer, NULL);
    CHECK(C.connected && A.connected);
    CHECK_EQ_I(C.bitrate, 4800);
    end = n + 8000L * 60 * MINUTES;
    for (; n < end && C.state != V32S_FAILED && A.state != V32S_FAILED; n++) {
        c_rx = v32line_tick(&L, v32_tick(&C, c_rx), peer, NULL);
        if (C.rx.hold && !c_was) c_holds++;
        if (A.rx.hold && !a_was) a_holds++;
        c_was = C.rx.hold; a_was = A.rx.hold;
    }
    printf("  %ld s of data: false preambles heard: calling end %d, answering end %d; retrains %d / %d; data held back for a suspected one %ld / %ld times\n",
           (n - (end - 8000L * 60 * MINUTES)) / 8000, C.renegotiations, A.renegotiations, C.retrains, A.retrains, c_holds, a_holds);
    printf("  bits: caller -> answerer %ld (%ld wrong), answerer -> caller %ld (%ld wrong)\n", a_chk.bits, a_chk.errs, c_chk.bits, c_chk.errs);
    CHECK(C.state != V32S_FAILED && A.state != V32S_FAILED);
    /* every bit right while no false start broke the stream */
    if (!C.renegotiations && !A.renegotiations && !C.retrains && !A.retrains) { CHECK_EQ_I(a_chk.errs, 0); CHECK_EQ_I(c_chk.errs, 0); }
    CHECK(a_chk.bits > 4800L * 60 * MINUTES * 9 / 10);
    T_REPORT("test_soak");
}
