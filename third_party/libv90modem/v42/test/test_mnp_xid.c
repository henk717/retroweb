/* v42/mnp: MNP-HST started with no LR (mnp_start_xid; the HST-XID spec,
 * "MNP after the switch"), against sim/mnppeer in xid_start mode (the
 * Courier as recorded: no LR, LA 05 00 08 first, every LN with N(SA) 1),
 * through a small HDLC framer here (v42_hdlc.h, FCS-16): 9600 bit/s our
 * way, 450 back, 1 ms ticks. The pump is a stub: it sets the rates, says
 * when the line is restored, and carries out a rate order by bumping the
 * epoch; the endpoint's part (an LNA's closing flag gone before its order)
 * is done here as v42.c does it.
 *
 *   first_frame  held (stopped) through 10 s: nothing; restored: our first
 *                frame LA 05 00 08, no retransmission counted
 *   confirm      heard and la_rx only after the peer's first frame
 *   data         4096 octets each way; our LTs at most 64, the first 04 01;
 *                a peer LT of 200 octets taken (rx_n401)
 *   attention    the peer's 0x35, 0x36, 0x37 all with N(SA) 1: rate_order
 *                0x35, then 0x36, each once, after its LNA; 0x37 an LNA and
 *                a violation, no order
 *   usr_short    a real Courier's short LTs (`N(S)<<4 | 8+n`, n 1 to 3) and LT with
 *                an LA (`08`), fed directly: taken, in order
 *   la_rules    the confirming LA first, then the LT taken (#66)
 *   size        sizeof(mnp_t) <= 4096
 * One line per case. */
#include <stdint.h>
#include "mnp.h"
#include "v42_hdlc.h"
#include "../../sim/mnppeer.h"
#include "test.h"

static mnp_t M;
static mnp_cfg_t MC;
static hst_link_t L;
static mnppeer_t P;
static v42hdlc_tx_t HT;
static v42hdlc_rx_t HR, PR;          /* our receiver; the test's view of our frames */
static long ms_now, fwd_acc, back_acc;
static int lna_wait;                 /* our LNA granting a change framed: its closing flag awaited */
static unsigned long lna_frame;
static int orders[8], norders;
static uint8_t first[8]; int first_n;
static int lt_max, lt_first_ns, ours_lt;
static uint8_t peer_sent[8192], peer_got[8192], our_got[8192];
static size_t peer_sent_n, peer_got_n, our_got_n, our_sent_n;

static int rig_k;               /* > 0: our configured k (k_pinned) */
static void rig(int peer_n401)
{
    mnp_xid_t x;
    mnp_peer_cfg pc;
    mnp_cfg_default(&MC);
    if (rig_k) MC.k = rig_k;
    memset(&L, 0, sizeof L);
    L.role = HST_ROLE_FWD; L.cap_up_code = 6; L.offer_rates = 0x7C; L.fwd_code = 4;
    L.tx_bps = 9600; L.rx_bps = 450;
    x.rates = 0x7C; x.back300 = 0;
    mnp_start_xid(&M, &MC, &x, &L);
    mnp_set_rates(&M, 9600, 450);
    memset(&pc, 0, sizeof pc);
    pc.xid_start = 1; pc.c0 = 1; pc.c0_flags = 0x07; pc.c0_rates = 0xFC;
    pc.ln_nsa_fixed = 1; pc.n401 = peer_n401;
    mnppeer_init(&P, &pc);
    v42hdlc_tx_init(&HT); v42hdlc_rx_init(&HR); v42hdlc_rx_init(&PR);
    ms_now = fwd_acc = back_acc = 0;
    lna_wait = 0; norders = 0; first_n = 0; lt_max = 0; lt_first_ns = -1; ours_lt = 0;
    peer_sent_n = peer_got_n = our_got_n = our_sent_n = 0;
}

/* our next bit (9600 bit/s forward) */
static int our_bit(void)
{
    if (v42hdlc_tx_need_frame(&HT)) {
        uint8_t f[MNP_MAX_BODY];
        int n = mnp_tx_frame(&M, f);
        if (n > 0) {
            (void)v42hdlc_tx_frame(&HT, f, n, 0);
            if (M.rev_lna_out) { M.rev_lna_out = 0; lna_wait = 1; lna_frame = HT.frames; }
        }
    }
    {
        int b = v42hdlc_tx_bit(&HT);
        /* v42.c's hst_tx_after: the LNA's closing flag gone, its order told */
        if (lna_wait && HT.frames - lna_frame >= 1 && !HT.in_frame && HT.nbits == 0) {
            lna_wait = 0;
            if (M.rate_grant) { L.rate_order = M.rate_grant; M.rate_grant = 0; }
        }
        return b;
    }
}

