/* LAPM, answerer: the USR "HST" set in the XID's user data subfield
 * (the HST-XID spec, decisions 1 to 4; V.42 12.2.1.3 and Table 11c: a
 * manufacturer-ID set). The caller's command is the recorded one (the
 * report's "The two XID frames"), copied here; our response is taken
 * from v42lapm_tx_frame and compared octet for octet.
 *
 *   recorded_xid    allowed with 0x7C: our set FF FF 03 HST C0 02 07 7C F1 01
 *                   06, no compression set; what was read and offered
 *   not_allowed     the 43-octet response of 0.7 (V.42 bis), no set
 *   no_common_rate  theirs 0x0C with 0x7C, theirs 0xFC with 0x0C: 0.7's
 *   flags_no_hst    their flags without bit 0: 0.7's
 *   flags, rates    0x09 -> 0x09, 0x1F -> 0x0F; offer 0x3C -> 0x3C
 *   no_f1           their set without 0xF1: ours without it, 35 octets
 *   other_sets      "HSX", 0xC0 inside the V.44 set, 0xC0 of PL 1: no set;
 *                   the HST set and a V.44 one: ours, no V.44
 *   dm_after        DM (01 0F or 01 1F) after our set: hst_dm, still IDLE;
 *                   one before the response went: nothing
 *   sabme_after     SABME after our set: hst_sabme, UA, CONNECTED, no
 *                   compression
 *   renegotiation   an XID command once CONNECTED: no set
 * One line per case. */
#include <string.h>
#include "test.h"
#include "v42_lapm.h"

static const uint8_t rec[] = {
    0x03, 0xAF, 0x82,
    0x80, 0x00, 0x13, 0x03, 0x03, 0x8E, 0x89, 0x00, 0x05, 0x02, 0x07, 0xA0, 0x06, 0x02, 0x07, 0xA0,
    0x07, 0x01, 0x0F, 0x08, 0x01, 0x0F,
    0xF0, 0x00, 0x0F, 0x00, 0x03, 0x56, 0x34, 0x32, 0x01, 0x01, 0x03, 0x02, 0x02, 0x08, 0x00, 0x03, 0x01, 0x20,
    0xFF, 0xFF, 0x03, 0x48, 0x53, 0x54, 0xC0, 0x02, 0x07, 0xFC, 0xF1, 0x01, 0x06 };
#define REC_USER 43            /* the user data subfield's GI: the set follows */

static const uint8_t resp_hst[] = {
    0x03, 0xAF, 0x82, 0x80, 0x00, 0x13, 0x03, 0x03, 0x8A, 0x89, 0x00, 0x05, 0x02, 0x04, 0x00,
    0x06, 0x02, 0x04, 0x00, 0x07, 0x01, 0x0F, 0x08, 0x01, 0x0F,
    0xFF, 0xFF, 0x03, 0x48, 0x53, 0x54, 0xC0, 0x02, 0x07, 0x7C, 0xF1, 0x01, 0x06 };
static const uint8_t resp_07[] = {
    0x03, 0xAF, 0x82, 0x80, 0x00, 0x13, 0x03, 0x03, 0x8A, 0x89, 0x00, 0x05, 0x02, 0x04, 0x00,
    0x06, 0x02, 0x04, 0x00, 0x07, 0x01, 0x0F, 0x08, 0x01, 0x0F,
    0xF0, 0x00, 0x0F, 0x00, 0x03, 0x56, 0x34, 0x32, 0x01, 0x01, 0x03, 0x02, 0x02, 0x08, 0x00, 0x03, 0x01, 0x20 };

static v42lapm_t L;
static v42lapm_cfg_t C;
static uint8_t out[300];

static void ep(int allow)
{
    v42lapm_cfg_default(&C);
    C.comp_tx = C.comp_rx = 1;
    C.comp_p1 = 2048; C.comp_p2 = 32;
    v42lapm_init(&L, 0, &C);
    if (allow >= 0) v42lapm_hst_allow(&L, (uint8_t)allow);
}

/* the command with the user data subfield replaced by user[0..un) (un < 0:
 * as recorded); our response's length into out */
static int xid(const uint8_t *user, int un)
{
    uint8_t f[200];
    int n = (int)sizeof rec, fcs32 = 0;
    memcpy(f, rec, sizeof rec);
    if (un >= 0) { memcpy(f + REC_USER, user, (size_t)un); n = REC_USER + un; }
    v42lapm_rx_frame(&L, f, n, 0);
    return v42lapm_tx_frame(&L, out, &fcs32);
}

static int same(int n, const uint8_t *w, int wn) { return n == wn && memcmp(out, w, (size_t)wn) == 0; }

