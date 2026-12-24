/* v90d/vfc: the 3429-baud start-up's symbols (spec 5.2, 6.2, 6.3) against
 * the vectors' part C, both roles: training 1 through the ones -> zeros
 * switch, sequence 2 with the message, R and E; the receiver's side (the
 * differential decoder) on the same symbols; and training 1's waveform
 * against the reference (vfc_ref_ans1.s16). */
#include "test.h"
#include "tv.h"
#include "vfc_priv.h"

#define T1_LEN 8728     /* part C1, C3: through the switch and 100 zero symbols */

static uint8_t want[10000], got[13000];

/* training 1: ones in the differential segment up to the switch, then zeros */
static int train1(int poly, uint8_t *q, int n)
{
    vfc_trn_t t;
    int k, pre = (int)vfc_trn_pre(VFC_S1_LEN), sw = pre + VFC_T1_ONES / 2;
    vfc_trn_init(&t, poly, VFC_S1_LEN);
    for (k = 0; k < n; k++) q[k] = (uint8_t)vfc_trn_next(&t, k < sw ? 3u : 0u);
    return sw;
}

/* sequence 2: S 256 and its segments, then c's bits two a symbol */
static int seq2(int poly, const vfc_seq2_t *c, uint8_t *q, int n)
{
    vfc_trn_t t;
    int k, pre = (int)vfc_trn_pre(VFC_S2_LEN);
    vfc_trn_init(&t, poly, VFC_S2_LEN);
    for (k = 0; k < n; k++) {
        unsigned d = 3;
        if (k >= pre) {
            int b1 = vfc_seq2_bit(c, (uint32_t)(2 * (k - pre))), b2 = vfc_seq2_bit(c, (uint32_t)(2 * (k - pre) + 1));
            if (b1 < 0 || b2 < 0) break;
            d = (unsigned)b1 | (unsigned)b2 << 1;
        }
        q[k] = (uint8_t)vfc_trn_next(&t, d);
    }
    return k;
}

static int differ(const uint8_t *a, const uint8_t *b, int n, int *first)
{
    int i, d = 0;
    *first = -1;
    for (i = 0; i < n; i++)
        if (a[i] != b[i]) { if (*first < 0) *first = i; d++; }
    return d;
}

static void test_train1(void)
{
    int n, d, first, sw;
    printf("training 1: answerer (GPA) against C1, caller (GPC) against C3\n");
    n = tv_quads("C1", want, 10000);
    CHECK_EQ_I(n, T1_LEN);
    sw = train1(V34_GPA, got, T1_LEN);
    CHECK_EQ_I(sw, 8628);                       /* spec 5.2: the switch at symbol 8628 */
    d = differ(got, want, n, &first);
    if (d) printf("  answerer: %d differ, the first at %d\n", d, first);
    CHECK_EQ_I(d, 0);
    n = tv_quads("C3", want, 10000);
    CHECK_EQ_I(n, T1_LEN);
    train1(V34_GPC, got, T1_LEN);
    d = differ(got, want, n, &first);
    if (d) printf("  caller: %d differ, the first at %d\n", d, first);
    CHECK_EQ_I(d, 0);
}

/* the answerer's sequence 2 (spec 6.2): 506 ones, the message, 36 ones,
 * 01010101, RATE_14400 x 36, E_14400 x 4 */
static const vfc_seq2_t ans2 = { 506, 36, VFC_RATE_14400, VFC_E_14400, 36, 4 };

static void test_seq2(void)
{
    vfc_seq2_t call2;
    vfc_tdem_t dm;
    int n, d, first, k, pre = (int)vfc_trn_pre(VFC_S2_LEN), bad;
    uint16_t r = 0, e = 0;
    printf("sequence 2: answerer against C2\n");
    CHECK_EQ_I(pre, 1552);
    CHECK_EQ_I((int)vfc_seq2_len(&ans2), 2 * (2267 - 1552));
    n = tv_quads("C2", want, 10000);
    CHECK_EQ_I(n, 2267);
    k = seq2(V34_GPA, &ans2, got, 10000);
    CHECK_EQ_I(k, 2267);
    d = differ(got, want, n, &first);
    if (d) printf("  %d differ, the first at %d\n", d, first);
    CHECK_EQ_I(d, 0);
    /* R from symbol 1947, E from 2235 (spec 6.2) */
    CHECK_EQ_I(pre + (506 + VFC_MSG_BITS + 36 + 8) / 2, 1947);
    CHECK_EQ_I(pre + (506 + VFC_MSG_BITS + 36 + 8 + 16 * 36) / 2, 2235);

    /* the differential decoder on C2: every bit from the 24th of the
     * segment (the descrambler's register from the line's own bits) */
    printf("sequence 2: the differential decoder on C2\n");
    vfc_tdem_init(&dm, V34_GPA, want[pre - 1]);
    bad = 0;
    for (k = pre; k < n; k++) {
        unsigned b = vfc_tdem_put(&dm, want[k]), i = 2u * (unsigned)(k - pre);
        if (i >= 24 && ((b & 1u) != (unsigned)vfc_seq2_bit(&ans2, i) || (b >> 1) != (unsigned)vfc_seq2_bit(&ans2, i + 1))) bad++;
    }
    CHECK_EQ_I(bad, 0);

    /* the caller's (C4, as in vfc-p7): 34 ones, the message, 404 ones,
     * 01010101, R x 8, E x 4; its R read from the vector */
    printf("sequence 2: caller against C4\n");
    n = tv_quads("C4", want, 10000);
    CHECK_EQ_I(n, 1991);
    vfc_tdem_init(&dm, V34_GPC, want[pre - 1]);
    for (k = pre; k < n; k++) {
        unsigned b = vfc_tdem_put(&dm, want[k]), i = 2u * (unsigned)(k - pre), j;
        for (j = 0; j < 2; j++, i++) {
            unsigned bit = (b >> j) & 1u;
            if (i >= 34 + VFC_MSG_BITS + 404 + 8 && i < 34 + VFC_MSG_BITS + 404 + 8 + 16)
                r |= (uint16_t)(bit << (i - (34 + VFC_MSG_BITS + 404 + 8)));
            if (i >= 34 + VFC_MSG_BITS + 404 + 8 + 128 && i < 34 + VFC_MSG_BITS + 404 + 8 + 144)
                e |= (uint16_t)(bit << (i - (34 + VFC_MSG_BITS + 404 + 8 + 128)));
        }
    }
    printf("  the caller's R %04X, E %04X\n", (unsigned)r, (unsigned)e);
    CHECK_EQ_I(e, VFC_E_14400);
    CHECK_EQ_I(vfc_rate_e_bps(e), 14400);
    CHECK_EQ_I(vfc_rate_ok(r), 1);
    call2.ones1 = 34; call2.ones2 = 404; call2.r = r; call2.e = e; call2.r_reps = 8; call2.e_reps = 4;
    k = seq2(V34_GPC, &call2, got, 10000);
    CHECK_EQ_I(k, 1991);
    d = differ(got, want, n, &first);
    if (d) printf("  %d differ, the first at %d\n", d, first);
    CHECK_EQ_I(d, 0);
}

