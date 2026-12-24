/* v90d/vfc: the answerer's receiver on recorded calls (V90DLIN1: an 8-byte
 * header, then blocks of 80 heard int16 LE samples and 80 sent mu-law
 * octets): a USR Courier calling, answered by the bench (spec 11). The
 * heard side runs through vfc_ans from the caller's 800 Hz on, the
 * recording's own answerer having sent what the caller replied to; our
 * transmit side runs too, but nothing hears it. The receiver must find the
 * caller's data: V.42's ODP (DC1 with even parity, DC1 with odd parity) as
 * 8N1 after its E (spec 7.7); our sequence 2's S must start where the
 * bench's did, to 2 samples. Our start-up's receive side runs on it too:
 * the caller's 1025 Hz onset and its frames C0-C4, printed (the call log's
 * lines). The recordings are kept out of the tree: VFC_CAPS names their
 * directory; a missing one is skipped.
 *
 * Also our 800-baud synthesis (vfc_s800.h) against the spec's reference
 * waveforms (spec 11: vfc_ref_id.raw, the answer tone with the ID from its
 * onset; vfc_ref_ans800.raw, the start-up with n_idle 264: its channel at
 * 3423 as corrected 2026-12-08), from VFC_REF's directory; missing ones
 * are skipped. And what the bench's answerer sent in vfc_p10 against ours.
 *
 * The caller (vfc_call) on vfc_c12 (v90d calling the Courier, 5 of 5
 * CONNECT: spec 10): the heard side through it from the dial on; what it
 * sends against what v90d sent, piece by piece, and its reading of the
 * answerer (its start-up, A frames, sequence 2's records, R and E); it
 * sends v90d's data, as our answerer reads it off what v90d sent, so where
 * its ones are v90d's the comparison runs on through data mode. */
#include "test.h"
#include "vfc_ans.h"
#include "vfc_call.h"

typedef struct { uint8_t *b; uint32_t n, max; } sink_t;
static void put_bit(void *u, int bit) { sink_t *s = u; if (s->n < s->max) s->b[s->n] = (uint8_t)bit; s->n++; }
static int get_one(void *u) { (void)u; return 1; }

static int16_t *load(const char *dir, const char *name, int *n)
{
    char path[1024];
    FILE *f;
    long len;
    uint8_t *raw;
    int16_t *x;
    int i, nb;
    snprintf(path, sizeof path, "%s/%s", dir, name);
    if (!(f = fopen(path, "rb"))) return NULL;
    fseek(f, 0, SEEK_END); len = ftell(f); fseek(f, 0, SEEK_SET);
    raw = malloc((size_t)len);
    if (!raw || fread(raw, 1, (size_t)len, f) != (size_t)len || len < 8 || memcmp(raw, "V90DLIN1", 8)) { fclose(f); free(raw); return NULL; }
    fclose(f);
    nb = (int)((len - 8) / 240);
    x = malloc((size_t)nb * 80 * sizeof *x);
    for (i = 0; i < nb * 80; i++) {
        const uint8_t *p = raw + 8 + 240 * (i / 80) + 2 * (i % 80);
        x[i] = (int16_t)(p[0] | p[1] << 8);
    }
    free(raw);
    *n = nb * 80;
    return x;
}

static void print_bits(uint32_t b) { int i; for (i = 0; i < 25; i++) putchar('0' + (int)((b >> i) & 1u)); }

/* the caller's frames as decoded (logged only: ours are fixed) */
static void print_frames(const vfc_ans_t *v)
{
    int i;
    printf("  1025 Hz onset at start-up sample %d, A0 at %d (n_idle %d), training 1 at %d; frames with another step %d\n",
           (int)v->onset_at, (int)vfc_a8_a0(&v->a8), (int)v->a8.n_idle, (int)v->t1_at, v->cf_other);
    for (i = 0; i < 5; i++) {
        printf("  C%d ", i); print_bits(v->cf[i]); printf(" x%d\n", v->cf_n[i]);
    }
    printf("  a WebTV's mark (C0's step code after C3): %s; our switch at symbol %d\n",
           v->webtv ? "heard" : "none", (int)v->t1_sw);
}

static int16_t *load_raw(const char *dir, const char *name, int *n)
{
    char path[1024];
    FILE *f;
    long len;
    uint8_t *raw;
    int16_t *x;
    int i;
    snprintf(path, sizeof path, "%s/%s", dir, name);
    if (!(f = fopen(path, "rb"))) return NULL;
    fseek(f, 0, SEEK_END); len = ftell(f); fseek(f, 0, SEEK_SET);
    raw = malloc((size_t)len);
    if (!raw || fread(raw, 1, (size_t)len, f) != (size_t)len) { fclose(f); free(raw); return NULL; }
    fclose(f);
    x = malloc((size_t)(len / 2) * sizeof *x);
    for (i = 0; i < len / 2; i++) x[i] = (int16_t)(raw[2 * i] | raw[2 * i + 1] << 8);
    free(raw);
    *n = (int)(len / 2);
    return x;
}

/* signal to error, dB, of ours against the reference */
static double snr_db(const double *ours, const int16_t *ref, int n)
{
    double e = 0, p = 0;
    int i;
    for (i = 0; i < n; i++) { e += (ours[i] - ref[i]) * (ours[i] - ref[i]); p += (double)ref[i] * ref[i]; }
    return 10 * log10(p / (e > 0 ? e : 1e-9));
}

