/* The endpoint (v42ec_t, answerer, MNP on) on the HST link's XID state
 * (hst_link.h HST_LINK_XID; the HST-XID spec, decision 5 and "MNP after
 * the switch"), with a stub pump here as test_ec_link.c has: a mailbox the
 * test owns and a get that returns it with the state the test sets. The
 * caller is sim/v42xid (the Courier's V.42 stage, [REC]) at 2400 bit/s,
 * then sim/mnppeer in xid_start mode at 9600 forward and 450 back. 1 ms
 * ticks. One line per case.
 *
 *   offer             our response is Task 2's (the set, no V.42 bis); xid_offered
 *   same_when_unlinked  unlinked, or the stub saying NONE: the 0.7 response,
 *                     then LAPM with V.42 bis
 *   commit_dm         on the DM: xid_commit within 1 ms, by DM; the mailbox's
 *                     agreement; MNP connected in LAPM's place; the info
 *   commit_carrier    the DM lost, the carrier's loss 200 ms on: by CARRIER
 *   dm_late           the DM 3 s after our response: declined at 3000 ms; a
 *                     later SABME: LAPM, no compression
 *   sabme             SABME after our set: declined, LAPM, no compression
 *   no_set            the caller's XID without a set: declined at our
 *                     response, LAPM with V.42 bis
 *   switch_data       ON, trained: our first frame LA 05 00 08; 8 KiB out (300
 *                     written before the commit), 1 KiB in, intact
 *   no_first_frame    ON, trained, a silent caller: NO_EC at trained + 5 s
 *   host_reset_at_connected  v42ec_reset at the first XID poll: the same offer */
#include <stdint.h>
#include "v42.h"
#include "hst_link.h"
#include "../../sim/v42xid.h"
#include "../../sim/mnppeer.h"
#include "test.h"

typedef struct { hst_link_t L; int state; } stub_t;
static hst_link_t *stub_get(void *ctx, int *state)
{
    stub_t *s = (stub_t *)ctx;
    *state = s->state;
    return s->state == HST_LINK_ON || s->state == HST_LINK_XID ? &s->L : NULL;
}

static stub_t S;
static v42ec_t E;
static v42ec_cfg_t C;
static hx_v42_t V;
static long now_ms, acc;
static long offered_ms, commit_ms, declined_ms;

static void ep_init(int link, int st)
{
    v42ec_cfg_default(&C, 0);
    C.mnp.enable = 1;
    v42ec_init(&E, &C);
    memset(&S, 0, sizeof S);
    S.state = st;
    S.L.offer_rates = 0x7C; S.L.cap_up_code = 6; S.L.role = HST_ROLE_FWD; S.L.fwd_code = 4;
    if (link) v42ec_set_link(&E, stub_get, &S);
    now_ms = acc = 0;
    offered_ms = commit_ms = declined_ms = -1;
}

static void caller_init(const hx_v42_cfg *c)
{
    hx_v42_init(&V, c);
}

/* one ms at 2400 bit/s with the V.42 caller */
static void ms_v42(void)
{
    long n, i;
    now_ms++;
    v42ec_tick(&E, 1);
    hx_v42_tick(&V, 1);
    n = now_ms * 12 / 5 - acc; acc += n;
    for (i = 0; i < n; i++) {
        int ours = v42ec_tx_bit(&E);
        v42ec_rx_bit(&E, hx_v42_tx_bit(&V));
        hx_v42_rx_bit(&V, ours);
    }
    if (offered_ms < 0 && S.L.xid_offered) offered_ms = now_ms;
    if (commit_ms < 0 && S.L.xid_commit) commit_ms = now_ms;
    if (declined_ms < 0 && S.L.xid_declined) declined_ms = now_ms;
}

static int run_v42(long max, int until_state)
{
    long i;
    for (i = 0; i < max; i++) {
        ms_v42();
        if (hx_v42_state(&V) == until_state) return 1;
        if (S.L.xid_commit || S.L.xid_declined) { if (until_state < 0) return 1; }
    }
    return 0;
}