static void peer_hears(int bit)
{
    int r = v42hdlc_rx_bit(&PR, bit);
    mnppeer_rx_bit(&P, bit);
    if (r > 0) {
        if (first_n == 0) { first_n = r < 8 ? r : 8; memcpy(first, PR.buf, (size_t)first_n); }
        if (PR.buf[0] == 0x04 && r >= 2) {
            ours_lt++;
            if (lt_first_ns < 0) lt_first_ns = PR.buf[1];
            if (r - 2 > lt_max) lt_max = r - 2;
        }
    }
}

static void we_hear(int bit)
{
    int r = v42hdlc_rx_bit(&HR, bit);
    if (r > 0) mnp_rx_frame(&M, HR.buf, r);
    else if (r == V42HDLC_RX_BAD_FCS || r == V42HDLC_RX_LONG) mnp_rx_bad(&M);
}

/* one ms: ticks, the bits of each way, the stub pump, the data */
static void step(int restored)
{
    long f, b, i;
    const uint8_t *p;
    int n;
    ms_now++;
    mnp_tick(&M, 1);
    mnppeer_tick(&P, 1);
    mnp_hst_poll(&M, &L, 1, 0);
    if (L.rate_order) {                     /* the pump: the change done */
        if (norders < 8) orders[norders++] = L.rate_order;
        L.fwd_code = L.rate_order & 15;
        L.rate_order = 0;
        L.epoch++;
    }
    f = ms_now * 9600 / 1000 - fwd_acc; fwd_acc += f;
    b = ms_now * 450 / 1000 - back_acc; back_acc += b;
    for (i = 0; i < f; i++) peer_hears(restored ? our_bit() : 1);
    for (i = 0; i < b; i++) we_hear(mnppeer_tx_bit(&P));
    while ((n = mnp_rx_avail(&M, &p)) > 0) {
        if (our_got_n + (size_t)n <= sizeof our_got) { memcpy(our_got + our_got_n, p, (size_t)n); our_got_n += (size_t)n; }
        mnp_rx_consume(&M, n);
    }
    peer_got_n += mnppeer_read(&P, peer_got + peer_got_n, sizeof peer_got - peer_got_n);
}

static void first_frame(void)
{
    long i;
    unsigned long retx;
    rig(0);
    for (i = 0; i < 10000; i++) {
        uint8_t f[MNP_MAX_BODY];
        mnp_tick(&M, 1);
        if (mnp_tx_frame(&M, f) != 0) break;
    }
    CHECK_EQ_I(i, 10000);
    retx = M.tx_retx + M.t401_expiries;
    mnp_line_restored(&M);
    for (i = 0; i < 100; i++) step(1);
    CHECK_EQ_I(first_n, 3);
    CHECK(first_n == 3 && first[0] == 0x05 && first[1] == 0x00 && first[2] == 0x08);
    CHECK_EQ_I(M.tx_retx + M.t401_expiries, retx);
    CHECK_EQ_I(M.state, MNP_S_CONNECTED);
    printf("first_frame: nothing through 10 s held; restored, first frame %02X %02X %02X; no retransmission\n",
           first[0], first[1], first[2]);
}

static void confirm(void)
{
    int before = -1, i;
    rig(0);
    mnp_line_restored(&M);
    for (i = 0; i < 2000 && !M.heard; i++) { step(1); before = L.la_rx; }
    CHECK_EQ_I(M.heard, 1);
    CHECK_EQ_I(before, 0);
    step(1);
    CHECK_EQ_I(L.la_rx, 1);
    printf("confirm: heard after the peer's first frame (%d ms); la_rx 0 before, 1 at the next poll\n", i);
}

static uint8_t pat(size_t i, int k) { return (uint8_t)(i * 7u + (size_t)k * 31u + (i >> 8)); }