static void references(const char *dir)
{
    static double ours[40000];
    static vfc_id_t id;
    static vfc_a8_t a8;
    int n, i;
    int16_t *r;
    printf("the reference waveforms in %s\n", dir);
    if ((r = load_raw(dir, "vfc_ref_id.raw", &n)) && n <= 40000) {
        /* the answer tone in it: 2100 Hz, amplitude 6891.75, cosine phase 0
         * at the onset, reversed every 450 ms (fitted, our own model) */
        vfc_id_init(&id);
        for (i = 0; i < n; i++) {
            double ans = 6891.75 * cos(6.283185307179586 * 2100 * i / 8000.0) * ((i / 3600) & 1 ? -1 : 1);
            ours[i] = vfc_id_tx(&id) / 2.0 + ans;
        }
        printf("  vfc_ref_id.raw: %d samples, ours with the tone %.1f dB under it\n", n, snr_db(ours, r, n));
        CHECK(snr_db(ours, r, n) > 55);
        free(r);
    } else printf("  vfc_ref_id.raw: not found, skipped\n");
    if ((r = load_raw(dir, "vfc_ref_ans800.raw", &n)) && n <= 40000) {
        vfc_a8_init(&a8);
        for (i = 0; i < n; i++) ours[i] = vfc_a8_tx(&a8) / 2.0;
        printf("  vfc_ref_ans800.raw: %d samples, ours %.1f dB under it; A0 at %d\n", n, snr_db(ours, r, n), (int)vfc_a8_a0(&a8));
        CHECK(snr_db(ours, r, n) > 55);
        CHECK_EQ_I(vfc_a8_a0(&a8), 6493);
        free(r);
    } else printf("  vfc_ref_ans800.raw: not found, skipped\n");
}

/* the sent mu-law column of a recording, linear (G.711) */
static double ulaw(uint8_t c)
{
    int u = ~c & 0xFF, t = (((u & 0x0F) << 3) + 0x84) << ((u & 0x70) >> 4);
    return (u & 0x80) ? 0x84 - t : t - 0x84;
}
static double *load_sent(const char *dir, const char *name, int *n)
{
    char path[1024];
    FILE *f;
    long len;
    uint8_t *raw;
    double *y;
    int i, nb;
    snprintf(path, sizeof path, "%s/%s", dir, name);
    if (!(f = fopen(path, "rb"))) return NULL;
    fseek(f, 0, SEEK_END); len = ftell(f); fseek(f, 0, SEEK_SET);
    raw = malloc((size_t)len);
    if (!raw || fread(raw, 1, (size_t)len, f) != (size_t)len || len < 8 || memcmp(raw, "V90DLIN1", 8)) { fclose(f); free(raw); return NULL; }
    fclose(f);
    nb = (int)((len - 8) / 240);
    y = malloc((size_t)nb * 80 * sizeof *y);
    for (i = 0; i < nb * 80; i++) y[i] = ulaw(raw[8 + 240 * (i / 80) + 160 + i % 80]);
    free(raw);
    *n = nb * 80;
    return y;
}

/* signal to error, dB, of s against g y with the least-squares g */
static double fit_db(const double *s, const double *y, int n, double *g)
{
    double sy = 0, yy = 0, ss = 0;
    int i;
    for (i = 0; i < n; i++) { sy += s[i] * y[i]; yy += y[i] * y[i]; ss += s[i] * s[i]; }
    *g = yy > 0 ? sy / yy : 0;
    return 10 * log10(ss / (ss - sy * *g > 1e-9 ? ss - sy * *g : 1e-9));
}

/* what the bench's answerer sent in vfc_p10 (its synthesised ID and
 * start-up: CONNECT 14400/VFC), against ours, sample by sample. The ID:
 * from the tone's onset, with the 2100 Hz tone taken out of both in 80
 * sample blocks (its level and phase fitted per block, so its reversals
 * cost a block each); the start-up: placed by its marker, n_idle the best
 * of every even value, the whole start-up to its last symbol. The level
 * is the least-squares gain; mu-law bounds the figure near 38 dB */
#define P10_ID 12000
static void block_detone(double *x, int n)
{
    int b, i;
    for (b = 0; b + 80 <= n; b += 80) {
        double cc = 0, ss = 0, cs = 0, xc = 0, xs = 0, det, a, bb;
        for (i = b; i < b + 80; i++) {
            double c = cos(6.283185307179586 * 2100 * i / 8000.0), sn = sin(6.283185307179586 * 2100 * i / 8000.0);
            cc += c * c; ss += sn * sn; cs += c * sn; xc += x[i] * c; xs += x[i] * sn;
        }
        det = cc * ss - cs * cs;
        a = (xc * ss - xs * cs) / det; bb = (xs * cc - xc * cs) / det;
        for (i = b; i < b + 80; i++)
            x[i] -= a * cos(6.283185307179586 * 2100 * i / 8000.0) + bb * sin(6.283185307179586 * 2100 * i / 8000.0);
    }
}
/* ours with n_idle k against x from its first sample */
static double a8_db(const double *x, int k, double *g)
{
    static double ys[16000];
    static vfc_a8_t a8;
    int i, len = VFC_A8_A0(k) + 5590 + 31;
    vfc_a8_init(&a8);
    (void)vfc_a8_place_a0(&a8, VFC_A8_A0(k));
    for (i = 0; i < len; i++) ys[i] = vfc_a8_tx(&a8) / 2.0;
    return fit_db(x, ys, len, g);
}
static void p10_sent(const char *dir, const char *name)
{
    static double s[P10_ID], y[P10_ID];
    static vfc_id_t id;
    double *x, g, db, best = -99, best_g = 0;
    int n, i, on, o, t, k, best_o = 0, best_t = 0, best_n = 0;
    printf("%s: what the bench sent, against ours\n", name);
    if (!(x = load_sent(dir, name, &n))) { printf("  not found in %s: skipped\n", dir); return; }
    /* the answer tone's onset after 8 s (the call's second ring) */
    for (on = 8 * 8000; on < n && fabs(x[on]) < 2000; on++) ;
    CHECK(on + P10_ID < n);
    if (on + P10_ID >= n) { free(x); return; }
    for (o = on - 8; o <= on + 8; o++) {
        vfc_id_init(&id);
        for (i = 0; i < P10_ID; i++) { s[i] = x[o + i]; y[i] = vfc_id_tx(&id) / 2.0; }
        block_detone(s, P10_ID); block_detone(y, P10_ID);
        if ((db = fit_db(s, y, P10_ID, &g)) > best) { best = db; best_o = o; best_g = g; }
    }
    printf("  the ID: tone onset at sample %d, ours from %d (%+d): %.1f dB, gain %.3f\n", on, best_o, best_o - on, best, best_g);
    CHECK(best > 25);
    /* the start-up: its marker begins 760 samples in, after the tone and
     * a silence (mu-law's quietest codes); n_idle the best even value,
     * then the start a sample either way */
    for (t = on + P10_ID, k = 0; t < n && k < 400; t++) k = fabs(x[t]) <= 40 ? k + 1 : 0;   /* 50 ms quiet */
    for (; t < n && fabs(x[t]) <= 40; t++) ;                        /* the marker's first sample */
    t -= 760;
    CHECK(t > on + P10_ID && t + 16000 < n);
    if (t <= on + P10_ID || t + 16000 >= n) { free(x); return; }
    best = -99;
    for (k = 0; k <= 800; k += 2)
        if ((db = a8_db(x + t, k, &g)) > best) { best = db; best_n = k; best_g = g; }
    best_t = t;
    for (o = t - 3; o <= t + 3; o++)
        if ((db = a8_db(x + o, best_n, &g)) > best) { best = db; best_g = g; best_t = o; }
    printf("  the start-up: from sample %d (%.3f s, %d after the tone's onset), n_idle %d, A0 at %d: %.1f dB, gain %.3f\n",
           best_t, best_t / 8000.0, best_t - on, best_n, VFC_A8_A0(best_n), best, best_g);
    CHECK(best > 30);
    free(x);
}

