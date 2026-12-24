/* v90d/vfc: the caller (vfc_call) in a whole call over sim/v32line against
 * the answerer (vfc_ans), both directions to data mode: our watch finds the
 * answer tone's onset and its ID, our 800 Hz goes out 11,540 samples after
 * the onset to the sample (spec 10 row 2), the answerer's start-up and A
 * frames are heard, its sequence 2's records read as zero, and the data
 * both ways is checked bit for bit. A mixed-mode caller requires the ID. */
#include <math.h>
#include "test.h"
#include "vfc_call.h"
#include "vfc_ans.h"
#include "v32line.h"

#define FS 8000
#define NBITS 60000

typedef struct { uint32_t s; uint32_t n; } src_t;
static int src_bit(void *u) { src_t *g = u; g->s = g->s * 1103515245u + 12345u; g->n++; return (int)(g->s >> 30 & 1u); }
typedef struct { uint8_t *b; uint32_t n, max; } sink_t;
static void sink_bit(void *u, int bit) { sink_t *s = u; if (s->n < s->max) s->b[s->n] = (uint8_t)bit; s->n++; }
typedef struct { src_t g; sink_t s; } io_t;
static int io_get(void *u) { return src_bit(&((io_t *)u)->g); }
static void io_put(void *u, int bit) { sink_bit(&((io_t *)u)->s, bit); }

/* the caller's side of the line: its sample count, and where its 800 Hz began */
#define HEARD (2 * FS)
typedef struct { vfc_call_t *c; int32_t n, at800; int16_t heard[HEARD]; } cside_t;
static double caller_tick(void *u, double rxd)
{
    cside_t *cs = u;
    long q = lrint(rxd);
    int16_t x = (int16_t)(q > 32767 ? 32767 : q < -32768 ? -32768 : q), y;
    if (cs->n < HEARD) cs->heard[cs->n] = x;
    y = vfc_call_tick(cs->c, x);
    if (cs->at800 < 0 && cs->c->state == VFCC_800) cs->at800 = cs->n;
    cs->n++;
    return y;
}

static int compare(const uint8_t *got, uint32_t n_got, uint32_t seed, uint32_t n, int *checked)
{
    src_t g = { seed, 0 };
    uint32_t i;
    int bad = 0;
    *checked = 0;
    for (i = 0; i < n && i < n_got; i++) {
        int b = src_bit(&g);
        if (i >= 25) { bad += got[i] != b; (*checked)++; }
    }
    return bad;
}

/* rev: the answer tone's reversal period (0 the default); max_c, max_a:
 * each end's ceiling (vfc_*_line; 0 none); want: the rate both must
 * choose */
typedef struct { const char *name; double echo_db, c_echo_db, noise, foff, ppm; int mulaw, delay, no_id, ansam, rev, max_c, max_a, want; } call_case;