static void st(v42ec_status_t *s) { v42ec_get_status(&E, s); }

static const uint8_t resp_hst[] = {
    0x03, 0xAF, 0x82, 0x80, 0x00, 0x13, 0x03, 0x03, 0x8A, 0x89, 0x00, 0x05, 0x02, 0x04, 0x00,
    0x06, 0x02, 0x04, 0x00, 0x07, 0x01, 0x0F, 0x08, 0x01, 0x0F,
    0xFF, 0xFF, 0x03, 0x48, 0x53, 0x54, 0xC0, 0x02, 0x07, 0x7C, 0xF1, 0x01, 0x06 };

static int offer_run(int reset_first)
{
    hx_v42_cfg c;
    ep_init(1, HST_LINK_XID);
    if (reset_first) {
        int bit;
        (void)v42ec_tx_bit(&E);                 /* the first XID poll */
        (void)bit;
        v42ec_reset(&E, &C);
    }
    hx_v42_defaults(&c);
    caller_init(&c);
    (void)run_v42(8000, HX_DM_SENT);
    return V.resp_len == (int)sizeof resp_hst && memcmp(V.resp, resp_hst, sizeof resp_hst) == 0;
}

static void offer(void)
{
    int ok = offer_run(0);
    CHECK(ok);
    CHECK_EQ_I(S.L.xid_offered, 1);
    CHECK_EQ_I(V.got_set, 1);
    printf("offer: our response %d octets with our set (Task 2's); xid_offered at %ld ms\n", V.resp_len, offered_ms);
}

static const uint8_t resp_07[] = {
    0x03, 0xAF, 0x82, 0x80, 0x00, 0x13, 0x03, 0x03, 0x8A, 0x89, 0x00, 0x05, 0x02, 0x04, 0x00,
    0x06, 0x02, 0x04, 0x00, 0x07, 0x01, 0x0F, 0x08, 0x01, 0x0F,
    0xF0, 0x00, 0x0F, 0x00, 0x03, 0x56, 0x34, 0x32, 0x01, 0x01, 0x03, 0x02, 0x02, 0x08, 0x00, 0x03, 0x01, 0x20 };

static int lapm_run(int link, int st_, int *comp)
{
    hx_v42_cfg c;
    v42ec_status_t s;
    int ok;
    ep_init(link, st_);
    hx_v42_defaults(&c);
    caller_init(&c);
    (void)run_v42(8000, HX_LAPM_UP);
    { int i; for (i = 0; i < 200; i++) ms_v42(); }
    ok = V.resp_len == (int)sizeof resp_07 && memcmp(V.resp, resp_07, sizeof resp_07) == 0;
    st(&s);
    *comp = s.comp_alg;
    return ok && hx_v42_state(&V) == HX_LAPM_UP && s.state == V42EC_CONNECTED && s.protocol == V42EC_PROTO_LAPM;
}

static void same_when_unlinked(void)
{
    int c1, c2, a = lapm_run(0, 0, &c1), b = lapm_run(1, HST_LINK_NONE, &c2);
    CHECK(a); CHECK(b);
    CHECK_EQ_I(c1, V42EC_COMP_V42BIS); CHECK_EQ_I(c2, V42EC_COMP_V42BIS);
    CHECK_EQ_I(S.L.xid_offered, 0);
    printf("same_when_unlinked: unlinked and NONE: the 0.7 response, LAPM with V.42 bis\n");
}

static void info_is(int via, int tf, int tr, int t1, int of, int or_, int o1, int by)
{
    v42ec_hst_info_t h;
    v42ec_get_hst_info(&E, &h);
    CHECK_EQ_I(h.via, via); CHECK_EQ_I(h.t_flags, tf); CHECK_EQ_I(h.t_rates, tr); CHECK_EQ_I(h.t_f1, t1);
    CHECK_EQ_I(h.o_flags, of); CHECK_EQ_I(h.o_rates, or_); CHECK_EQ_I(h.o_f1, o1); CHECK_EQ_I(h.by, by);
}