static void recorded_xid(void)
{
    int n, fcs32 = 1;
    uint8_t f[200];
    ep(0x7C);
    memcpy(f, rec, sizeof rec);
    v42lapm_rx_frame(&L, f, (int)sizeof rec, 0);
    n = v42lapm_tx_frame(&L, out, &fcs32);
    CHECK(same(n, resp_hst, (int)sizeof resp_hst));
    CHECK_EQ_I(n, 38);
    CHECK_EQ_I(fcs32, 0);
    CHECK_EQ_I(L.hst_theirs.have, 1); CHECK_EQ_I(L.hst_theirs.c0, 1);
    CHECK_EQ_I(L.hst_theirs.flags, 0x07); CHECK_EQ_I(L.hst_theirs.rates, 0xFC); CHECK_EQ_I(L.hst_theirs.f1, 0x06);
    CHECK_EQ_I(L.hst_ours.have, 1); CHECK_EQ_I(L.hst_ours.c0, 1);
    CHECK_EQ_I(L.hst_ours.flags, 0x07); CHECK_EQ_I(L.hst_ours.rates, 0x7C); CHECK_EQ_I(L.hst_ours.f1, 0x06);
    CHECK_EQ_I(L.hst_sent, 1);
    CHECK_EQ_I(L.comp_tx, 0); CHECK_EQ_I(L.comp_rx, 0);
    printf("recorded_xid: our response %d octets with FF FF 03 HST C0 02 07 7C F1 01 06, no V.42 bis; sent %d\n",
           n, L.hst_sent);
}

static void not_allowed(void)
{
    int n;
    ep(-1);
    n = xid(NULL, -1);
    CHECK(same(n, resp_07, (int)sizeof resp_07));
    CHECK_EQ_I(L.comp_tx, 1); CHECK_EQ_I(L.comp_rx, 1);
    CHECK_EQ_I(L.hst_ours.have, 0);
    CHECK_EQ_I(L.hst_sent, 0);
    ep(0);
    n = xid(NULL, -1);
    CHECK(same(n, resp_07, (int)sizeof resp_07));
    printf("not_allowed: the 0.7 response, %d octets with V.42 bis; no set (allow 0 likewise)\n", n);
}

static void no_common_rate(void)
{
    static const uint8_t u0c[] = { 0xFF, 0xFF, 0x03, 'H', 'S', 'T', 0xC0, 0x02, 0x07, 0x0C, 0xF1, 0x01, 0x06 };
    int n1, n2;
    ep(0x7C); n1 = xid(u0c, (int)sizeof u0c);
    CHECK(same(n1, resp_07, (int)sizeof resp_07));
    ep(0x0C); n2 = xid(NULL, -1);
    CHECK(same(n2, resp_07, (int)sizeof resp_07));
    CHECK_EQ_I(L.hst_ours.have, 0);
    printf("no_common_rate: theirs 0x0C / ours 0x7C, theirs 0xFC / ours 0x0C: the 0.7 response (%d, %d)\n", n1, n2);
}

static void flags_no_hst(void)
{
    static const uint8_t u[] = { 0xFF, 0xFF, 0x03, 'H', 'S', 'T', 0xC0, 0x02, 0x06, 0xFC, 0xF1, 0x01, 0x06 };
    int n;
    ep(0x7C); n = xid(u, (int)sizeof u);
    CHECK(same(n, resp_07, (int)sizeof resp_07));
    printf("flags_no_hst: their flags 0x06: the 0.7 response\n");
}

static void flags_rates(void)
{
    uint8_t u[] = { 0xFF, 0xFF, 0x03, 'H', 'S', 'T', 0xC0, 0x02, 0x09, 0xFC, 0xF1, 0x01, 0x06 };
    int f9, f1f, r3c;
    ep(0x7C); (void)xid(u, (int)sizeof u); f9 = L.hst_ours.flags;
    u[8] = 0x1F; ep(0x7C); (void)xid(u, (int)sizeof u); f1f = L.hst_ours.flags;
    ep(0x3C); (void)xid(NULL, -1); r3c = L.hst_ours.rates;
    CHECK_EQ_I(f9, 0x09); CHECK_EQ_I(f1f, 0x0F); CHECK_EQ_I(r3c, 0x3C);
    printf("flags, rates: 0x09 -> 0x%02X, 0x1F -> 0x%02X; offer 0x3C -> 0x%02X\n", f9, f1f, r3c);
}

static void no_f1(void)
{
    static const uint8_t u[] = { 0xFF, 0xFF, 0x03, 'H', 'S', 'T', 0xC0, 0x02, 0x07, 0xFC };
    static const uint8_t tail[] = { 0xFF, 0xFF, 0x03, 0x48, 0x53, 0x54, 0xC0, 0x02, 0x07, 0x7C };
    int n;
    ep(0x7C); n = xid(u, (int)sizeof u);
    CHECK_EQ_I(n, 35);
    CHECK(n == 35 && memcmp(out + 25, tail, sizeof tail) == 0);
    CHECK_EQ_I(L.hst_theirs.f1, -1); CHECK_EQ_I(L.hst_ours.f1, -1);
    printf("no_f1: ours without 0xF1, %d octets\n", n);
}