static void test_call(const call_case *cc)
{
    static vfc_call_t c;
    static vfc_ans_t v;
    static v32line_t line;
    static uint8_t got_a[NBITS + 100], got_c[NBITS + 100];
    static io_t io, cio;
    static cside_t cs;
    v32line_cfg cfg;
    ansam_t ans;
    int16_t a_tx = 0;
    int32_t n, data_n = -1, end = 40 * FS, tone_at = -1;
    int started = 0, bad_a, bad_c, chk_a, chk_c, i;
    cs.c = &c; cs.n = 0; cs.at800 = -1;
    printf("call %s: echo %.0f / %.0f dB, noise %.0f dBm0, %.1f Hz, %.0f ppm, %s, delay %d%s; ceilings %d / %d\n",
           cc->name, cc->echo_db, cc->c_echo_db, cc->noise, cc->foff, cc->ppm, cc->mulaw ? "mu-law" : "linear", cc->delay,
           cc->no_id ? ", no ID" : "", cc->max_c, cc->max_a);
    if (cc->rev) printf("  the tone reversed every %d ms\n", cc->rev * 1000 / FS);
    cio.g.s = 0xCA11u; cio.g.n = 0; cio.s.b = got_c; cio.s.n = 0; cio.s.max = NBITS;
    static ecdly_t ecd;
    vfc_call_init(&c, 4096, io_get, io_put, &cio);
    vfc_call_ecd(&c, &ecd);
    io.g.s = 0x5EED1u; io.g.n = 0; io.s.b = got_a; io.s.n = 0; io.s.max = NBITS;
    vfc_ans_init(&v, 4096, io_get, io_put, &io);
    if (cc->max_c) vfc_call_line(&c, -1, cc->max_c);
    if (cc->max_a) vfc_ans_line(&v, -1, cc->max_a);
    memset(&cfg, 0, sizeof cfg);
    cfg.loss_db = 6; cfg.delay = cc->delay; cfg.mulaw = cc->mulaw;
    cfg.near_db = cc->echo_db; cfg.c_near_db = cc->c_echo_db; cfg.far_db = cfg.c_far_db = 300;
    cfg.noise_a_dbm0 = cfg.noise_c_dbm0 = cc->noise;
    cfg.freq_offset = cc->foff; cfg.ppm = cc->ppm; cfg.seed = 3;
    v32line_init(&line, &cfg);
    ansam_init(&ans, FS, 4000, 1);
    if (!cc->ansam) ansam_plain(&ans);
    if (cc->rev) ans.rev_period = cc->rev;
    for (n = 0; n < end; n++) {
        int16_t a_rx;
        /* the answerer: 0.5 s of silence, then its tone (and the ID) */
        if (n < FS / 2) { a_rx = v32line_tick(&line, 0, caller_tick, &cs); continue; }
        if (tone_at < 0) tone_at = n;
        a_rx = v32line_tick(&line, a_tx, caller_tick, &cs);
        if (!started) {
            ansam_run(&ans, &a_tx, 1);
            if (!cc->no_id) a_tx = (int16_t)(a_tx + vfc_ans_id(&v));
            if (vfc_ans_watch(&v, a_rx)) { vfc_ans_start(&v, &ans); started = 1; }
            if (cc->no_id && n > tone_at + 3 * FS) break;
            continue;
        }
        a_tx = vfc_ans_tick(&v, a_rx);
        if (data_n < 0 && vfc_ans_data(&v) && vfc_call_data(&c)) { data_n = n; end = n + 6 * FS; }
        if (v.state == VFCA_FAILED || c.state == VFCC_FAILED) break;
    }
    if (cc->no_id) {
        printf("  caller: state %d, onset %d, ID %d; the answerer heard no 800 Hz: %d\n", c.state, (int)c.onset, c.id_ok, !started);
        CHECK_EQ_I(c.state, VFCC_NONE);
        CHECK(c.onset >= 0);
        CHECK(!started);
        return;
    }
    {
        /* the tone as heard: its first sample over a tenth of its peak (the
         * line's filters and resampler delay it past cc->delay); the 800 Hz
         * 11,540 samples after the onset found, to the sample */
        int32_t k, pk = 0, first = -1;
        for (k = 0; k < HEARD; k++) if (abs(cs.heard[k]) > pk) pk = abs(cs.heard[k]);
        for (k = 0; k < HEARD && first < 0; k++) if (abs(cs.heard[k]) > pk / 10) first = k;
        printf("  caller: state %d err %d; onset %d (the tone sent at %d, heard from %d), 800 Hz at %d (+%d); reversals %d\n",
               c.state, c.err, (int)c.onset, tone_at, first, cs.at800, cs.at800 - (int)c.onset, c.rev_n);
        CHECK_EQ_I(c.rev_n, 3);     /* the third before our 800 Hz, at 1.35 s or 1.425 s */
        CHECK_EQ_I(cs.at800 - c.onset, VFC_C_ONSET_TO_800);
        CHECK(c.onset - first >= -1 && c.onset - first <= 1);
    }
    printf("  frames sent C0-C4 x %d %d %d %d %d; heard A0-A6 x", c.c_sent[0], c.c_sent[1], c.c_sent[2], c.c_sent[3], c.c_sent[4]);
    for (i = 0; i < 7; i++) printf(" %d", c.af_n[i]);
    printf(", other %d\n", c.af_other);
    for (i = 0; i < 7; i++) { CHECK_EQ_I(c.af[i], vfc_a8_fixed[i]); CHECK(c.af_n[i] >= (i == 6 ? 1 : 4)); }
    CHECK_EQ_I(c.c_sent[1], 4); CHECK_EQ_I(c.c_sent[2], 4); CHECK_EQ_I(c.c_sent[3], 4); CHECK_EQ_I(c.c_sent[4], 11);
    /* the answerer: our frames, decoded for its log */
    for (i = 0; i < 5; i++) { CHECK_EQ_I(v.cf[i], vfc_c8_fixed[i]); CHECK(v.cf_n[i] >= 4); }
    printf("  its records %d:", c.n_rec);
    for (i = 0; i < c.n_rec; i++) printf(" %06X", (unsigned)c.rec[i]);
    printf("; its R %04X E %04X; ours ones %u\n", (unsigned)c.r_far, (unsigned)c.e_far, (unsigned)c.seq2.ones2);
    printf("  the line's estimate: caller %.1f dB, answerer %.1f dB; the rate %u / %u\n",
           c.line_db10 / 10.0, v.line_db10 / 10.0, (unsigned)c.rate->bps, (unsigned)v.rate->bps);
    CHECK_EQ_I(c.n_rec, 6); CHECK_EQ_I(c.rec_bad, 0);
    for (i = 0; i < 6; i++) CHECK_EQ_I(c.rec[i] & 0xFFFFFu, 0);
    /* each R the rates its end's estimate meets under its ceiling; the
     * fastest in both, each E naming it */
    CHECK_EQ_I(c.r_far, vfc_r_of(vfc_rates_for(v.line_db10, cc->max_a)));
    CHECK_EQ_I(v.r_far, vfc_r_of(vfc_rates_for(c.line_db10, cc->max_c)));
    CHECK(c.rate == vfc_rate_best(c.r_far & v.r_far)); CHECK(v.rate == c.rate);
    CHECK_EQ_I(c.e_far, vfc_e_of(c.rate)); CHECK_EQ_I(v.e_far, vfc_e_of(c.rate));
    CHECK_EQ_I(c.rate->bps, cc->want);
    printf("  data at %.2f s; caller %.1f dB, answerer %.1f dB; shell errors %u / %u, violations %u / %u\n",
           data_n / (double)FS, vfc_call_snr_db10(&c) / 10.0, vfc_ans_snr_db10(&v) / 10.0,
           (unsigned)c.rx.shell_bad, (unsigned)v.rx.shell_bad, (unsigned)c.rx.viol, (unsigned)v.rx.viol);
    CHECK_EQ_I(c.state, VFCC_DATA); CHECK_EQ_I(v.state, VFCA_DATA);
    CHECK(data_n > 0);
    bad_a = compare(got_a, io.s.n, 0xCA11u, NBITS, &chk_a);
    bad_c = compare(got_c, cio.s.n, 0x5EED1u, NBITS, &chk_c);
    printf("  caller -> answerer: %d of %d bits wrong; answerer -> caller: %d of %d bits wrong\n", bad_a, chk_a, bad_c, chk_c);
    CHECK(chk_a > 40000); CHECK(chk_c > 40000);
    CHECK_EQ_I(bad_a, 0); CHECK_EQ_I(bad_c, 0);
    CHECK_EQ_I(c.rx.shell_bad, 0); CHECK_EQ_I(v.rx.shell_bad, 0);
}