static void data(void)
{
    long i, took;
    int ok_ours, ok_peer;
    rig(200);
    mnp_line_restored(&M);
    for (i = 0; i < 4096; i++) peer_sent[i] = pat((size_t)i, 2);
    peer_sent_n = mnppeer_write(&P, peer_sent, 4096);
    for (i = 0; i < 120000 && (our_sent_n < 4096 || peer_got_n < 4096 || our_got_n < 4096); i++) {
        while (our_sent_n < 4096 && mnp_can_send(&M) > 0) {
            uint8_t d[MNP_MAX_N401];
            int n = mnp_can_send(&M), k;
            if ((size_t)n > 4096 - our_sent_n) n = (int)(4096 - our_sent_n);
            for (k = 0; k < n; k++) d[k] = pat(our_sent_n + (size_t)k, 1);
            if (mnp_send(&M, d, n) != 0) break;
            our_sent_n += (size_t)n;
        }
        step(1);
    }
    took = i;
    ok_ours = peer_got_n == 4096;
    for (i = 0; ok_ours && i < 4096; i++) if (peer_got[i] != pat((size_t)i, 1)) ok_ours = 0;
    ok_peer = our_got_n == 4096 && memcmp(our_got, peer_sent, 4096) == 0;
    CHECK(ok_ours); CHECK(ok_peer);
    CHECK(lt_max <= 64); CHECK_EQ_I(lt_first_ns, 1);
    CHECK(M.rx_lt > 0 && M.rx_dropped == 0);
    CHECK_EQ_I(M.rx_bad, 0);
    printf("data: 4096 octets each way intact (%ld ms); our LTs at most %d octets, the first N(S) %d; the "
           "peer's LTs of 200 taken (%lu)\n", took, lt_max, lt_first_ns, M.rx_lt);
}

static void attention(void)
{
    int i;
    unsigned long v0;
    rig(0);
    mnp_line_restored(&M);
    for (i = 0; i < 1500; i++) step(1);
    v0 = M.violations;
    mnppeer_send_ln(&P, 0x35);
    for (i = 0; i < 3000; i++) step(1);
    mnppeer_send_ln(&P, 0x36);
    for (i = 0; i < 3000; i++) step(1);
    mnppeer_send_ln(&P, 0x37);
    for (i = 0; i < 3000; i++) step(1);
    CHECK_EQ_I(norders, 2);
    CHECK(norders >= 2 && orders[0] == 0x35 && orders[1] == 0x36);
    CHECK_EQ_I(M.violations, v0 + 1);
    CHECK_EQ_I(P.vsa, 1);
    CHECK_EQ_I(P.ln_code, -1);
    printf("attention: 0x35, 0x36, 0x37 with N(SA) 1: orders %d (0x%02X, 0x%02X), 0x37 refused (violations +%lu); "
           "every LN acknowledged\n", norders, norders > 0 ? orders[0] : 0, norders > 1 ? orders[1] : 0, M.violations - v0);
}

/* the Courier's short frames, as a Courier V.Everything sent them on the
 * bench (2026-12-04, test/fixtures/courier-hst-rev.raw.xz), fed to the
 * endpoint directly (no peer): an LT of one octet `N(S)<<4 | 9, octet`
 * (16.151 s `19 0D`, then `04 01 0D` 107 ms later; `29 7E`, `59 7E`, `89
 * 7E`, each but the last sent again as `04 N(S) 7E`), and an LT with an LA
 * `08 N(S) N(R) N(k) octets` (33.758 s `08 08 17 08 7E`: N(S) 8 again, our
 * LT 0x17 acknowledged). Both taken: the octets in order, the repeat of a
 * one-octet LT dropped as a repeat, the LA's N(R) acknowledging ours; no
 * frame counted unknown or bad */
static uint8_t usr_got[16];
static size_t usr_k;

/* one frame in, and what it delivered read at once (mnp.h) */
static void usr_feed(const uint8_t *f, int n)
{
    mnp_rx_frame(&M, f, n);
    for (;;) {
        const uint8_t *p;
        int a = mnp_rx_avail(&M, &p);
        if (a <= 0) break;
        if ((size_t)a > sizeof usr_got - usr_k) a = (int)(sizeof usr_got - usr_k);
        memcpy(usr_got + usr_k, p, (size_t)a);
        mnp_rx_consume(&M, a);
        usr_k += (size_t)a;
        if (usr_k == sizeof usr_got) break;
    }
}

