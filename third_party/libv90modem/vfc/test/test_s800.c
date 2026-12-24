/* v90d/vfc: the 800-baud start-up (vfc_s800.h; vfc_impl_spec.md 2-4): the
 * ID under the answer tone, the answerer's start-up after it, A0's
 * placement, and the frame receiver, on our own signals and on a caller's
 * 1025 Hz channel built here from the spec's rules (with our own channel
 * as its echo, and noise). The comparison with the spec's reference
 * waveforms (vfc_ref_id.raw, vfc_ref_ans800.raw) is test_replay's: they
 * are kept out of the tree. */
#include "test.h"
#include "vfc_s800.h"

#define N_ID   20608            /* 2.576 s: the ID and its tail, then ones */
#define N_A8   13000

static int16_t buf[N_A8 > N_ID ? N_A8 : N_ID];
static uint8_t bits[16000];

/* dBm0 of x[lo..hi) (spec 0: 32124 is the mu-law peak) */
static double dbm0(const int16_t *x, int lo, int hi)
{
    double e = 0;
    int i;
    for (i = lo; i < hi; i++) e += (double)x[i] * x[i];
    return 10 * log10(e / (hi - lo) / (32124.0 * 32124.0 / 2)) + 3.17;
}

/* every data bit the receiver decodes from x[0..n) (bits[]), and the frames */
typedef struct { uint32_t f[64]; int32_t at[64]; int nf; int nb; } rx_out;
static void receive(const int16_t *x, int n, unsigned fc, int poly, rx_out *o)
{
    static vfc_f8rx_t r;
    int i;
    vfc_f8rx_init(&r, fc, poly);
    o->nf = 0; o->nb = 0;
    for (i = 0; i < n; i++) {
        uint32_t had = r.nbits;
        int fr = vfc_f8rx_tick(&r, x[i]);
        while (had < r.nbits && o->nb < (int)sizeof bits) {
            /* the newest in bit 0: the ones decoded this sample, oldest first */
            bits[o->nb++] = (uint8_t)((r.win >> (r.nbits - 1 - had)) & 1u);
            had++;
        }
        if (fr && o->nf < 64) { o->f[o->nf] = r.frame; o->at[o->nf] = i; o->nf++; }
    }
}

/* the frames as runs: "A0 x4 ..." against the expected values */
static void print_frames(const rx_out *o)
{
    int i, run = 1;
    for (i = 1; i <= o->nf; i++) {
        if (i < o->nf && o->f[i] == o->f[i - 1]) { run++; continue; }
        {
            int b;
            printf("    ");
            for (b = 0; b < 25; b++) putchar('0' + (int)((o->f[i - 1] >> b) & 1u));
            printf(" x%d (first ends at %d)\n", run, (int)o->at[i - run]);
        }
        run = 1;
    }
}

static uint32_t from_str(const char *s)
{
    uint32_t v = 0;
    int i;
    for (i = 0; i < 25; i++) v |= (uint32_t)(s[i] - '0') << i;
    return v;
}

static void test_fixed(void)
{
    static const char *const a[VFC_A8_FRAMES] = {
        "0000111101111100100000111", "1010101001111010010001111", "1000011001110010000000101",
        "0100100001111110100000101", "1100000001110000000000111", "1110000001110000000000011",
        "1110111101111110000001001"
    };
    static const unsigned steps[VFC_A8_FRAMES] = { 0, 5, 1, 2, 3, 7, 7 };
    unsigned i;
    printf("the fixed frames (spec 4.2)\n");
    for (i = 0; i < VFC_A8_FRAMES; i++) {
        CHECK_EQ_I(vfc_a8_fixed[i], from_str(a[i]));
        CHECK_EQ_I(vfc_f8_step(vfc_a8_fixed[i]), steps[i]);
    }
}

/* spec 2: ones, then from channel bit 2240 the ROCK frames (1201 bits) and
 * the 24-bit tail, then ones; the receiver's bits must hold exactly that */