static void commit_dm_run(const hx_v42_cfg *c)
{
    ep_init(1, HST_LINK_XID);
    caller_init(c);
    (void)run_v42(8000, -1);
}

static void commit_dm(void)
{
    hx_v42_cfg c;
    v42ec_status_t s;
    hx_v42_defaults(&c);
    commit_dm_run(&c);
    st(&s);
    CHECK_EQ_I(S.L.xid_commit, 1);
    CHECK(V.dm_end_ms >= 0 && commit_ms - V.dm_end_ms <= 1 && commit_ms >= V.dm_end_ms);
    CHECK_EQ_I(S.L.xid_by, HST_XID_BY_DM);
    CHECK_EQ_I(S.L.agreed, 1); CHECK_EQ_I(S.L.agreed_rates, 0x7C); CHECK_EQ_I(S.L.back300, 0);
    CHECK_EQ_I(s.protocol, V42EC_PROTO_MNP); CHECK_EQ_I(s.state, V42EC_CONNECTED);
    CHECK_EQ_I(s.hst, 1); CHECK_EQ_I(s.mnp_streamlined, 1);
    info_is(V42EC_HST_VIA_XID, 0x07, 0xFC, 0x06, 0x07, 0x7C, 0x06, HST_XID_BY_DM);
    printf("commit_dm: commit %ld ms after the DM's end, by DM; agreed 0x7C, back 450; MNP connected; info via XID\n",
           commit_ms - V.dm_end_ms);
}

static void commit_carrier(void)
{
    hx_v42_cfg c;
    long i;
    hx_v42_defaults(&c);
    c.lose_dm = 1;
    ep_init(1, HST_LINK_XID);
    caller_init(&c);
    for (i = 0; i < 8000 && !S.L.xid_commit && !S.L.xid_declined; i++) {
        ms_v42();
        if (V.dm_end_ms >= 0 && now_ms == V.dm_end_ms + 200) S.L.xid_cd = 1;
    }
    CHECK_EQ_I(S.L.xid_commit, 1);
    CHECK_EQ_I(S.L.xid_by, HST_XID_BY_CARRIER);
    CHECK(commit_ms >= V.dm_end_ms + 200 && commit_ms <= V.dm_end_ms + 201);
    info_is(V42EC_HST_VIA_XID, 0x07, 0xFC, 0x06, 0x07, 0x7C, 0x06, HST_XID_BY_CARRIER);
    printf("commit_carrier: the DM lost; the carrier's loss 200 ms on: commit by CARRIER\n");
}

/* the caller's bits built here once hx_v42 is left: flags and frames */
static uint8_t cb[4000]; static int cb_n, cb_i;
static void cb_frame(const uint8_t *f, int n)
{
    v42hdlc_tx_t t;
    int k = 0;
    v42hdlc_tx_init(&t);
    v42hdlc_tx_flags(&t, 4);
    v42hdlc_tx_frame(&t, f, n, 0);
    cb_n = cb_i = 0;
    while (v42hdlc_tx_busy(&t) && k++ < 3000 && cb_n < (int)sizeof cb) cb[cb_n++] = (uint8_t)v42hdlc_tx_bit(&t);
}
static void ms_script(void)
{
    long n, i;
    now_ms++;
    v42ec_tick(&E, 1);
    n = now_ms * 12 / 5 - acc; acc += n;
    for (i = 0; i < n; i++) {
        (void)v42ec_tx_bit(&E);
        v42ec_rx_bit(&E, cb_i < cb_n ? cb[cb_i++] : (int)((0x7E >> (cb_i++ & 7)) & 1));
    }
}