static void usr_short(void)
{
    static const uint8_t la0[] = { 0x05, 0x00, 0x08 };
    static const uint8_t s1[] = { 0x19, 0x0D }, l1[] = { 0x04, 0x01, 0x0D }, s2[] = { 0x29, 0x7E };
    static const uint8_t l3[] = { 0x04, 0x03, 0x41, 0x42 }, s4[] = { 0x49, 0x7E };
    static const uint8_t lt8[] = { 0x08, 0x05, 0x01, 0x08, 0x43, 0x44 };
    /* the 2- and 3-octet forms as hstcall4-courier-calls-1 had them (`FA 7E 2F`
     * at 41.397 s, `9B 2B 2B 2B` at 96.585 s), at N(S) 6 and 7 (#66) */
    static const uint8_t s6[] = { 0x6A, 0x7E, 0x2F }, s7[] = { 0x7B, 0x2B, 0x2B, 0x2B };
    uint8_t f[MNP_MAX_BODY];
    int n, ok;
    rig(0);
    usr_k = 0;
    mnp_line_restored(&M);
    usr_feed(la0, sizeof la0);
    while (mnp_tx_frame(&M, f) > 0) {}
    CHECK_EQ_I(mnp_send(&M, (const uint8_t *)"x", 1), 0);
    n = mnp_tx_frame(&M, f);
    CHECK(n == 3 && f[0] == 0x04 && f[1] == 0x01);
    usr_feed(s1, sizeof s1);
    usr_feed(l1, sizeof l1);
    usr_feed(s2, sizeof s2);
    usr_feed(l3, sizeof l3);
    usr_feed(s4, sizeof s4);
    usr_feed(lt8, sizeof lt8);
    usr_feed(s6, sizeof s6);
    usr_feed(s7, sizeof s7);
    ok = usr_k == 12 && memcmp(usr_got, "\x0D\x7E" "AB" "\x7E" "CD" "\x7E\x2F" "+++", 12) == 0;
    CHECK(ok);
    CHECK_EQ_I(M.vr, 8);
    CHECK_EQ_I(mnp_unacked(&M), 0);
    CHECK_EQ_I(M.rx_unknown, 0);
    CHECK_EQ_I(M.rx_bad, 0);
    printf("usr_short: 19 0D, 04 01 0D, 29 7E, 04 03 AB, 49 7E, 08 05 01 08 CD, 6A 7E 2F, 7B 2B 2B 2B: %d octets in order %s, V(R) %d; "
           "our LT acknowledged by the 08's N(R): %s; unknown %lu, bad %lu\n", (int)usr_k, ok ? "intact" : "WRONG",
           (int)M.vr, mnp_unacked(&M) == 0 ? "yes" : "no", M.rx_unknown, M.rx_bad);
}

/* our LAs on the back channel, fed frames as hstcall3 (2026-12-09) had
 * them: their N(R)s, in order, written to las; the count */
static int las_out(uint8_t *las, int max)
{
    uint8_t f[MNP_MAX_BODY];
    int n, k = 0;
    while ((n = mnp_tx_frame(&M, f)) > 0)
        if (f[0] == 0x05 && n >= 3 && k < max) las[k++] = f[1];
    return k;
}

/* la_rules (#66): holding the back channel (450 / 9600), the far end's LT
 * 1 before our first frame (calling a Courier, its LT 1 comes before our
 * back channel is up): our first LA the confirming one, N(R) 0, the next
 * acknowledging the LT; its LT 2 then acknowledged at once */
static void la_rules(void)
{
    static const uint8_t l1[] = { 0x04, 0x01, 0x0D }, l2[] = { 0x04, 0x02, 0x7E };
    uint8_t las[16];
    int n0, n1;
    rig(0);
    L.role = HST_ROLE_BACK; L.tx_bps = 450; L.rx_bps = 9600;
    mnp_set_rates(&M, 450, 9600);
    mnp_line_restored(&M);
    usr_k = 0;
    usr_feed(l1, sizeof l1);
    n0 = las_out(las, 16);
    CHECK(n0 == 2 && las[0] == 0x00 && las[1] == 0x01);
    usr_feed(l2, sizeof l2);
    n1 = las_out(las + 2, 14);
    CHECK(n1 == 1 && las[2] == 0x02);
    printf("la_rules: its LT 1 before our first frame: our LAs N(R) %02X, %02X; its LT 2: %d LA %02X\n",
           las[0], n0 > 1 ? las[1] : 0xFF, n1, n1 ? las[2] : 0xFF);
}

static void size(void)
{
    CHECK(sizeof(mnp_t) <= 4096);
    printf("size: mnp_t within 4096\n");
}

/* k on the XID path is the recording's 8 (the caller's LA credit, [REC]),
 * whatever mnp.link.k the host configured (the line A review's Minor 3) */
static void k_pinned(void)
{
    int i;
    rig_k = 4;
    rig(0);
    rig_k = 0;
    mnp_line_restored(&M);
    for (i = 0; i < 100; i++) step(1);
    CHECK_EQ_I(M.k, MNP_XID_K);
    CHECK(first_n == 3 && first[0] == 0x05 && first[1] == 0x00 && first[2] == 0x08);
    printf("k_pinned: mnp.link.k 4 configured: k %d, first frame %02X %02X %02X\n", M.k, first[0], first[1], first[2]);
}

int main(void)
{
    first_frame();
    confirm();
    data();
    attention();
    usr_short();
    la_rules();
    size();
    k_pinned();
    T_REPORT("test_mnp_xid");
}
