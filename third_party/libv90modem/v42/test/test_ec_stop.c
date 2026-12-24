/* The line stopped (v42ec_line_stopped) before the link is up: a retrain
 * in the first seconds of data mode. Nothing can be sent or answered then,
 * so no timer of the endpoint may use the stop up, but a release's. 33 line
 * bits a millisecond each way, the API's defaults (T400 750 ms calling,
 * 3000 answering), both ends told of every stop. The live line before and
 * after a stop is the same in every case, so the result has to be the one
 * with no stop (the first of each group, the control):
 *   - T400, answering (the caller's ODP 1 s of live line after the start)
 *     and calling (the stop 3 ms into its ODP);
 *   - the establishment (XID, SABME, establish_ms), either role;
 *   - an MNP caller's LR, start-stop and HDLC, and its LR answered in a
 *     stop; LR bits that still arrive after the stop was told;
 *   - an HST call's window for the LR;
 *   - a stop not told, for comparison: T400 runs out in it, as before;
 *   - a release during a stop still runs out. */
#include <stdint.h>
#include "v42.h"
#include "hst_link.h"
#include "../../sim/mnppeer.h"
#include "test.h"

static const char *const sn[] = { "detect", "establish", "connected", "async", "releasing", "disconnected" };
static v42ec_t A, B;            /* the caller, the answerer */
static mnppeer_t P;

static void init(void)
{
    v42ec_cfg_t ca, cb;
    v42ec_cfg_default(&ca, 1); v42ec_cfg_default(&cb, 0);
    cb.t400_ms = V42EC_T400_ANS_MS;     /* as v90m_ec_cfg_default */
    v42ec_init(&A, &ca); v42ec_init(&B, &cb);
}
/* n ms of live line; the caller's modem sends marks while its endpoint is not started */
static void live(int n, int a_on)
{
    while (n-- > 0) {
        int i;
        for (i = 0; i < 33; i++) {
            int a = a_on ? v42ec_tx_bit(&A) : 1, b = v42ec_tx_bit(&B);
            v42ec_rx_bit(&B, a);
            if (a_on) v42ec_rx_bit(&A, b);
        }
        if (a_on) v42ec_tick(&A, 1);
        v42ec_tick(&B, 1);
    }
}
/* len ms with no line */
static void stop(int len, int tell, int a_on)
{
    int i;
    if (tell) { v42ec_line_stopped(&B); if (a_on) v42ec_line_stopped(&A); }
    for (i = 0; i < len; i++) { if (a_on) v42ec_tick(&A, 1); v42ec_tick(&B, 1); }
    if (tell) { v42ec_line_restored(&B); if (a_on) v42ec_line_restored(&A); }
}

static void t400_answering(int len, int tell, int want)
{
    init();
    live(500, 0); stop(len, tell, 0); live(500, 0); live(3000, 1);
    printf("  T400 answering, stop of %5d ms%s: %s, caller %s\n", len, tell ? "" : " not told", sn[B.state], sn[A.state]);
    CHECK_EQ_I(B.state, want); CHECK_EQ_I(A.state, want);
}
static void t400_calling(int len)
{
    init();
    v42ec_tx_bit(&A);
    { int i; for (i = 0; i < 24; i++) { v42ec_rx_bit(&B, v42ec_tx_bit(&A)); v42ec_rx_bit(&A, v42ec_tx_bit(&B)); } }
    CHECK_EQ_I(A.state, V42EC_DETECT);
    stop(len, 1, 1); live(4000, 1);
    printf("  T400 calling, stop of %5d ms: %s, answerer %s\n", len, sn[A.state], sn[B.state]);
    CHECK_EQ_I(A.state, V42EC_CONNECTED); CHECK_EQ_I(B.state, V42EC_CONNECTED);
}
static void establishing(int len)
{
    init();
    live(20, 1);
    CHECK_EQ_I(A.state, V42EC_ESTABLISH); CHECK_EQ_I(B.state, V42EC_ESTABLISH);
    stop(len, 1, 1); live(4000, 1);
    printf("  establishing, stop of %5d ms: caller %s (%d), answerer %s (%d)\n", len, sn[A.state], A.reason, sn[B.state], B.reason);
    CHECK_EQ_I(A.state, V42EC_CONNECTED); CHECK_EQ_I(B.state, V42EC_CONNECTED);
}