/* replay(): our sequence 2's S, its first sample over 40, against the
 * recording's (its first after 1 s or more of quiet) */
static int sent_seq2(const char *dir, const char *name, int from)
{
    double *x;
    int n, i, q = 0, at = -1;
    if (!(x = load_sent(dir, name, &n))) return -1;
    for (i = from; i < n && at < 0; i++) {
        if (fabs(x[i]) <= 40) q++;
        else { if (q >= 8000) at = i; q = 0; }
    }
    free(x);
    return at;
}

static void replay(const char *dir, const char *name, int min_odp)
{
    static vfc_ans_t v;
    static uint8_t bits[2000000];
    sink_t s = { bits, 0, sizeof bits };
    ansam_t ans;
    int n, i, started = 0, at800 = -1, odp = 0, chars = 0, data_at = -1, snap_snr = 0, s2_ours = -1, s2_sent, end_at = -1, heard_at = -1;
    uint32_t snap_viol = 0, snap_bad = 0, snap_frames = 0;
    uint32_t j;
    int16_t *x = load(dir, name, &n);
    printf("%s\n", name);
    if (!x) { printf("  not found in %s: skipped\n", dir); return; }
    vfc_ans_init(&v, 4096, get_one, put_bit, &s);
    vfc_ans_line(&v, 0, 14400);     /* as the recorded answerer ran: see estimate() */
    ansam_init(&ans, 8000, 4000, 1);
    for (i = 0; i < n; i++) {
        if (!started) {
            if (vfc_ans_watch(&v, x[i])) { vfc_ans_start(&v, &ans); started = 1; at800 = i; }
            continue;
        }
        {
            int16_t y = vfc_ans_tick(&v, x[i]);
            if (s2_ours < 0 && v.state == VFCA_SEQ2 && (y > 40 || y < -40)) s2_ours = i;
        }
        if (data_at < 0 && vfc_ans_data(&v)) data_at = i;
        if (heard_at < 0 && v.far_cd) heard_at = i;
        if (end_at < 0 && v.state == VFCA_FAILED) end_at = i;
        if (i == n - 8000) {
            /* a second before the recording ends (its caller hangs up there) */
            snap_viol = v.rx.viol; snap_bad = v.rx.shell_bad; snap_snr = vfc_ans_snr_db10(&v); snap_frames = v.rx.frames;
        }
    }
    printf("  800 Hz at %.3f s; state %d err %d; caller R %04X E %04X; known-symbol misses %u\n",
           at800 / 8000.0, v.state, v.err, (unsigned)v.r_far, (unsigned)v.e_far, (unsigned)v.known_bad);
    print_frames(&v);
    CHECK(started);
    CHECK(v.onset_at >= 0);
    for (j = 0; j < 5; j++) CHECK(v.cf_n[j] >= 4);
    /* a Courier: no WebTV's mark, our training 1 a Courier's (0.8.11) */
    CHECK_EQ_I(v.webtv, 0); CHECK_EQ_I(v.cx_n, 0); CHECK_EQ_I(v.t1_sw, 8628);
    /* data mode to the end, or the caller's cleardown heard in the last
     * second (its hang-up ends the recording), our carrier held after it
     * (vfc.h VFC_HOLD_MS) to the end or to its carrier's */
    if (heard_at >= 0) printf("  the caller's cleardown heard at %.3f s, %.3f s before the end; the hold's end %.3f s (-1: on at the end)\n",
                              heard_at / 8000.0, (n - heard_at) / 8000.0, end_at < 0 ? -1.0 : end_at / 8000.0);
    CHECK(heard_at < 0 ? v.state == VFCA_DATA : heard_at >= n - 8000 && (v.state == VFCA_DATA || v.err == VFCA_ERR_CLEARDOWN));
    CHECK_EQ_I(v.e_far, VFC_E_14400);
    CHECK(data_at > 0);
    /* 8N1, idle mark: the characters, and ODP's pairs */
    for (j = 0; j + 10 <= s.n && j < s.max - 10; ) {
        unsigned c = 0, k;
        if (bits[j]) { j++; continue; }
        for (k = 0; k < 8; k++) c |= (unsigned)bits[j + 1 + k] << k;
        if (bits[j + 9]) { chars++; if (c == 0x11 || c == 0x91) odp++; j += 10; }
        else j++;
    }
    printf("  data from %.3f s: %u bits, %d characters, %d of them ODP\n", data_at / 8000.0, (unsigned)s.n, chars, odp);
    printf("  a second before the end: %u frames, %u shell errors, %u trellis violations, %.1f dB\n",
           (unsigned)snap_frames, (unsigned)snap_bad, (unsigned)snap_viol, snap_snr / 10.0);
    CHECK(odp >= min_odp);
    CHECK_EQ_I(snap_bad, 0);
    CHECK_EQ_I(snap_viol, 0);
    CHECK(snap_snr >= 200);
    CHECK(snap_frames > 10000);
    /* our sequence 2 against the bench's: p8, p9 and p10 sent its S at
     * the caller's switch heard + 24.0 ms, and ours goes there */
    s2_sent = sent_seq2(dir, name, at800);
    printf("  our sequence 2's S at %d, the bench's at %d (%+d samples)\n", s2_ours, s2_sent, s2_ours - s2_sent);
    CHECK(s2_ours > 0 && s2_sent > 0);
    CHECK(abs(s2_ours - s2_sent) <= 2);
    free(x);
}