static void dm_late(void)
{
    hx_v42_cfg c;
    v42ec_status_t s;
    static const uint8_t sabme[] = { 0x03, 0x7F };
    long i;
    hx_v42_defaults(&c);
    c.dm_ms = 3000;
    ep_init(1, HST_LINK_XID);
    caller_init(&c);
    (void)run_v42(12000, -1);
    CHECK_EQ_I(S.L.xid_declined, 1);
    CHECK_EQ_I(S.L.xid_commit, 0);
    CHECK(offered_ms >= 0 && labs(declined_ms - offered_ms - V42EC_XID_COMMIT_MS) <= 1);
    S.state = HST_LINK_NONE;
    for (i = 0; i < 4000; i++) ms_v42();                 /* the late DM, and its carrier off */
    CHECK_EQ_I(S.L.xid_commit, 0);
    cb_frame(sabme, 2);
    for (i = 0; i < 300; i++) ms_script();
    st(&s);
    CHECK_EQ_I(s.state, V42EC_CONNECTED); CHECK_EQ_I(s.protocol, V42EC_PROTO_LAPM);
    CHECK_EQ_I(s.comp_alg, V42EC_COMP_NONE);
    printf("dm_late: declined %ld ms after our response; the late DM ignored; a SABME: LAPM, no compression\n",
           declined_ms - offered_ms);
}

static void sabme(void)
{
    hx_v42_cfg c;
    v42ec_status_t s;
    v42ec_hst_info_t h;
    int i;
    hx_v42_defaults(&c);
    c.sabme = 1;
    ep_init(1, HST_LINK_XID);
    caller_init(&c);
    (void)run_v42(8000, HX_LAPM_UP);
    for (i = 0; i < 200; i++) ms_v42();
    st(&s);
    v42ec_get_hst_info(&E, &h);
    CHECK_EQ_I(S.L.xid_declined, 1); CHECK_EQ_I(S.L.xid_commit, 0);
    CHECK_EQ_I(s.state, V42EC_CONNECTED); CHECK_EQ_I(s.protocol, V42EC_PROTO_LAPM);
    CHECK_EQ_I(s.comp_alg, V42EC_COMP_NONE);
    CHECK_EQ_I(h.via, V42EC_HST_VIA_NONE);
    printf("sabme: declined; LAPM, no compression; via none\n");
}

static void no_set(void)
{
    hx_v42_cfg c;
    v42ec_status_t s;
    int i;
    hx_v42_defaults(&c);
    c.no_set = 1;
    ep_init(1, HST_LINK_XID);
    caller_init(&c);
    (void)run_v42(8000, HX_LAPM_UP);
    for (i = 0; i < 200; i++) ms_v42();
    st(&s);
    CHECK_EQ_I(S.L.xid_declined, 1); CHECK_EQ_I(S.L.xid_offered, 0);
    CHECK(V.resp_len == (int)sizeof resp_07 && memcmp(V.resp, resp_07, sizeof resp_07) == 0);
    CHECK_EQ_I(s.comp_alg, V42EC_COMP_V42BIS);
    printf("no_set: declined at our response (%ld ms), LAPM with V.42 bis\n", declined_ms);
}

/* ---- after the switch: mnppeer xid_start, 9600 forward, 450 back ---- */
static mnppeer_t P;
static v42hdlc_rx_t PR;
static long f_acc, b_acc;
static uint8_t first[8]; static int first_n;

static void peer_init(void)
{
    mnp_peer_cfg pc;
    memset(&pc, 0, sizeof pc);
    pc.xid_start = 1; pc.c0 = 1; pc.c0_flags = 0x07; pc.c0_rates = 0xFC; pc.ln_nsa_fixed = 1;
    mnppeer_init(&P, &pc);
    v42hdlc_rx_init(&PR);
    f_acc = b_acc = 0; first_n = 0;
}

static void ms_hst(int peer_on)
{
    long f, b, i;
    now_ms++;
    v42ec_tick(&E, 1);
    mnppeer_tick(&P, 1);
    f = now_ms * 48 / 5 - f_acc; f_acc += f;
    b = now_ms * 9 / 20 - b_acc; b_acc += b;
    for (i = 0; i < f; i++) {
        int bit = v42ec_tx_bit(&E), r;
        mnppeer_rx_bit(&P, bit);
        r = v42hdlc_rx_bit(&PR, bit);
        if (r > 0 && first_n == 0) { first_n = r < 8 ? r : 8; memcpy(first, PR.buf, (size_t)first_n); }
    }
    for (i = 0; i < b; i++) v42ec_rx_bit(&E, peer_on ? mnppeer_tx_bit(&P) : 1);
}