/* The no-ID exception requires an explicit V.FC-only caller and plain
 * unreversed ANS. Model two equal-strength 100 ms bursts 332.5 ms apart. */
static void test_plain(void)
{
    static vfc_call_t c;
    int i, n;
    for (i = 0; i < 4; i++) {
        ansam_t a;
        vfc_call_init(&c, 4096, NULL, NULL, NULL);
        c.vfc_only = i != 0;
        ansam_init(&a, FS, 4000, i == 1);
        if (i != 2) ansam_plain(&a);
        for (n = 0; n < 13000 && c.state == VFCC_WATCH; n++) {
            int16_t x = 0;
            if (n >= 400) ansam_run(&a, &x, 1);
            vfc_call_tick(&c, x);
        }
        CHECK_EQ_I(c.id_ok, 0);
        CHECK_EQ_I(c.state, i == 3 ? VFCC_800 : VFCC_NONE);
    }
    for (n = 0; n < 6000; n++) {
        int16_t x = 0;
        if ((n >= 800 && n < 1600) || (n >= 3460 && n < 4260)) {
            double t = 6.283185307179586 * (n % 20) / FS;
            x = (int16_t)(1800 * (cos(2000*t) + cos(2800*t)));
        }
        vfc_call_tick(&c, x);
    }
    CHECK(c.mark_at >= 800 && c.mark_at < 1000);
    CHECK(c.alt_at >= 3460 && c.alt_at < 3660);
    CHECK(c.ch_at > c.alt_at);
    CHECK(!vfc_call_data(&c));
}