/* the best fit of ours (y) against the sent (s) over [a, a + len), ours
 * shifted -m..m samples */
static double seg_db(const double *s, int ns, const double *y, int a, int len, int m, int *shift)
{
    double best = -99, g;
    int k;
    for (k = -m; k <= m; k++) {
        double db;
        if (a + k < 0 || a + k + len > ns) continue;
        db = fit_db(s + a + k, y + a, len, &g);
        if (db > best) { best = db; *shift = k; }
    }
    return best;
}

/* v90d's data in c12 (its text, start-stop framed), read off what it sent
 * by our answerer: our caller sends it too, so the two can be compared
 * through data mode; the caller's one pointer holds what it hears (first,
 * for put_bit) and what it sends */
typedef struct { sink_t rx; const uint8_t *b; uint32_t n, at; } src_t;
static int get_src(void *u) { src_t *s = u; return s->at < s->n ? s->b[s->at++] : 1; }
static uint32_t sent_data(const double *s, int ns, uint8_t *bits, uint32_t max)
{
    static vfc_ans_t a;
    sink_t sk = { bits, 0, max };
    ansam_t ans;
    int i, started = 0;
    vfc_ans_init(&a, 4096, get_one, put_bit, &sk);
    ansam_init(&ans, 8000, 4000, 1);
    for (i = 0; i < ns; i++) {
        int16_t v = (int16_t)s[i];
        if (!started) { if (vfc_ans_watch(&a, v)) { vfc_ans_start(&a, &ans); started = 1; } }
        else (void)vfc_ans_tick(&a, v);
    }
    CHECK_EQ_I(a.r_far, VFC_RATE_14400); CHECK_EQ_I(a.e_far, VFC_E_14400);
    return sk.n < max ? sk.n : max;
}

/* v90d's ones before its 01010101 in each c12 call: its sent side decoded
 * bit by bit (#70: 34 ones, the message, 410 ones, 01010101, R 88C5 x8, E
 * 004A x4, then its data, in all five) */
#define C12_ONES 410

