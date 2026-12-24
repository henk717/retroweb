/* What the far end was told had arrived is the user's, also once the link
 * has ended (v42ec_read after V42EC_DISCONNECTED). With a reader that lags,
 * the endpoint holds more than its receive ring: the information field the
 * link has acknowledged and not yet handed on, and what the decoder has
 * still to give of it. Checked:
 *   - LAPM, either role receiving, no compression, V.42 bis and V.44: the
 *     far end writes until just short of being held off, has everything
 *     acknowledged, and releases; the reader then takes it 100 at a time,
 *     and v42ec_read_avail is above 0 as long as something is left;
 *   - the same when the line goes and the host aborts;
 *   - MNP, plain and with MNP5: an LD behind a full ring;
 *   - an in-sequence break behind such data comes after it;
 *   - what follows a decompression error is dropped, the error met before
 *     the end or only after it (the reason then says so);
 *   - a release of our own hands up nothing more than the ring had;
 *   - reset, init and a new link leave nothing of the old call. */
#include <stdint.h>
#include "v42.h"
#include "hst_link.h"
#include "../../sim/mnppeer.h"
#include "test.h"

static v42ec_t E[2];            /* 0 answering, 1 calling */
static int mnp_on;              /* the answerer takes MNP too */
static mnppeer_t P;

static uint8_t pat(size_t i) { return (uint8_t)("the quick brown fox, jumps over "[(i + i / 37) & 31] ^ (i % 101 == 0)); }

static void live(int n)
{
    while (n-- > 0) {
        int i;
        for (i = 0; i < 33; i++) {
            int a = v42ec_tx_bit(&E[1]), b = v42ec_tx_bit(&E[0]);
            v42ec_rx_bit(&E[0], a); v42ec_rx_bit(&E[1], b);
        }
        v42ec_tick(&E[0], 1); v42ec_tick(&E[1], 1);
    }
}
/* comp: V42EC_COMP_* */
static void lapm_up(int comp)
{
    int r;
    for (r = 0; r < 2; r++) {
        v42ec_cfg_t c;
        v42ec_cfg_default(&c, r);
        c.mnp.enable = mnp_on && !r;
        if (comp != V42EC_COMP_V44) c.lapm.v44_tx = c.lapm.v44_rx = 0;
        if (comp == V42EC_COMP_NONE) c.lapm.comp_tx = c.lapm.comp_rx = 0;
        v42ec_init(&E[r], &c);
    }
    live(1000);
    CHECK_EQ_I(E[0].state, V42EC_CONNECTED); CHECK_EQ_I(E[0].comp_alg, comp);
}
/* total octets to end rx, unread: 1 when all were acknowledged */
static int fill(int rx, size_t total)
{
    size_t done = 0;
    int t;
    for (t = 0; t < 4000 && !(done == total && v42ec_tx_idle(&E[!rx])); t++) {
        uint8_t b[256];
        size_t i, n = total - done < sizeof b ? total - done : sizeof b;
        for (i = 0; i < n; i++) b[i] = pat(done + i);
        done += v42ec_write(&E[!rx], b, n);
        live(1);
    }
    return done == total && v42ec_tx_idle(&E[!rx]);
}
/* read it all, 100 at a time: the octets, -1 one wrong, -2 read_avail 0 with more to come */
static long read_all(v42ec_t *e)
{
    uint8_t b[100];
    size_t got = 0, n, i;
    while (v42ec_read_avail(e) > 0) {
        n = v42ec_read(e, b, sizeof b);
        for (i = 0; i < n; i++) if (b[i] != pat(got + i)) return -1;
        got += n;
    }
    return v42ec_read(e, b, sizeof b) ? -2 : (long)got;
}

enum { FAR_RELEASE, LINE_GONE, OWN_RELEASE, RESET, INIT };
static const char *const en[] = { "far release", "abort", "own release", "reset", "init" };