int main(void)
{
    static const call_case calls[] = {
        { "clean",   300, 300, -70, 0.0,   0, 0,  40, 0, 0, 0, 0, 0, 28800 },
        /* 26.7 dB: 19200 (vfc_need_db10 25.8 dB), not 21600 (27.9) */
        { "a line",   25,  25, -50, 2.0, -20, 1, 120, 0, 0, 0, 0, 0, 19200 },
        { "echo",     25,  12, -50, 0.0,   0, 1, 120, 0, 0, 0, 0, 0, 19200 },     /* our hybrid only 12 dB down */
        { "no ID",   300, 300, -70, 0.0,   0, 0,  40, 1, 0, 0, 0, 0, 0 },
        { "ANSam",    25,  25, -50, 0.0,   0, 1, 120, 0, 1, 0, 0, 0, 19200 },  /* V.8's tone: its AM and reversals over the ID */
        { "ANSam late", 25, 25, -50, 0.0,  0, 1, 120, 0, 1, 3800, 0, 0, 19200 },  /* V.25's slowest reversals: the third at 1.425 s (issue #70) */
        { "ANS late", 25,  25, -50, 1.0,  20, 1, 120, 0, 0, 3800, 0, 0, 19200 },
        /* the ceilings: the answerer's, the caller's, both */
        { "answerer to 21600", 25, 25, -65, 1.0, 10, 0, 120, 0, 0, 0, 0, 21600, 21600 },
        { "caller to 16800",   25, 25, -65, 1.0, 10, 0, 120, 0, 0, 0, 16800, 0, 16800 },
        { "both, 26400 / 24000", 25, 25, -65, 1.0, 10, 0, 120, 0, 0, 0, 26400, 24000, 24000 },
    };
    unsigned i;
    for (i = 0; i < sizeof calls / sizeof calls[0]; i++) test_call(&calls[i]);
    /* each rate both ways: both ends held to it, a line with offsets, echo
     * and 34 ms each way (the caller's S watch: vfc_call.c RX_S_FROM) */
    for (i = 0; i < VFC_NRATES; i++) {
        call_case cc = { "at", 25, 25, -65, -1.5, -15, 0, 272, 0, 0, 0, 0, 0, 0 };
        cc.max_c = cc.max_a = cc.want = vfc_rates[i].bps;
        test_call(&cc);
    }
    test_plain();
    T_REPORT("vfc test_call");
}