/* vfc_c12: v90d's caller, the 800 Hz at the tone's onset + 11,540 samples */
static void c12_call(const char *dir, const char *name)
{
    static vfc_call_t c;
    static uint8_t bits[400000], data[400000];
    src_t src = { { bits, 0, sizeof bits }, data, 0, 0 };
    int16_t *x;
    double *s, *y;
    int n, ns, i, t0 = -1, sh = 0, sh800 = 0, sh2 = 0, on = -1;
    int32_t s2_at = -1, re_at = -1, z_at = -1, end_at = -1, heard_at = -1;
    x = load(dir, name, &n);
    printf("%s (our caller)\n", name);
    if (!x || !(s = load_sent(dir, name, &ns))) { printf("  not found in %s: skipped\n", dir); free(x); return; }
    y = calloc((size_t)n, sizeof *y);
    src.n = sent_data(s, ns, data, sizeof data);
    vfc_call_init(&c, 4096, get_src, put_bit, &src);
    c.v8_too = 1;       /* as the bench's callers: V.8 on offer too; the Courier forced to V.FC sends plain ANS (#70) */
    vfc_call_line(&c, 0, 14400);    /* as the recorded caller ran: see estimate() */
    for (i = 0; i < n; i++) {
        int st = c.state;
        uint16_t o2 = c.seq2.ones2;
        int32_t due = c.due;
        y[i] = vfc_call_tick(&c, x[i]);
        if (st != VFCC_800 && c.state == VFCC_800) t0 = i;
        if (st != VFCC_SEQ2 && c.state == VFCC_SEQ2) s2_at = i;
        if (z_at < 0 && c.state == VFCC_SEQ2 && due < 0 && c.due >= 0 && c.r_far == 0) z_at = i;
        if (o2 == 0xFFFFu && c.seq2.ones2 != 0xFFFFu) re_at = i;
        if (heard_at < 0 && c.far_cd) heard_at = i;
        if (end_at < 0 && c.state == VFCC_FAILED) end_at = i;
    }
    /* the tone's onset as the bench took it: the first |x| over 1000, here
     * within 100 samples of ours */
    for (i = c.onset - 100; c.onset >= 100 && i < c.onset + 100 && on < 0; i++) if (abs(x[i]) > 1000) on = i;
    printf("  onset %d (the bench's %d), ID %d, ANSam %d, 800 Hz at %d (+%d); state %d err %d\n",
           (int)c.onset, on, c.id_ok, c.ansam, t0, t0 - (int)c.onset, c.state, c.err);
    CHECK(c.onset >= on - 1 && c.onset <= on + 1);
    CHECK_EQ_I(t0 - c.onset, VFC_C_ONSET_TO_800);
    CHECK_EQ_I(c.ansam, 0);     /* forced to V.FC: plain ANS */
    printf("  frames sent C0-C4 x %d %d %d %d %d; heard A0-A6 x", c.c_sent[0], c.c_sent[1], c.c_sent[2], c.c_sent[3], c.c_sent[4]);
    for (i = 0; i < 7; i++) printf(" %d", c.af_n[i]);
    printf(", other %d\n", c.af_other);
    for (i = 0; i < 7; i++) { printf("  A%d ", i); print_bits(c.af[i]); printf("%s\n", c.af[i] == vfc_a8_fixed[i] ? "" : " (not spec 4.2's)"); }
    printf("  records %d:", c.n_rec);
    for (i = 0; i < c.n_rec; i++) printf(" %06X", (unsigned)c.rec[i]);
    printf("; its R %04X E %04X; our ones %u (v90d's %d), its 01010101 heard %d samples after our sequence 2's S; v90d's data %u bits\n",
           (unsigned)c.r_far, (unsigned)c.e_far, (unsigned)c.seq2.ones2, C12_ONES, (int)(z_at - s2_at), (unsigned)src.n);
    CHECK_EQ_I(c.c_sent[0], 7); CHECK_EQ_I(c.c_sent[4], 11);
    for (i = 0; i < 6; i++) CHECK(c.af_n[i] >= 4);
    CHECK_EQ_I(c.n_rec, 6);
    for (i = 0; i < c.n_rec; i++) CHECK_EQ_I(c.rec[i] & 0xFFFFFu, 0);
    CHECK_EQ_I(c.r_far, VFC_RATE_ALL); CHECK_EQ_I(c.e_far, VFC_E_14400);
    /* data mode to the end, or the answerer's cleardown heard in the last
     * second (v90d hung up after it), our carrier held after it (vfc.h
     * VFC_HOLD_MS) to the end or to its carrier's */
    if (heard_at >= 0) printf("  the answerer's cleardown heard at %.3f s, %.3f s before the end; the hold's end %.3f s (-1: on at the end)\n",
                              heard_at / 8000.0, (n - heard_at) / 8000.0, end_at < 0 ? -1.0 : end_at / 8000.0);
    CHECK(heard_at < 0 ? c.state == VFCC_DATA : heard_at >= n - 8000 && (c.state == VFCC_DATA || c.err == VFCC_ERR_CLEARDOWN));
    CHECK(c.rx_data_at > 0);
    CHECK(src.n > 200000);
    if (t0 < 0 || s2_at < 0 || re_at < 0) { free(x); free(s); free(y); return; }
    {
        /* what we send against what v90d sent (a sample or two later in
         * its recording), each piece at its own best shift; where our
         * ones are v90d's, the rest too: 01010101, R, E and its data, to
         * its cleardown */
        struct { const char *what; int a, len, m; } p[7];
        int k, np = 0, end = (heard_at >= 0 ? heard_at : n) - 400;
        double lead;
        p[np].what = "800 Hz"; p[np].a = t0; p[np].len = 2400; p[np++].m = 4;
        p[np].what = "marker"; p[np].a = t0 + 2528; p[np].len = 768; p[np++].m = 4;
        p[np].what = "probe";  p[np].a = t0 + 3296; p[np].len = 2400; p[np++].m = 4;
        p[np].what = "channel"; p[np].a = t0 + c.ch_at; p[np].len = c.quiet_at - c.ch_at - 40; p[np++].m = 32;
        p[np].what = "training 1"; p[np].a = t0 + c.t1_at; p[np].len = 16000; p[np++].m = 8;
        p[np].what = "sequence 2"; p[np].a = s2_at; p[np].len = re_at - s2_at - 20; p[np++].m = 8;
        if (c.seq2.ones2 == C12_ONES) { p[np].what = "on, data"; p[np].a = re_at - 20; p[np].len = end - (re_at - 20); p[np++].m = 8; }
        for (k = 0; k < np; k++) {
            double db = seg_db(s, ns, y, p[k].a, p[k].len, p[k].m, &sh);
            if (k == 0) sh800 = sh;
            if (k == 5) sh2 = sh;
            printf("  %-10s %6d samples from %6d: %.1f dB at %+d\n", p[k].what, p[k].len, p[k].a, db, sh);
            CHECK(db > 30);
            if (k == 6) CHECK_EQ_I(sh, sh2);
        }
        CHECK(sh800 >= 1 && sh800 <= 2);
        /* our 01010101 against v90d's, samples (7/3 a symbol): v90d's
         * sequence 2 sh2 samples later than ours, its ones C12_ONES. Within
         * a symbol: replayed, ours starts where the Courier's switch puts
         * it, not where v90d's did, and the Courier timed its 01010101
         * from v90d's (vfc_call.c Z_TO_RE) */
        lead = (c.seq2.ones2 - C12_ONES) * 7.0 / 6.0 - sh2;
        printf("  our 01010101 %+.2f samples against v90d's\n", lead);
        CHECK(lead > -7.0 / 3 && lead < 7.0 / 3);
    }
    free(x); free(s); free(y);
}

/* Our caller's choice at the onset + 11540 (VFCC_WATCH's end), with and
 * without V.8 to offer. The Courier at its defaults (ansam 1; es69,
 * 2026-12-09) sends ANSam with the ID under it, V.8 offered as well as
 * V.FC: with V.8 to offer we leave it to V.8 (VFCC_NONE: es69-we-call-best
 * went V.FC at 14400 live; es69-we-call-v34, where main missed the ID,
 * went V.8 then V.34 33600); with nothing else to offer, V.FC (#70). A
 * forced V.FC Courier (S54=128 S56=64, ansam 0) sends plain ANS with the
 * ID: V.FC either way. The vfc70 calls (5b93566 on the bench) are the
 * Courier's side only: v90d's calling mask had HST in it, which our
 * caller does not take (v90m_create: V90M_ENOTSUP), so no caller ran and
 * v90d sent busy tone (480 + 620 Hz) from 1.3 s; what the Courier sent
 * before it gave up on us (its ANS or ANSam and the ID) is what we hear
 * on any call to it, and decides here as on a call that runs */