static void test_id(void)
{
    static vfc_id_t s;
    static uint8_t want[1201 + 24];
    static const uint8_t f1[8] = { 0x52, 0x4F, 0x43, 0x4B, 0, 0, 0, 0 }, fn[8] = { 0x52, 0x4F, 0x43, 0x4B, 1, 1, 1, 1 };
    static const char tail[] = "101100111110001011100100";
    rx_out o;
    int i, at = -1, ones_before = 1, ones_after = 1;
    printf("the ID under the answer tone (spec 2)\n");
    vfc_id_init(&s);
    for (i = 0; i < N_ID; i++) {
        int32_t y = vfc_id_tx(&s) / 2;
        buf[i] = (int16_t)y;
    }
    for (i = 0; i < 1201; i++) want[i] = (uint8_t)(((i < 64 ? f1 : fn)[(i & 63) >> 3] >> (i & 7)) & 1);
    for (i = 0; i < 24; i++) want[1201 + i] = (uint8_t)(tail[i] - '0');
    printf("  level %.2f dBm0 (spec -21.2)\n", dbm0(buf, 0, 2000));
    CHECK_NEAR(dbm0(buf, 0, 2000), -21.2, 0.3);
    receive(buf, N_ID, 2000, V34_GPA, &o);
    for (i = 0; i + 1225 <= o.nb; i++)
        if (!memcmp(bits + i, want, 1225)) { at = i; break; }
    /* the receiver's first bits: its descrambler's register fills (23) */
    for (i = 30; i < at; i++) ones_before &= bits[i];
    for (i = at + 1225; at >= 0 && i < o.nb - 2; i++) ones_after &= bits[i];
    printf("  %d bits decoded; the frames and tail at bit %d (its 2240th from the 1st symbol: %d), ones before %d, after %d\n",
           o.nb, at, at >= 0 ? 2240 - (at + 2) : -1, ones_before, ones_after);
    CHECK(at >= 0);
    /* the receiver decides from its second sample of a symbol on (a step
     * needs two), at the wrong phase until its search settles: its bit 0 is
     * channel bit 0, give or take the few symbols that costs */
    CHECK(at >= 2236 && at <= 2248);
    CHECK(ones_before); CHECK(ones_after);
}

/* spec 3.2-3.5, 4.2-4.3: the start-up, A0 at VFC_A8_A0(264) */
static void run_a8(vfc_a8_t *s, int32_t place_at, int32_t place, int n)
{
    int i;
    for (i = 0; i < n; i++) {
        if (i == place_at) (void)vfc_a8_place_a0(s, place);
        buf[i] = (int16_t)(vfc_a8_tx(s) / 2);
    }
}

static void check_frames(const rx_out *o, const uint32_t *a, int32_t a0)
{
    static const int copies[VFC_A8_FRAMES] = { 4, 4, 4, 4, 4, 4, 3 };
    int f, c, k = 0;
    print_frames(o);
    for (f = 0; f < VFC_A8_FRAMES; f++)
        for (c = 0; c < copies[f]; c++, k++) {
            if (k >= o->nf) { CHECK(k < o->nf); return; }
            CHECK_EQ_I(o->f[k], a[f]);
        }
    /* the first A0 ends 200 samples after its first bit's symbol (bit 39 two
     * bits a symbol on), and the lowpass's 10 */
    printf("  A0's first copy decoded at %d: A0 at %d\n", (int)o->at[0], (int)a0);
    CHECK(o->at[0] - a0 >= 200 && o->at[0] - a0 <= 215);
}