/* the largest total that is acknowledged unread, and its end */
static void lapm(int comp, int rx, int how)
{
    static size_t most[4];      /* per comp, found once */
    size_t t, ring;
    long got;
    if (!most[comp])
        for (t = 4000; t < 7000; t += 100) {
            lapm_up(comp);
            if (fill(0, t)) most[comp] = t;
        }
    t = most[comp];
    lapm_up(comp);
    CHECK(fill(rx, t));
    ring = v42ec_read_avail(&E[rx]);
    CHECK(ring > 0 && ring < t);                        /* some of it is behind the ring */
    if (how == FAR_RELEASE) { v42ec_release(&E[!rx]); live(1000); }
    if (how == LINE_GONE) v42ec_abort(&E[rx]);
    if (how == OWN_RELEASE) { v42ec_release(&E[rx]); live(1000); }
    if (how == RESET) { v42ec_cfg_t c = E[rx].cfg; v42ec_reset(&E[rx], &c); }
    if (how == INIT) { v42ec_cfg_t c = E[rx].cfg; v42ec_init(&E[rx], &c); }
    CHECK_EQ_I(E[rx].state, how >= RESET ? V42EC_DETECT : V42EC_DISCONNECTED);
    got = read_all(&E[rx]);
    printf("  LAPM comp %d, %s receiving, %s: %lu acknowledged, %lu in the ring, %ld read\n", comp,
           rx ? "calling" : "answering", en[how], (unsigned long)t, (unsigned long)ring, got);
    CHECK_EQ_I(got, how <= LINE_GONE ? (long)t : how == OWN_RELEASE ? (long)ring : 0);
    if (how < RESET) CHECK_EQ_I(E[rx].reason, how == FAR_RELEASE ? V42LAPM_R_PEER_DISC : V42LAPM_R_LOCAL);
    /* the endpoint again, for a new call: only its data */
    lapm_up(comp);
    CHECK(fill(rx, 50));
    CHECK_EQ_I(read_all(&E[rx]), 50);
}

/* ---- MNP5: one LT holds far more characters than the ring */
static const uint8_t bad_mnp5[] = { 0, 0x0f, 0xec };    /* test_mnp5.c: refused at its last octet, 3 characters in */
static void mnp_ms(int n)
{
    while (n-- > 0) {
        int i;
        for (i = 0; i < 14; i++) {
            int x = mnppeer_tx_bit(&P), y = v42ec_tx_bit(&E[0]);
            v42ec_rx_bit(&E[0], x); mnppeer_rx_bit(&P, y);
        }
        mnppeer_tick(&P, 1); v42ec_tick(&E[0], 1);
    }
}
static void mnp_up(int m5)
{
    v42ec_cfg_t c;
    mnp_peer_cfg pc;
    v42ec_cfg_default(&c, 0);
    c.mnp.enable = 1;
    v42ec_init(&E[0], &c);
    E[0].mnp5_enabled = (uint8_t)m5;
    (void)v42ec_set_rates(&E[0], 14400, 14400);
    memset(&pc, 0, sizeof pc);
    pc.originator = 1; pc.framing = 3; pc.k = 8; pc.n401 = 64; pc.send_opt = 1; pc.opt = 2; pc.seed = 5u;
    pc.param9 = m5; pc.tx_bps = pc.rx_bps = 14400;
    mnppeer_init(&P, &pc);
    mnp_ms(2000);
    CHECK_EQ_I(E[0].state, V42EC_CONNECTED); CHECK_EQ_I(E[0].protocol, V42EC_PROTO_MNP);
    CHECK_EQ_I(E[0].comp_alg, m5 ? V42EC_COMP_MNP5 : V42EC_COMP_NONE);
}
static long count_x(size_t chunk)
{
    uint8_t b[512];
    size_t got = 0, n, i;
    while (v42ec_read_avail(&E[0]) > 0) {
        n = v42ec_read(&E[0], b, chunk);
        for (i = 0; i < n; i++) if (b[i] != 'x') return -1;
        got += n;
    }
    return v42ec_read(&E[0], b, sizeof b) ? -2 : (long)got;
}
/* 5060 'x' in one LT, then (bad) an octet string no encoder sends and more
 * 'x' after it, then the end; before: bad is read into before the end */