static void decide_call(const char *dir, const char *name, int ansam)
{
    static vfc_call_t c;
    sink_t s = { NULL, 0, 0 };
    int16_t *x;
    int n, i, k, st[2] = { -1, -1 };
    x = load(dir, name, &n);
    printf("%s (the Courier %s, to our caller)\n", name, ansam ? "at its defaults" : "forced to V.FC");
    if (!x) { printf("  not found in %s: skipped\n", dir); return; }
    for (k = 0; k < 2; k++) {
        vfc_call_init(&c, 4096, get_one, put_bit, &s);
        c.v8_too = (uint8_t)k;
        for (i = 0; i < n && c.state == VFCC_WATCH; i++) (void)vfc_call_tick(&c, x[i]);
        st[k] = c.state;
        printf("  V.8 to offer %d: onset %d, ID %d, ANSam %d, reversals %d; %s at %d (onset + %d)\n", k, (int)c.onset, c.id_ok, c.ansam,
               c.rev_n, c.state == VFCC_800 ? "V.FC" : c.state == VFCC_NONE ? "not V.FC" : "?", i - 1, i - 1 - (int)c.onset);
        CHECK_EQ_I(c.id_ok, 1); CHECK_EQ_I(c.ansam, ansam);
        CHECK_EQ_I(i - 1 - c.onset, VFC_C_ONSET_TO_800);
    }
    CHECK_EQ_I(st[0], VFCC_800); CHECK_EQ_I(st[1], ansam ? VFCC_NONE : VFCC_800);
    free(x);
}

/* The far modem's cleardown (vfc_rx_data): a Courier hanging up in data
 * mode, heard by our answerer (vfc_ans, from the caller's 800 Hz) or our
 * caller (vfc_call, from the dial). It must be heard while its rate
 * sequence with no rate is on the line, from `from' (its first 4-point
 * symbol as read off the recording, vfc/README.md; or, where not read,
 * `gone' less 385 ms, a Courier's longest) to `gone' (its carrier's end,
 * the first 2 ms under 100 rms heard); then our carrier is held (vfc.h
 * VFC_HOLD_MS) until a 20 ms block after `gone' is quiet, and
 * VFC_HOLD_TAIL_MS more: the end within two blocks and 5 ms of `gone' and
 * the tail */
static void cleardown(const char *dir, const char *name, int caller, double from, double gone)
{
    static vfc_ans_t a;
    static vfc_call_t c;
    sink_t s = { NULL, 0, 0 };
    ansam_t ans;
    int n, i, started = 0, data_at = -1, heard_at = -1, end_at = -1, err = -1, s2_at = -1, z_at = -1;
    int16_t *x = load(dir, name, &n);
    printf("%s (its cleardown, to our %s)\n", name, caller ? "caller" : "answerer");
    if (!x) { printf("  not found in %s: skipped\n", dir); return; }
    if (caller) { vfc_call_init(&c, 4096, get_one, put_bit, &s); c.v8_too = 1; vfc_call_line(&c, 0, 14400); }
    else { vfc_ans_init(&a, 4096, get_one, put_bit, &s); vfc_ans_line(&a, 0, 14400); ansam_init(&ans, 8000, 4000, 1); }
    for (i = 0; i < n && end_at < 0; i++) {
        if (caller) {
            int st = c.state;
            int32_t due = c.due;
            (void)vfc_call_tick(&c, x[i]);
            if (st != VFCC_SEQ2 && c.state == VFCC_SEQ2) s2_at = i;
            if (z_at < 0 && c.state == VFCC_SEQ2 && due < 0 && c.due >= 0 && c.r_far == 0) z_at = i;
            if (data_at < 0 && vfc_call_data(&c)) data_at = i;
            if (heard_at < 0 && c.far_cd) heard_at = i;
            if (c.state == VFCC_FAILED) { end_at = i; err = c.err; }
        } else if (!started) {
            if (vfc_ans_watch(&a, x[i])) { vfc_ans_start(&a, &ans); started = 1; }
        } else {
            (void)vfc_ans_tick(&a, x[i]);
            if (data_at < 0 && vfc_ans_data(&a)) data_at = i;
            if (heard_at < 0 && a.far_cd) heard_at = i;
            if (a.state == VFCA_FAILED) { end_at = i; err = a.err; }
        }
    }
    printf("  data from %.3f s; heard at %.4f s, the end at %.4f s (error %d); its cleardown %.3f s to its carrier's end at %.4f s\n",
           data_at / 8000.0, heard_at / 8000.0, end_at / 8000.0, err, from, gone);
    CHECK(data_at > 0);
    CHECK(heard_at >= (int)(from * 8000) && heard_at <= (int)(gone * 8000));
    if (!caller) { CHECK_EQ_I(a.webtv, 0); CHECK_EQ_I(a.cx_n, 0); CHECK_EQ_I(a.t1_sw, 8628); }     /* a Courier: no mark (0.8.11) */
    if (caller) {
        /* our own calls: the Courier's 01010101 came where it came to
         * v90d's (4412-4414 samples after the caller's sequence 2's S),
         * so our ones are v90d's (vfc_call.c Z_TO_RE) */
        printf("  ANSam %d; its 01010101 heard %d samples after our sequence 2's S; our ones %u\n", c.ansam, z_at - s2_at, (unsigned)c.seq2.ones2);
        CHECK_EQ_I(c.ansam, 0);
        CHECK(z_at - s2_at >= 4412 && z_at - s2_at <= 4414);
        CHECK_EQ_I(c.seq2.ones2, C12_ONES);
    }
    if (end_at < 0) {
        /* the recording stops first (at our hang-up, some 40 ms after its
         * carrier's end): still holding there */
        printf("  the recording ends at %.4f s, in the hold\n", n / 8000.0);
        CHECK(n > (int)(gone * 8000) && n <= (int)(gone * 8000) + 8 * VFC_HOLD_TAIL_MS + 2 * 160 + 40);
    } else {
        CHECK_EQ_I(err, caller ? VFCC_ERR_CLEARDOWN : VFCA_ERR_CLEARDOWN);
        CHECK(end_at > (int)(gone * 8000) + 8 * VFC_HOLD_TAIL_MS && end_at <= (int)(gone * 8000) + 8 * VFC_HOLD_TAIL_MS + 2 * 160 + 40);
    }
    free(x);
}