static void test_a8(void)
{
    static vfc_a8_t s;
    static const char fill[] = "0101011110110010011011001", pre[] = "1100010110",
        block[] = "1011111001101001101100100101110010011010100000100110011010110010011000100100001111111010";
    rx_out o;
    int i, at = -1;
    uint8_t want[183];
    printf("the answerer's start-up (spec 3.2-3.5, 4)\n");
    vfc_a8_init(&s);
    run_a8(&s, -1, 0, N_A8);
    printf("  marker %.2f, probe %.2f, channel %.2f dBm0 (spec -23.7 a tone, so -17.7; -17.1; -11.7)\n",
           dbm0(buf, 760, 1560), dbm0(buf, 1560, 3320), dbm0(buf, 3500, 12000));
    CHECK_NEAR(dbm0(buf, 760, 1560), -17.68, 0.1);
    CHECK_NEAR(dbm0(buf, 1560, 3320), -17.1, 0.2);
    CHECK_NEAR(dbm0(buf, 3500, 12000), -11.7, 0.3);
    CHECK_EQ_I(vfc_a8_a0(&s), VFC_A8_A0(264));
    for (i = 0; i < 760; i++) CHECK_EQ_I(buf[i] != 0, 0);
    for (i = 3320; i < VFC_A8_CHAN; i++) CHECK_EQ_I(buf[i] != 0, 0);
    CHECK(buf[VFC_A8_CHAN] != 0);
    /* the last symbol at A0 + 5590, its pulse 30 samples on */
    CHECK(buf[VFC_A8_A0(264) + 5620] != 0);
    for (i = VFC_A8_A0(264) + 5621; i < N_A8; i++) CHECK_EQ_I(buf[i] != 0, 0);
    CHECK(vfc_a8_done(&s));
    receive(buf, N_A8, 2400, V34_GPA, &o);
    for (i = 0; i < 183; i++) want[i] = (uint8_t)((i < 25 ? fill[i] : i < 95 ? pre[(i - 25) % 10] : block[i - 95]) - '0');
    for (i = 0; i + 183 <= o.nb; i++) if (!memcmp(bits + i, want, 183)) { at = i; break; }
    printf("  the 183-bit message at bit %d\n", at);
    CHECK(at >= 0);
    check_frames(&o, vfc_a8_fixed, VFC_A8_A0(264));

    /* the 1025 Hz onset heard early: A0 at the even n_idle nearest 6700 */
    printf("A0 placed at 6700, then at 5500 once the idle has run past it\n");
    vfc_a8_init(&s);
    run_a8(&s, 5000, 6700, N_A8);
    CHECK_EQ_I(s.n_idle, (6700 - VFC_A8_A0(0) + 5) / 10 * 2);
    CHECK(abs(vfc_a8_a0(&s) - 6700) <= 5);
    receive(buf, N_A8, 2400, V34_GPA, &o);
    check_frames(&o, vfc_a8_fixed, vfc_a8_a0(&s));
    CHECK_EQ_I(vfc_a8_place_a0(&s, 7000), 0);       /* fixed already */
    vfc_a8_init(&s);
    run_a8(&s, 5800, 5500, N_A8);
    printf("  n_idle %d, A0 at %d\n", (int)s.n_idle, (int)vfc_a8_a0(&s));
    CHECK(s.n_idle % 2 == 0);
    CHECK(vfc_a8_a0(&s) >= 5800 && vfc_a8_a0(&s) <= 5840);
    receive(buf, N_A8, 2400, V34_GPA, &o);
    check_frames(&o, vfc_a8_fixed, vfc_a8_a0(&s));
}

/* a caller's 1025 Hz channel (spec 10 rows 4-5): 85 symbols of
 * alternation, ones, then C0 x n0, C1-C3 x 4, C4 x 6, with the test
 * caller's pulse; GPC, the start-up convention */