static void mnp5(int how, int bad, int before, int brk)
{
    static uint8_t x[5060];
    uint8_t w[64];
    uint8_t r[2000];
    size_t used, wl = 0, ring, first = 0;
    int opt = -1, len = -1;
    long got;
    mnp5_t enc;
    memset(x, 'x', sizeof x);
    mnp5_init(&enc);
    used = mnp5_encode(&enc, x, sizeof x, w, 56, &wl);
    while (!mnp5_flush(&enc, w, 60, &wl)) { }
    CHECK_EQ_I(used, sizeof x);
    if (bad) { memcpy(w + wl, bad_mnp5, sizeof bad_mnp5); wl += sizeof bad_mnp5; memcpy(w + wl, w, 4); wl += 4; }
    CHECK(wl <= 64);
    mnp_up(1);
    CHECK_EQ_I(mnppeer_write(&P, w, wl), wl);
    mnp_ms(1000);
    if (brk) { CHECK(mnppeer_send_ln(&P, MNP_LN_INSEQ)); mnp_ms(1000); }
    ring = v42ec_read_avail(&E[0]);
    CHECK_EQ_I(ring, V42EC_RXBUF);
    if (before) {
        first = v42ec_read(&E[0], r, sizeof r);
        if (how != LINE_GONE) {                         /* else the abort comes right behind the error */
            mnp_ms(1000);
            CHECK_EQ_I(E[0].state, V42EC_DISCONNECTED);
            CHECK_EQ_I(E[0].reason, V42EC_R_COMPRESSION);
        }
    }
    if (how == FAR_RELEASE) { mnppeer_release(&P); mnp_ms(1000); }
    if (how == LINE_GONE) v42ec_abort(&E[0]);
    if (how == OWN_RELEASE) v42ec_release(&E[0]);
    CHECK_EQ_I(E[0].state, V42EC_DISCONNECTED);
    if (brk) CHECK_EQ_I(v42ec_get_break(&E[0], &opt, &len), 0);
    got = count_x(100) + (long)first;
    printf("  MNP5, %s%s%s: 5060 acknowledged, %lu in the ring, %ld read, reason %d\n", en[how],
           bad ? before ? ", an error in it met before the end" : ", an error behind it" : "",
           brk ? ", a break behind it" : "", (unsigned long)ring, got, E[0].reason);
    CHECK_EQ_I(got, how == OWN_RELEASE ? (long)ring : bad ? 5063 : 5060);
    if (bad && how != LINE_GONE) CHECK_EQ_I(E[0].reason, V42EC_R_COMPRESSION);
    if (brk) {
        CHECK_EQ_I(v42ec_get_break(&E[0], &opt, &len), 1);
        CHECK_EQ_I(opt, V42_BRK_NONDESTRUCTIVE_INSEQ);
        CHECK_EQ_I(v42ec_get_break(&E[0], &opt, &len), 0);
    }
    CHECK_EQ_I(count_x(100), 0);
    /* the same memory for a new call */
    mnp_up(0);
    CHECK_EQ_I(v42ec_read_avail(&E[0]), 0);
}
/* no compression: the credit keeps the ring ahead of what comes */
static void mnp_plain(void)
{
    static uint8_t b[6000];
    size_t i, done = 0;
    int t;
    mnp_up(0);
    for (i = 0; i < sizeof b; i++) b[i] = pat(i);
    for (t = 0; t < 10000; t++) { done += mnppeer_write(&P, b + done, sizeof b - done); mnp_ms(1); }
    i = v42ec_read_avail(&E[0]) + (size_t)mnp_rx_avail(&E[0].l.mnp, NULL);      /* what was taken */
    mnppeer_release(&P); mnp_ms(1000);
    CHECK_EQ_I(E[0].state, V42EC_DISCONNECTED);
    CHECK(i > 3000);
    CHECK_EQ_I(read_all(&E[0]), i);
}
/* a link to a modem starts the endpoint afresh */
static hst_link_t *get_none(void *ctx, int *state) { (void)ctx; *state = HST_LINK_NONE; return NULL; }
static void relink(void)
{
    mnp_on = 1;
    lapm_up(V42EC_COMP_NONE);
    CHECK(fill(0, 4200));
    v42ec_release(&E[1]); live(1000);
    v42ec_set_link(&E[0], get_none, NULL);
    CHECK_EQ_I(v42ec_read_avail(&E[0]), 0);
    CHECK_EQ_I(read_all(&E[0]), 0);
}

int main(void)
{
    static const int comp[] = { V42EC_COMP_NONE, V42EC_COMP_V42BIS, V42EC_COMP_V44 };
    int c, how;
    for (c = 0; c < 3; c++)
        for (how = FAR_RELEASE; how <= INIT; how++) {
            lapm(comp[c], 0, how);
            lapm(comp[c], 1, how);
        }
    mnp5(FAR_RELEASE, 0, 0, 0);
    mnp5(LINE_GONE, 0, 0, 0);
    mnp5(OWN_RELEASE, 0, 0, 0);
    mnp5(FAR_RELEASE, 0, 0, 1);
    mnp5(FAR_RELEASE, 1, 0, 0);
    mnp5(FAR_RELEASE, 1, 1, 0);
    mnp5(LINE_GONE, 1, 1, 0);
    mnp_plain();
    relink();
    T_REPORT("test_ec_end");
}
