/* v90d/vfc: the 3429-baud modulator against the spec's reference waveform
 * of vfc_p9 (vfc_ref_ans2p9.s16: the answerer's sequence 2 through E, then
 * 14000 data symbols, the waveform the Courier accepted; vfc_impl_spec.md
 * 5.1, 7.6, 11), built from the vectors' quadrants (part C2) and points
 * (vfc_data14400_p9.txt). Integer output: its checksum is golden. */
#include "test.h"
#include "tv.h"
#include "vfc_priv.h"

/* the reference's error, dB below its power; and the samples' checksum */
static double compare(const int16_t *got, const int16_t *ref, int n, uint32_t *sum)
{
    double e = 0, p = 0;
    int i;
    *sum = 2166136261u;
    for (i = 0; i < n; i++) {
        double d = (double)got[i] - ref[i];
        e += d * d; p += (double)ref[i] * ref[i];
        *sum = (*sum ^ (uint16_t)got[i]) * 16777619u;
    }
    return 10 * log10(e / p + 1e-30);
}

static void test_ans2p9(void)
{
    static uint8_t q[3000];
    static vfc_pt_t pts[7000];
    int16_t *ref, *got;
    int nref = tv_raw("vfc_ref_ans2p9.s16", &ref), nq = tv_quads("C2", q, 3000);
    int np = tv_points("vfc_data14400_p9.txt", pts, 7000), n, k = 0, peak = 0;
    vfc_mod_t m;
    uint32_t sum;
    double db;
    printf("modulator: vfc_p9's sequence 2, E and 14000 data symbols\n");
    CHECK_EQ_I(nq, 2267); CHECK_EQ_I(np, 6840); CHECK_EQ_I(nref, 37998);
    CHECK_EQ_I(q[2266], 1);     /* the last E symbol: qE = 1, so data at rot 3 (spec 7.6) */
    got = malloc((size_t)nref * sizeof *got);
    vfc_mod_init(&m, 4096);
    for (n = 0; n < nref; n++) {
        while (vfc_mod_want(&m) && k < nq + 14000) {
            if (k < nq) vfc_mod_push_q(&m, q[k]);
            else vfc_mod_push_pt(&m, VFC_R14400, pts[(k - nq) % np], 3);
            k++;
        }
        got[n] = vfc_mod_out(&m);
        if (abs(got[n]) > peak) peak = abs(got[n]);
    }
    db = compare(got, ref, nref, &sum);
    printf("  error %.1f dB under the reference, peak %d, checksum %08lx\n", db, peak, (unsigned long)sum);
    CHECK(db < -60);
    CHECK_EQ_I(k, nq + 14000);
    /* the training part alone, and the data part alone */
    db = compare(got, ref, 20 + 7 * 1500 / 3, &sum);
    CHECK(db < -60);
    db = compare(got + 6000, ref + 6000, nref - 6000, &sum);
    CHECK(db < -60);
    free(ref); free(got);
}

/* the gain: half of 4096 halves every sample (within the rounding) */
static void test_gain(void)
{
    vfc_mod_t a, b;
    int n, bad = 0;
    printf("modulator: gain\n");
    vfc_mod_init(&a, 4096); vfc_mod_init(&b, 2048);
    for (n = 0; n < 2000; n++) {
        int16_t ya, yb;
        if (vfc_mod_want(&a)) { vfc_mod_push_q(&a, (unsigned)n); vfc_mod_push_q(&b, (unsigned)n); }
        ya = vfc_mod_out(&a); yb = vfc_mod_out(&b);
        bad += abs(ya - 2 * yb) > 2;
    }
    CHECK_EQ_I(bad, 0);
}

#define PI_D 3.14159265358979323846
/* (0.9.0) a Rockwell modem's clock (vfc_mod_rockwell): the symbols go at
 * 77 / 180 a sample; S repeated (the first 4 of vfc_p9's sequence 2) puts
 * its lines at 1955.56 -+ 1711.11 Hz (244.44, 3666.67), ours at 1959.18
 * -+ 1714.29 (244.90, 3673.47); data at the same level as ours (its pulse,
 * a shaped root raised cosine, scaled to ours: tools/gen_tabs.py), within 0.3 dB */