/* (0.9.0) A Courier's retrain request on a recorded call (vfcrt-2 and -3,
 * 2026-12-11: its escape, then ATO1 from 10 s of idle PPP): the answerer
 * from the 800 Hz, our echo's delay measured and no ceiling, as the bench
 * answered (28800). Its carrier alone from onset (s) on, held until the
 * bench's own cleardown (its V.42 had given up) reached it; then its
 * answer to that: its reversal at rev (s), R offering every rate (FFC5)
 * and E with none (000A). Open loop: our answer, from its request heard,
 * goes nowhere, so what we must show is the request heard within 50 ms
 * of its onset, nothing else read off its carrier in the 25 to 28 s it
 * holds it, its R and E read after its reversal, and the E with no rate
 * taken as its cleardown (VFCA_ERR_CLEARDOWN) once its carrier has gone */
static void retrain(const char *dir, const char *name, double onset, double rev)
{
    static vfc_ans_t a;
    sink_t s = { NULL, 0, 0 };
    ansam_t ans;
    int n, i, started = 0, data_at = -1, rn_at = -1, cd_at = -1, end_at = -1, err = -1, rx_at = -1;
    int16_t *x = load(dir, name, &n);
    printf("%s (a retrain request of the caller's)\n", name);
    if (!x) { printf("  not found in %s: skipped\n", dir); return; }
    vfc_ans_init(&a, 4096, get_one, put_bit, &s); vfc_ans_line(&a, -1, 0);
    ansam_init(&ans, 8000, 4000, 1);
    for (i = 0; i < n && end_at < 0; i++) {
        if (!started) {
            if (vfc_ans_watch(&a, x[i])) { vfc_ans_start(&a, &ans); started = 1; }
            continue;
        }
        (void)vfc_ans_tick(&a, x[i]);
        if (data_at < 0 && vfc_ans_data(&a)) data_at = i;
        if (rn_at < 0 && a.state == VFCA_RN) rn_at = i;
        if (rx_at < 0 && a.rn_rx == 1) rx_at = i;
        if (cd_at < 0 && a.far_cd) cd_at = i;
        if (a.state == VFCA_FAILED) { end_at = i; err = a.err; }
    }
    printf("  data from %.3f s at %d; its request heard at %.4f s (its carrier alone from %.3f), %u heard; its reversal read at %.4f s"
           " (%.3f); its R %04X E %04X, its cleardown at %.4f s, the end at %.4f s (error %d, state %d, rn_rx %d, bits %u, last %016llX)\n",
           data_at / 8000.0, a.rate->bps, rn_at / 8000.0, onset, (unsigned)a.rn_n, rx_at / 8000.0, rev,
           (unsigned)a.rn_r, (unsigned)a.rn_e, cd_at / 8000.0, end_at / 8000.0, err, a.state, a.rn_rx, (unsigned)a.rn_bits,
           (unsigned long long)a.rn_win);
    CHECK(data_at > 0);
    CHECK_EQ_I(a.rate->bps, 28800);
    CHECK(rn_at >= (int)(onset * 8000) && rn_at <= (int)((onset + 0.05) * 8000));
    CHECK_EQ_I(a.rn_n, 1);
    CHECK(rx_at >= (int)(rev * 8000) && rx_at <= (int)((rev + 0.01) * 8000));
    CHECK_EQ_I(a.rn_r, VFC_RATE_ALL);
    CHECK_EQ_I(a.rn_e, VFC_E_NONE);
    CHECK(cd_at > rx_at && cd_at <= (int)((rev + 0.04) * 8000));
    CHECK_EQ_I(err, VFCA_ERR_CLEARDOWN);
    free(x);
}

/* The start-up's estimate of the line on a recorded call (vfc_line_db10),
 * our echo's delay measured (ecdly), no ceiling: what we would offer in R.
 * Only the start-up: our R differs from the one recorded from there, and
 * the other end's E with it. The replays above run as the recorded ends
 * did (the delay 0, 14400): from data mode on, what we send (ones) is not
 * what was sent (V.42), and a canceller that reaches the echo (34 ms on
 * the bench) takes from what is heard the echo of what we send, not of
 * what is in the recording */