static int caller_channel(int16_t *x, int n, const uint32_t *c, int n0, double gain)
{
    static const uint8_t step_of[4] = { 3, 0, 2, 1 };
    static uint8_t q[2000];
    v34_scr_t scr;
    int nsym = 0, k, i, f, cp, b, nb = 0;
    uint8_t d[1600];
    for (i = 0; i < 203; i++) d[nb++] = 1;
    for (f = 0; f < 5; f++)
        for (cp = 0; cp < (f == 0 ? n0 : f == 4 ? 6 : 4); cp++)
            for (b = 0; b < 40; b++) d[nb++] = (uint8_t)(b < 15 ? (0x121B >> (14 - b)) & 1 : (c[f] >> (b - 15)) & 1u);
    if (nb & 1) d[nb++] = 1;
    v34_scr_init(&scr, V34_GPC); scr.sr = 0x555555u;
    q[nsym++] = 0;
    for (k = 1; k < 85; k++, nsym++) q[nsym] = (uint8_t)((q[nsym - 1] + 2) & 3);
    for (i = 0; i < nb; i += 2, nsym++) {
        int b1 = vfc_scr_startup(&scr, d[i]), b2 = vfc_scr_startup(&scr, d[i + 1]);
        q[nsym] = (uint8_t)((q[nsym - 1] + step_of[b1 | b2 << 1]) & 3);
    }
    for (i = 0; i < n; i++) {
        double re = 0, im = 0, w = 6.283185307179586 * 1025 * i / 8000.0;
        int lo = (i - 30 - 30 + 9) / 10;
        for (k = lo < 0 ? 0 : lo; k < nsym && 10 * k + 30 <= i + 30; k++) {
            int m = i - (10 * k + 30);
            double gr, gi, cr = (q[k] == 0) - (q[k] == 2), ci = (q[k] == 1) - (q[k] == 3);
            if (m < -30 || m > 30) continue;
            gr = vfc_c8_g[m + 30][0] / 2.0; gi = vfc_c8_g[m + 30][1] / 2.0;
            re += cr * gr - ci * gi; im += cr * gi + ci * gr;
        }
        x[i] = (int16_t)lrint(gain * (re * cos(w) - im * sin(w)) + x[i]);
    }
    return 10 * (nsym - 1) + 30 + 30;
}

static void test_caller_frames(const char *name, const uint32_t *c, double echo_gain, double noise_rms)
{
    static int16_t ours[N_A8];
    static vfc_a8_t s;
    rx_out o;
    uint32_t lcg = 1;
    int i, n, f, k = 0, bad = 0;
    printf("the caller's frames on 1025 Hz, %s: our channel as echo x %.2f, noise rms %.0f\n", name, echo_gain, noise_rms);
    vfc_a8_init(&s);
    for (i = 0; i < N_A8; i++) ours[i] = (int16_t)(vfc_a8_tx(&s) / 2);
    for (i = 0; i < N_A8; i++) {
        double u = 0;
        int j;
        for (j = 0; j < 12; j++) { lcg = lcg * 1103515245u + 12345u; u += (lcg >> 8) / 16777216.0; }
        /* our channel (from its alternation on) under the caller's */
        buf[i] = (int16_t)lrint(echo_gain * ours[(i + VFC_A8_CHAN) % N_A8] + noise_rms * (u - 6));
    }
    n = caller_channel(buf, N_A8, c, 7, 1.0);
    receive(buf, n, 1025, V34_GPC, &o);
    print_frames(&o);
    for (f = 0; f < 5; f++) {
        int want = f == 0 ? 7 : f == 4 ? 6 : 4, got = 0;
        while (k < o.nf && o.f[k] == c[f]) { k++; got++; }
        /* the first C0 may be lost while the phase search settles */
        CHECK(got == want || (f == 0 && got == want - 1));
    }
    bad = o.nf - k;
    CHECK_EQ_I(bad, 0);
}

int main(void)
{
    static const uint32_t spec_c[5] = { 0x1C13EF0u, 0x1E25E55u, 0x1417E12u, 0x1C00E03u, 0x1207EF7u };
    uint32_t off3429[5];
    test_fixed();
    test_id();
    test_a8();
    test_caller_frames("spec 10's C0-C4", spec_c, 0.0, 0.0);
    /* our echo as loud as the caller, noise 30 dB down */
    test_caller_frames("spec 10's C0-C4", spec_c, 1.0, 130.0);
    /* 3429 off: C0's frame bits 28 and 36 flip (spec 4.2) */
    memcpy(off3429, spec_c, sizeof off3429);
    off3429[0] ^= 1u << (28 - 15) | 1u << (36 - 15);
    test_caller_frames("3429 off", off3429, 0.5, 130.0);
    T_REPORT("vfc test_s800");
}