/* R and E (spec 6.3) */
static void test_rate(void)
{
    printf("rate sequences: R and E\n");
    /* Rockwell V.FC controllers build each min/max offer from two
     * cumulative masks. Check all 28 intervals, including a minimum
     * above 14400, independently of our rate table. */
    static const unsigned offer[] = {
        0x88C5, 0x89C5, 0x8BC5, 0x8FC5, 0x9FC5, 0xBFC5, 0xFFC5
    };
    int hi, lo;
    CHECK_EQ_I(vfc_rate_ok(0x8885), 0);
    for (hi = 0; hi < 7; hi++) {
        int bps = 14400 + 2400 * hi;
        CHECK_EQ_I(vfc_r_of(vfc_rates_for(1000, bps)), offer[hi]);
        for (lo = 0; lo <= hi; lo++) {
            unsigned r = 0x8885u | (offer[hi] & ~(lo ? offer[lo - 1] : 0u));
            CHECK_EQ_I(vfc_rate_ok(r), 1);
            if (lo == hi) CHECK_EQ_I(vfc_rate_e_bps((r & 0x7740u) | 0xAu), bps);
        }
    }
    CHECK_EQ_I(vfc_rate_ok(VFC_RATE_14400), 1);
    CHECK_EQ_I(vfc_rate_ok(VFC_RATE_ALL), 1);
    CHECK_EQ_I(vfc_rate_ok(VFC_E_14400), 0);        /* an E is not an R */
    CHECK_EQ_I(vfc_rate_ok(0xFFFF), 0);
    CHECK_EQ_I(vfc_rate_e_bps(VFC_E_14400), 14400);
    CHECK_EQ_I(vfc_rate_e_bps(0x404Au), 0);         /* two rate bits */
    CHECK_EQ_I(vfc_rate_e_bps(VFC_RATE_14400), 0);  /* an R is not an E */
    CHECK_EQ_I(vfc_rate_e_bps(0x004Bu), 0);         /* the sync bits wrong */
}

/* training 1's waveform: all of ans1 (13824 ones, 6588 zeros) */
static void test_wave(void)
{
    int16_t *ref;
    int nref = tv_raw("vfc_ref_ans1.s16", &ref), n, k = 0, nsym;
    vfc_mod_t m;
    double e = 0, p = 0, db;
    printf("training 1's waveform against vfc_ref_ans1\n");
    nsym = (int)vfc_trn_pre(VFC_S1_LEN) + VFC_T1_ONES / 2 + VFC_T1_ZEROS_MAX / 2;
    CHECK_EQ_I(nref, 27859);
    {
        vfc_trn_t t;
        int sw = (int)vfc_trn_pre(VFC_S1_LEN) + VFC_T1_ONES / 2;
        vfc_trn_init(&t, V34_GPA, VFC_S1_LEN);
        vfc_mod_init(&m, 4096);
        for (n = 0; n < nref; n++) {
            int16_t y;
            while (vfc_mod_want(&m) && k < nsym) { vfc_mod_push_q(&m, vfc_trn_next(&t, k < sw ? 3u : 0u)); k++; }
            y = vfc_mod_out(&m);
            e += ((double)y - ref[n]) * ((double)y - ref[n]); p += (double)ref[n] * ref[n];
        }
    }
    db = 10 * log10(e / p + 1e-30);
    printf("  %d symbols, error %.1f dB under the reference\n", k, db);
    CHECK_EQ_I(k, nsym);
    CHECK(db < -60);
    free(ref);
}

int main(void)
{
    test_train1();
    test_seq2();
    test_rate();
    test_wave();
    T_REPORT("vfc test_trn");
}
