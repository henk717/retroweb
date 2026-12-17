/* The endpoint's line paths, bit for bit: what v42ec_tx_bit, v42ec_rx_bit
 * and their octet forms do in every state of a LAPM call, pinned before
 * their fast paths (audit 2, Phase 3: CPU-P4) and kept by them. One line per
 * case, kept in the repository's golden copy of this program's output
 * (tools/golden.sh).
 *
 * Two endpoints back to back, A originating, B answering, 56 line bits a
 * millisecond each way for 2400 ms: the detection phase, XID and SABME,
 * data both ways (the sentence, as much as each takes), the line stopped
 * for 25 ms at 1100 ms (no bits, then 3 ms of ones, as a rate change
 * leaves them: v42ec_line_stopped, v42ec_line_restored), A's release at
 * 2000 ms (DISC, UA), then the idle line. On the noisy line one bit in
 * 4096 is inverted and every 7919th bit starts nine ones (an abort inside
 * a frame, a run of ones between them). With "octets", every other
 * millisecond goes through v42ec_tx_octets and v42ec_rx_octets.
 *
 * B is set up as v90d sets it: MNP on (an LR would start MNP) and linked
 * to the HST pump (hst_link.h) or not. Linked, the pump says NONE (not an
 * HST call) from the start, or after 300 ms of UNDECIDED (T400 held):
 * either way B must be the unlinked endpoint, bit for bit. "mnp off" is
 * B with MNP off. The hashes (FNV-1a, 32 bits) are of the line bits in
 * each direction and of what each end read; each end must read the other's
 * sentence unbroken. */
#include <stdint.h>
#include <string.h>
#include "v42.h"
#include "hst_link.h"
#include "test.h"

static const char sentence[] = "the quick brown fox jumps over the lazy dog. ";
#define SLEN (sizeof sentence - 1)
#define FNV0 2166136261u

enum { L_UNLINKED, L_NONE, L_UNDECIDED, L_MNP_OFF, L_N };
static const char *const link_name[L_N] = { "unlinked", "linked none", "linked undecided", "mnp off" };
static const char *const comp_name[3] = { "none", "v42bis", "v44" };

/* the pump: NONE, or UNDECIDED until `none_at` ms */
typedef struct { int none_at, now; unsigned long calls; } stub_t;
static hst_link_t *stub_get(void *ctx, int *state)
{
    stub_t *s = (stub_t *)ctx;
    s->calls++;
    *state = s->now >= s->none_at ? HST_LINK_NONE : HST_LINK_UNDECIDED;
    return NULL;
}

/* one direction of the line: its noise and its hash */
typedef struct { uint32_t s, h; long n, ones; } line_t;
static int line_bit(line_t *l, int noise, int b)
{
    l->n++;
    if (noise) {
        l->s = l->s * 1103515245u + 12345u;
        if (l->n % 7919 == 0) l->ones = 9;
        if (l->ones > 0) { l->ones--; b = 1; }
        else if (((l->s >> 16) & 4095u) == 0) b ^= 1;
    }
    l->h = (l->h ^ (uint32_t)(b & 1)) * 16777619u;
    return b & 1;
}

/* the user side of one end: writes the sentence, reads the other's */
typedef struct { size_t wpos, rpos; uint32_t h; int broken; } user_t;
static void user_io(v42ec_t *e, user_t *u, int writing)
{
    uint8_t buf[256];
    size_t n, i;
    while (writing) {
        size_t off = u->wpos % SLEN, w = v42ec_write(e, (const uint8_t *)sentence + off, SLEN - off);
        if (w == 0) break;
        u->wpos += w;
    }
    while ((n = v42ec_read(e, buf, sizeof buf)) > 0)
        for (i = 0; i < n; i++, u->rpos++) {
            if (buf[i] != (uint8_t)sentence[u->rpos % SLEN]) u->broken = 1;
            u->h = (u->h ^ buf[i]) * 16777619u;
        }
}

typedef struct { uint32_t ab, ba, ra, rb; } run_t;

static v42ec_t A, B;