static void other_sets(void)
{
    static const uint8_t hsx[] = { 0xFF, 0xFF, 0x03, 'H', 'S', 'X', 0xC0, 0x02, 0x07, 0xFC };
    static const uint8_t in44[] = { 0xFF, 0x40, 0x03, 'V', '4', '4', 0xC0, 0x02, 0x07, 0xFC };
    static const uint8_t pl1[] = { 0xFF, 0xFF, 0x03, 'H', 'S', 'T', 0xC0, 0x01, 0x07 };
    static const uint8_t both[] = { 0xFF, 0xFF, 0x03, 'H', 'S', 'T', 0xC0, 0x02, 0x07, 0xFC, 0xF1, 0x01, 0x06,
                                    0x40, 0x03, 'V', '4', '4', 0x41, 0x01, 0x00, 0x42, 0x01, 0x03 };
    int n1, n2, n3, n4, c0;
    ep(0x7C); n1 = xid(hsx, (int)sizeof hsx);
    CHECK_EQ_I(L.hst_theirs.have, 0); CHECK(same(n1, resp_07, (int)sizeof resp_07));
    ep(0x7C); n2 = xid(in44, (int)sizeof in44);
    CHECK_EQ_I(L.hst_theirs.have, 0); CHECK_EQ_I(L.hst_ours.have, 0);
    ep(0x7C); n3 = xid(pl1, (int)sizeof pl1); c0 = L.hst_theirs.c0;
    CHECK_EQ_I(L.hst_theirs.have, 1); CHECK_EQ_I(c0, 0); CHECK(same(n3, resp_07, (int)sizeof resp_07));
    ep(0x7C);
    C.v44_tx = C.v44_rx = 1; v42lapm_init(&L, 0, &C); v42lapm_hst_allow(&L, 0x7C);
    n4 = xid(both, (int)sizeof both);
    CHECK(same(n4, resp_hst, (int)sizeof resp_hst));
    CHECK_EQ_I(L.v44_tx, 0); CHECK_EQ_I(L.v44_rx, 0);
    printf("other_sets: HSX no set; 0xC0 in the V.44 set no set (%d); 0xC0 PL 1: c0 %d, no set; "
           "the HST and V.44 sets (v44_too): ours, no V.44\n", n2, c0);
}

static void dm_after(void)
{
    static const uint8_t dm[] = { 0x01, 0x0F }, dmf[] = { 0x01, 0x1F };
    uint8_t f[200];
    ep(0x7C); (void)xid(NULL, -1);
    v42lapm_rx_frame(&L, dm, 2, 0);
    CHECK_EQ_I(L.hst_dm, 1); CHECK_EQ_I(L.state, V42LAPM_IDLE); CHECK_EQ_I(L.reason, V42LAPM_R_NONE);
    ep(0x7C); (void)xid(NULL, -1);
    v42lapm_rx_frame(&L, dmf, 2, 0);
    CHECK_EQ_I(L.hst_dm, 1); CHECK_EQ_I(L.state, V42LAPM_IDLE);
    ep(0x7C);
    memcpy(f, rec, sizeof rec);
    v42lapm_rx_frame(&L, f, (int)sizeof rec, 0);
    v42lapm_rx_frame(&L, dm, 2, 0);                  /* before our response is taken */
    CHECK_EQ_I(L.hst_dm, 0);
    printf("dm_after: DM (F 0 and F 1) after our set: hst_dm, still IDLE; before the response went: none\n");
}

static void sabme_after(void)
{
    static const uint8_t sabme[] = { 0x03, 0x7F };
    int n, fcs32 = 0;
    ep(0x7C); (void)xid(NULL, -1);
    v42lapm_rx_frame(&L, sabme, 2, 0);
    n = v42lapm_tx_frame(&L, out, &fcs32);
    CHECK_EQ_I(L.hst_sabme, 1);
    CHECK(n == 2 && out[0] == 0x03 && out[1] == 0x73);
    CHECK_EQ_I(L.state, V42LAPM_CONNECTED);
    CHECK_EQ_I(L.comp_tx, 0); CHECK_EQ_I(L.comp_rx, 0); CHECK_EQ_I(L.v44_tx, 0); CHECK_EQ_I(L.v44_rx, 0);
    printf("sabme_after: hst_sabme, UA, CONNECTED with no compression\n");
}

static void renegotiation(void)
{
    static const uint8_t sabme[] = { 0x03, 0x7F };
    int n, fcs32 = 0, i;
    ep(0x7C);
    v42lapm_rx_frame(&L, sabme, 2, 0);
    (void)v42lapm_tx_frame(&L, out, &fcs32);
    CHECK_EQ_I(L.state, V42LAPM_CONNECTED);
    n = xid(NULL, -1);
    for (i = 0; i + 5 < n; i++) if (out[i] == 0xFF && out[i + 1] == 0xFF) break;
    CHECK(n > 0 && i + 5 >= n);
    CHECK_EQ_I(L.hst_sent, 0);
    printf("renegotiation: an XID command once CONNECTED: %d octets, no set\n", n);
}

int main(void)
{
    recorded_xid();
    not_allowed();
    no_common_rate();
    flags_no_hst();
    flags_rates();
    no_f1();
    other_sets();
    dm_after();
    sabme_after();
    renegotiation();
    T_REPORT("test_lapm_hst");
}