static uint8_t pat(size_t i, int k) { return (uint8_t)(i * 13u + (size_t)k * 101u + (i >> 9)); }

static void to_on(void)
{
    S.state = HST_LINK_ON;
    S.L.trained = 1; S.L.tx_bps = 9600; S.L.rx_bps = 450;
    now_ms = 0;
}

static void switch_data(void)
{
    hx_v42_cfg c;
    static uint8_t got_p[8192], got_e[1024], sent_p[1024];
    size_t wrote = 0, gp = 0, ge = 0, k;
    long i;
    int ok1, ok2;
    v42ec_status_t s;
    hx_v42_defaults(&c);
    ep_init(1, HST_LINK_XID);
    caller_init(&c);
    {
        uint8_t d[300];
        for (k = 0; k < 300; k++) d[k] = pat(k, 0);
        wrote = v42ec_write(&E, d, 300);
    }
    (void)run_v42(8000, -1);
    CHECK_EQ_I(S.L.xid_commit, 1);
    peer_init();
    to_on();
    for (k = 0; k < 1024; k++) sent_p[k] = pat(k, 1);
    (void)mnppeer_write(&P, sent_p, 1024);
    for (i = 0; i < 60000 && (gp < 8192 || ge < 1024); i++) {
        while (wrote < 8192) {
            uint8_t d[256];
            size_t n = 8192 - wrote < sizeof d ? 8192 - wrote : sizeof d, room = v42ec_write_space(&E);
            if (room == 0) break;
            if (n > room) n = room;
            for (k = 0; k < n; k++) d[k] = pat(wrote + k, 0);
            wrote += v42ec_write(&E, d, n);
        }
        ms_hst(1);
        gp += mnppeer_read(&P, got_p + gp, sizeof got_p - gp);
        ge += v42ec_read(&E, got_e + ge, sizeof got_e - ge);
    }
    ok1 = gp == 8192;
    for (k = 0; ok1 && k < 8192; k++) if (got_p[k] != pat(k, 0)) ok1 = 0;
    ok2 = ge == 1024 && memcmp(got_e, sent_p, 1024) == 0;
    st(&s);
    CHECK(first_n == 3 && first[0] == 0x05 && first[1] == 0x00 && first[2] == 0x08);
    CHECK(ok1); CHECK(ok2);
    CHECK_EQ_I(s.state, V42EC_CONNECTED);
    CHECK_EQ_I(S.L.la_rx, 1);
    printf("switch_data: first frame %02X %02X %02X; 8 KiB out (300 written before the commit) and 1 KiB in, "
           "intact (%ld ms)\n", first[0], first[1], first[2], i);
}

static void no_first_frame(void)
{
    hx_v42_cfg c;
    v42ec_status_t s;
    long i, end = -1;
    hx_v42_defaults(&c);
    ep_init(1, HST_LINK_XID);
    caller_init(&c);
    (void)run_v42(8000, -1);
    peer_init();
    to_on();
    for (i = 0; i < 7000 && end < 0; i++) {
        ms_hst(0);
        if (v42ec_state(&E) == V42EC_DISCONNECTED) end = now_ms;
    }
    st(&s);
    CHECK_EQ_I(s.state, V42EC_DISCONNECTED);
    CHECK_EQ_I(s.reason, V42EC_R_NO_EC);
    CHECK(labs(end - V42EC_HST_WINDOW_MS) <= 1);
    printf("no_first_frame: a silent caller: NO_EC %ld ms after trained\n", end);
}

static void host_reset_at_connected(void)
{
    int ok = offer_run(1);
    CHECK(ok);
    CHECK_EQ_I(S.L.xid_offered, 1);
    printf("host_reset_at_connected: the reset at the first XID poll: the same offer\n");
}

int main(void)
{
    offer();
    same_when_unlinked();
    commit_dm();
    commit_carrier();
    dm_late();
    sabme();
    no_set();
    switch_data();
    no_first_frame();
    host_reset_at_connected();
    T_REPORT("test_ec_xid");
}