/* ---- MNP: sim/mnppeer calls */
static void mnp_start(int framing)
{
    mnp_peer_cfg c;
    v42ec_cfg_t cb;
    v42ec_cfg_default(&cb, 0);
    cb.t400_ms = V42EC_T400_ANS_MS; cb.mnp.enable = 1;
    v42ec_init(&B, &cb);
    (void)v42ec_set_rates(&B, 14400, 14400);
    memset(&c, 0, sizeof c);
    c.originator = 1; c.framing = framing; c.k = 8; c.n401 = 64; c.send_opt = 1; c.opt = 2; c.seed = 5u;
    c.tx_bps = c.rx_bps = 14400;
    mnppeer_init(&P, &c);
}
static void mnp_live(int n, int p_on)
{
    while (n-- > 0) {
        int i;
        for (i = 0; i < 14; i++) {
            int x = p_on ? mnppeer_tx_bit(&P) : 1, y = v42ec_tx_bit(&B);
            v42ec_rx_bit(&B, x);
            if (p_on) mnppeer_rx_bit(&P, y);
        }
        if (p_on) mnppeer_tick(&P, 1);
        v42ec_tick(&B, 1);
    }
}
/* the peer's bits to our receiver, until its LR is taken or n have gone */
static void lr_bits(int n)
{
    int i;
    for (i = 0; i < n && B.protocol != V42EC_PROTO_MNP; i++) {
        if (i % 14 == 0) mnppeer_tick(&P, 1);
        v42ec_rx_bit(&B, mnppeer_tx_bit(&P));
    }
}
/* where: 0 before the LR, 1 the LR taken and our answer not out yet,
 * 2 the stop told while the LR's last bits still come */
static void mnp(int framing, int where, int len)
{
    static const char *const wn[] = { "before its LR", "our LR owed", "inside its LR" };
    int i;
    mnp_start(framing);
    mnp_live(500, 0);
    if (where == 0) stop(len, 1, 0);
    mnp_live(500, 0);
    if (where == 1) {
        lr_bits(4000);
        CHECK_EQ_I(B.protocol, V42EC_PROTO_MNP);
        stop(len, 1, 0);
    } else if (where == 2) {
        lr_bits(100);
        CHECK_EQ_I(B.state, V42EC_DETECT);
        v42ec_line_stopped(&B);
        lr_bits(4000);
        CHECK_EQ_I(B.protocol, V42EC_PROTO_MNP);
        for (i = 0; i < len; i++) v42ec_tick(&B, 1);
        v42ec_line_restored(&B);
    }
    mnp_live(6000, 1);
    printf("  MNP framing %d, stop of %5d ms %-14s: %s, protocol %d\n", framing, len, wn[where], sn[B.state], B.protocol);
    CHECK_EQ_I(B.state, V42EC_CONNECTED); CHECK_EQ_I(B.protocol, V42EC_PROTO_MNP);
    CHECK_EQ_I(mnppeer_state(&P), MNPP_CONNECTED);
}

/* ---- an HST call: the window for the caller's LR (V42EC_HST_WINDOW_MS) */
static hst_link_t L;
static hst_link_t *get_on(void *ctx, int *state) { (void)ctx; *state = HST_LINK_ON; return &L; }
static void hst_window(int len)
{
    mnp_start(3);
    memset(&L, 0, sizeof L);
    L.offer_rates = 0xFC; L.trained = 1; L.role = HST_ROLE_FWD; L.tx_bps = 9600; L.rx_bps = 450; L.fwd_code = 4;
    v42ec_set_link(&B, get_on, NULL);
    mnp_live(500, 0); stop(len, 1, 0); mnp_live(500, 0); mnp_live(3000, 1);
    printf("  HST window, stop of %5d ms: %s (%d)\n", len, sn[B.state], B.reason);
    CHECK_EQ_I(B.state, V42EC_CONNECTED);
}
static void hst_window_ends(void)
{
    int t;
    hst_window(0);
    mnp_start(3); L.ep_seen = 0;
    v42ec_set_link(&B, get_on, NULL);
    for (t = 0; t < 20000 && B.state != V42EC_DISCONNECTED; t++) mnp_live(1, 0);
    CHECK(t >= V42EC_HST_WINDOW_MS && t <= V42EC_HST_WINDOW_MS + 10);
    CHECK_EQ_I(B.reason, V42EC_R_NO_EC);
}

int main(void)
{
    static const int len[] = { 0, 1900, 2100, 8000, 35000 };
    int i, f, w;
    for (i = 0; i < 5; i++) t400_answering(len[i], 1, V42EC_CONNECTED);
    t400_answering(8000, 0, V42EC_ASYNC);
    for (i = 0; i < 5; i++) t400_calling(len[i]);
    for (i = 0; i < 5; i++) establishing(len[i]);
    for (f = 2; f <= 3; f++) for (w = 0; w < 3; w++) { mnp(f, w, 0); mnp(f, w, 8000); mnp(f, w, 35000); }
    hst_window_ends();
    hst_window(3000); hst_window(8000); hst_window(35000);

    /* T400 itself, counted over the stop: 3 s of live line, not more */
    init();
    live(1000, 0); stop(8000, 1, 0); live(1990, 0);
    CHECK_EQ_I(B.state, V42EC_DETECT);
    live(20, 0);
    CHECK_EQ_I(B.state, V42EC_ASYNC);

    /* a release while stopped */
    init(); live(1000, 1);
    CHECK_EQ_I(B.state, V42EC_CONNECTED);
    v42ec_line_stopped(&B); v42ec_release(&B);
    for (i = 0; i < 60000 && B.state != V42EC_DISCONNECTED; i++) v42ec_tick(&B, 1);
    CHECK_EQ_I(B.state, V42EC_DISCONNECTED); CHECK(i < 12000);
    T_REPORT("test_ec_stop");
}