static run_t run(int comp, int link, int noise, int octets)
{
    v42ec_cfg_t ca, cb;
    stub_t st;
    line_t ab, ba;
    user_t ua, ub;
    run_t r;
    int t, i, k;

    v42ec_cfg_default(&ca, 1); v42ec_cfg_default(&cb, 0);
    if (comp == 0) ca.lapm.comp_tx = ca.lapm.comp_rx = ca.lapm.v44_tx = ca.lapm.v44_rx = 0;
    if (comp == 1) ca.lapm.v44_tx = ca.lapm.v44_rx = 0;
    cb.mnp.enable = link != L_MNP_OFF;
    v42ec_init(&A, &ca); v42ec_init(&B, &cb);
    st.none_at = link == L_UNDECIDED ? 300 : 0;
    st.now = 0; st.calls = 0;
    if (link == L_NONE || link == L_UNDECIDED) v42ec_set_link(&B, stub_get, &st);
    memset(&ab, 0, sizeof ab); memset(&ba, 0, sizeof ba);
    ab.s = 1; ba.s = 2; ab.h = ba.h = FNV0;
    memset(&ua, 0, sizeof ua); memset(&ub, 0, sizeof ub);
    ua.h = ub.h = FNV0;

    for (t = 0; t < 2400; t++) {
        st.now = t;
        if (t == 1100) { v42ec_line_stopped(&A); v42ec_line_stopped(&B); }
        if (t >= 1100 && t < 1128) {
            /* the line stopped: no bits, then the far modems' fill ones */
            if (t >= 1125)
                for (i = 0; i < 56; i++) { v42ec_rx_bit(&B, line_bit(&ab, 0, 1)); v42ec_rx_bit(&A, line_bit(&ba, 0, 1)); }
        } else if (octets && (t & 1)) {
            uint8_t oa[7], ob[7];
            v42ec_tx_octets(&A, oa, sizeof oa);
            v42ec_tx_octets(&B, ob, sizeof ob);
            for (i = 0; i < 7; i++) {
                unsigned xa = 0, xb = 0;
                for (k = 0; k < 8; k++) {
                    xa |= (unsigned)line_bit(&ab, noise, (oa[i] >> k) & 1) << k;
                    xb |= (unsigned)line_bit(&ba, noise, (ob[i] >> k) & 1) << k;
                }
                oa[i] = (uint8_t)xa; ob[i] = (uint8_t)xb;
            }
            v42ec_rx_octets(&B, oa, sizeof oa);
            v42ec_rx_octets(&A, ob, sizeof ob);
        } else {
            for (i = 0; i < 56; i++) {
                int a = line_bit(&ab, noise, v42ec_tx_bit(&A)), b = line_bit(&ba, noise, v42ec_tx_bit(&B));
                v42ec_rx_bit(&B, a);
                v42ec_rx_bit(&A, b);
            }
        }
        if (t == 1127) { v42ec_line_restored(&A); v42ec_line_restored(&B); }
        v42ec_tick(&A, 1); v42ec_tick(&B, 1);
        user_io(&A, &ua, t < 2000);
        user_io(&B, &ub, t < 2000);
        if (t == 1999) v42ec_release(&A);
    }
    CHECK(!ua.broken && !ub.broken);
    CHECK(ua.rpos > 2000 && ub.rpos > 2000);
    CHECK_EQ_I(v42ec_state(&A), V42EC_DISCONNECTED);
    CHECK_EQ_I(v42ec_state(&B), V42EC_DISCONNECTED);
    if (link == L_NONE || link == L_UNDECIDED) CHECK(st.calls > 0);
    printf("%-6s %-16s %-5s %-6s: A to B %08lx, B to A %08lx; A read %lu %08lx, B read %lu %08lx; "
           "B frames %lu good, %lu bad FCS, %lu aborts; A %lu good, %lu bad FCS, %lu aborts\n",
           comp_name[comp], link_name[link], noise ? "noisy" : "clean", octets ? "octets" : "bits",
           (unsigned long)ab.h, (unsigned long)ba.h,
           (unsigned long)ua.rpos, (unsigned long)ua.h, (unsigned long)ub.rpos, (unsigned long)ub.h,
           B.hrx.good, B.hrx.bad_fcs, B.hrx.aborts, A.hrx.good, A.hrx.bad_fcs, A.hrx.aborts);
    r.ab = ab.h; r.ba = ba.h; r.ra = ua.h; r.rb = ub.h;
    return r;
}

static int same(run_t x, run_t y) { return x.ab == y.ab && x.ba == y.ba && x.ra == y.ra && x.rb == y.rb; }

int main(void)
{
    int comp, link, noise, octets;
    for (comp = 0; comp < 3; comp++)
        for (noise = 0; noise < 2; noise++)
            for (octets = 0; octets < 2; octets++) {
                run_t r0 = run(comp, L_UNLINKED, noise, octets);
                for (link = L_NONE; link < L_N; link++) {
                    run_t r = run(comp, link, noise, octets);
                    /* linked, NONE from the start or after UNDECIDED: the unlinked endpoint */
                    if (link != L_MNP_OFF) CHECK(same(r, r0));
                }
            }
    T_REPORT("test_ec_paths");
}