static void estimate(const char *dir, const char *name, int caller)
{
    static vfc_ans_t a;
    static vfc_call_t c;
    sink_t s = { NULL, 0, 0 };
    ansam_t ans;
    int n, i, started = 0, line, delay;
    unsigned r;
    int16_t *x = load(dir, name, &n);
    printf("%s (the start-up's estimate, our %s)\n", name, caller ? "caller" : "answerer");
    if (!x) { printf("  not found in %s: skipped\n", dir); return; }
    static ecdly_t ecd;
    if (caller) { vfc_call_init(&c, 4096, get_one, put_bit, &s); c.v8_too = 1; vfc_call_ecd(&c, &ecd); }
    else { vfc_ans_init(&a, 4096, get_one, put_bit, &s); ansam_init(&ans, 8000, 4000, 1); }
    for (i = 0; i < n; i++) {
        if (caller) {
            (void)vfc_call_tick(&c, x[i]);
            if (c.state == VFCC_SEQ2 || c.state == VFCC_FAILED) break;
        } else if (!started) {
            if (vfc_ans_watch(&a, x[i])) { vfc_ans_start(&a, &ans); started = 1; }
        } else {
            (void)vfc_ans_tick(&a, x[i]);
            if (a.state == VFCA_SEQ2 || a.state == VFCA_FAILED) break;
        }
    }
    line = caller ? c.line_db10 : a.line_db10;
    delay = caller ? c.ecd->delay : a.ecd.delay;
    r = caller ? c.r_ours : a.r_ours;
    printf("  at %.3f s: our echo %d samples back, the line %.1f dB, our R %04X (to %u)\n", i / 8000.0, delay,
           line / 10.0, r, vfc_rate_best(r)->bps);
    free(x);
    CHECK(i < n);
    /* a Courier's frames: no WebTV's mark, our training 1 a Courier's (0.8.11) */
    if (!caller) { CHECK_EQ_I(a.webtv, 0); CHECK_EQ_I(a.cx_n, 0); CHECK_EQ_I(a.t1_sw, 8628); }
}

int main(void)
{
    const char *dir = getenv("VFC_CAPS"), *ref = getenv("VFC_REF");
    if (!dir) dir = "../test/fixtures/extra";
    references(ref ? ref : dir);
    replay(dir, "vfc-p8-call1-2026-12-08.cap", 500);
    replay(dir, "vfc-p9-call1-2026-12-08.cap", 500);
    /* our synthesised start-up live (spec 0): its caller's C2 is not spec
     * 10's (frame bits 19 and 35) */
    replay(dir, "vfc-p10-call1-2026-12-08.cap", 500);
    p10_sent(dir, "vfc-p10-call1-2026-12-08.cap");
    c12_call(dir, "vfc-c12-1-2026-12-08.cap");
    c12_call(dir, "vfc-c12-2-2026-12-08.cap");
    c12_call(dir, "vfc-c12-3-2026-12-08.cap");
    c12_call(dir, "vfc-c12-4-2026-12-08.cap");
    c12_call(dir, "vfc-c12-5-2026-12-08.cap");
    decide_call(dir, "es69-we-call-best-2026-12-09.cap", 1);
    decide_call(dir, "es69-we-call-v34-2026-12-09.cap", 1);
    decide_call(dir, "vfc70-we-call-defaults-2026-12-09.cap", 1);
    decide_call(dir, "vfc70-we-call-vfc-1-2026-12-09.cap", 0);
    decide_call(dir, "vfc70-we-call-vfc-2-2026-12-09.cap", 0);
    estimate(dir, "vfc-p8-call1-2026-12-08.cap", 0);
    estimate(dir, "vfc-p9-call1-2026-12-08.cap", 0);
    estimate(dir, "vfc-p10-call1-2026-12-08.cap", 0);
    estimate(dir, "vfc-c12-1-2026-12-08.cap", 1);
    estimate(dir, "vfc-c12-2-2026-12-08.cap", 1);
    {
        /* the #72 bench calls, each rate both ways (built from 9f9e8dd,
         * our ceiling at the rate): the start-up's estimate on each, with
         * no ceiling here (the rates the line would have offered) */
        static const char *const r[] = { "full", "28800", "26400", "24000", "21600", "19200", "16800" };
        char name[96];
        unsigned k;
        for (k = 0; k < sizeof r / sizeof r[0]; k++) {
            snprintf(name, sizeof name, "vfc72L-%s-courier-calls-2026-12-09.cap", r[k]); estimate(dir, name, 0);
            snprintf(name, sizeof name, "vfc72L-%s-we-call-2026-12-09.cap", r[k]); estimate(dir, name, 1);
        }
    }
    cleardown(dir, "vfc2-courier-calls-1-2026-12-09.cap", 0, 62.257, 62.5825);
    cleardown(dir, "vfc3-we-call-1-2026-12-09.cap", 1, 42.734, 43.1200);
    /* the hold's calls (vfc.h VFC_HOLD_MS): the Courier's cleardown first,
     * our carrier gone at the hearing, 2 and 3 BLERs (courier-calls) */
    cleardown(dir, "vfc75-courier-calls-1-2026-12-09.cap", 0, 62.5755 - 0.385, 62.5755);
    cleardown(dir, "vfc75-courier-calls-2-2026-12-09.cap", 0, 62.7145 - 0.385, 62.7145);
    cleardown(dir, "vfc75-we-call-1-2026-12-09.cap", 1, 43.1175 - 0.385, 43.1175);
    cleardown(dir, "vfc75-we-call-2-2026-12-09.cap", 1, 43.1265 - 0.385, 43.1265);
    /* with the hold and no tail (540b87e): ours went 30 to 40 ms after its,
     * 0, 0, 1 and 0 BLERs; here our echo stays in what was heard */
    cleardown(dir, "vfcbye-courier-calls-1-2026-12-09.cap", 0, 62.5345 - 0.385, 62.5345);
    cleardown(dir, "vfcbye-courier-calls-2-2026-12-09.cap", 0, 62.4905 - 0.385, 62.4905);
    cleardown(dir, "vfcbye-we-call-1-2026-12-09.cap", 1, 42.8125 - 0.385, 42.8125);
    cleardown(dir, "vfcbye-we-call-2-2026-12-09.cap", 1, 42.8055 - 0.385, 42.8055);
    /* (0.9.0) its retrain request (vfc/README.md, "A retrain of the Courier's") */
    retrain(dir, "vfcrt-2-retrain-2026-12-11.cap", 32.465, 57.470);
    retrain(dir, "vfcrt-3-retrain-2026-12-11.cap", 30.950, 58.930);
    T_REPORT("vfc test_replay");
}