static double line_hz(const int16_t *x, int n, double lo, double hi)
{
    double best = 0, at = lo, f;
    for (f = lo; f <= hi; f += 0.02) {
        double w = 2 * PI_D * f / 8000, c = 2 * cos(w), s0, s1 = 0, s2 = 0, pw;
        int i;
        for (i = 0; i < n; i++) { s0 = x[i] + c * s1 - s2; s2 = s1; s1 = s0; }
        pw = s1 * s1 + s2 * s2 - c * s1 * s2;
        if (pw > best) { best = pw; at = f; }
    }
    return at;
}

/* Normalised pulse autocorrelation at one and two symbol spacings.
 * The carrier rotation cancels within each phase. The former pulse had
 * 0.020 at one symbol, despite passing the level and clock checks. */
static double rw_corr(unsigned lag)
{
    double energy = 0, cross = 0;
    unsigned p, j, k;
    for (p = 0; p < VFC_PB_RW_PH; p++)
        for (j = 0; j < vfc_pb_rw_n[p]; j++)
            for (k = 0; k < 2; k++) {
                double x = vfc_pb_rw[p][j][k];
                energy += x * x;
                if (j + lag < vfc_pb_rw_n[p]) cross += x * vfc_pb_rw[p][j + lag][k];
            }
    return cross / energy;
}

static void test_rockwell(void)
{
    enum { N = 16000 };
    static uint8_t q[3000];
    static vfc_pt_t pts[7000];
    static int16_t ours[N], rw[N];
    int nq = tv_quads("C2", q, 3000), np = tv_points("vfc_data14400_p9.txt", pts, 7000), n, k, i;
    vfc_mod_t a, b;
    double e = 0, p = 0, lo_o, hi_o, lo_r, hi_r;
    printf("modulator: a Rockwell's clock\n");
    CHECK_EQ_I(nq, 2267); CHECK_EQ_I(np, 6840);
    CHECK(fabs(rw_corr(1) - 0.166) < 0.005);
    CHECK(fabs(rw_corr(2) - 0.016) < 0.005);
    /* S on and on: the lines */
    vfc_mod_init(&a, 4096); vfc_mod_init(&b, 4096); vfc_mod_rockwell(&b);
    for (n = 0, k = 0, i = 0; n < N; n++) {
        while (vfc_mod_want(&a)) vfc_mod_push_q(&a, q[k++ & 3]);
        while (vfc_mod_want(&b)) vfc_mod_push_q(&b, q[i++ & 3]);
        ours[n] = vfc_mod_out(&a); rw[n] = vfc_mod_out(&b);
    }
    CHECK_EQ_I((int)b.khi, (int)(77LL * N / 180));
    lo_o = line_hz(ours + 2000, N - 2000, 243, 247); hi_o = line_hz(ours + 2000, N - 2000, 3662, 3678);
    lo_r = line_hz(rw + 2000, N - 2000, 243, 247); hi_r = line_hz(rw + 2000, N - 2000, 3662, 3678);
    printf("  S's lines: ours %.2f and %.2f Hz, at a Rockwell's clock %.2f and %.2f\n", lo_o, hi_o, lo_r, hi_r);
    CHECK(fabs(lo_o - 244.90) < 0.1); CHECK(fabs(hi_o - 3673.47) < 0.1);
    CHECK(fabs(lo_r - 244.44) < 0.1); CHECK(fabs(hi_r - 3666.67) < 0.1);
    /* data: the level */
    vfc_mod_init(&a, 4096); vfc_mod_init(&b, 4096); vfc_mod_rockwell(&b);
    for (n = 0, k = 0, i = 0; n < N; n++) {
        while (vfc_mod_want(&a)) { vfc_mod_push_pt(&a, VFC_R14400, pts[k % np], 0); k++; }
        while (vfc_mod_want(&b)) { vfc_mod_push_pt(&b, VFC_R14400, pts[i % np], 0); i++; }
        ours[n] = vfc_mod_out(&a); rw[n] = vfc_mod_out(&b);
        if (n >= 400) { p += (double)ours[n] * ours[n]; e += (double)rw[n] * rw[n]; }
    }
    printf("  data: %.2f dB against ours\n", 10 * log10(e / p));
    CHECK(fabs(10 * log10(e / p)) < 0.3);
}

int main(void)
{
    test_ans2p9();
    test_gain();
    test_rockwell();
    T_REPORT("vfc test_mod");
}
