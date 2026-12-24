/* v90d/vfc: the answerer (vfc_ans) in a whole call over sim/v32line, both
 * directions to data mode, against sim/vfccall (the test caller: its 800 Hz
 * under our answer tone and ID, its 1025 Hz channel with its frames C0-C4,
 * then its training 1, sequence 2 and data). Our start-up must decode its
 * frames for the log and send the fixed A0-A6 whatever they are (spec 4.2),
 * as the test caller decodes them; data both ways is checked bit for bit.
 * Each rate (the test caller set to it: vfccall_rate), and the caller's E
 * for a rate over our ceiling (VFCA_ERR_BAD_E). (test_call runs the
 * library's own caller, vfc_call, against it.) */
#include "test.h"
#include "vfc_ans.h"
#include "v32line.h"
#include "vfccall.h"
#include "probe.h"

#define FS 8000
#define NBITS 60000

/* the data both ways: an LCG's bits, and a sink */
typedef struct { uint32_t s; uint32_t n; } src_t;
static int src_bit(void *u) { src_t *g = u; g->s = g->s * 1103515245u + 12345u; g->n++; return (int)(g->s >> 30 & 1u); }
typedef struct { uint8_t *b; uint32_t n, max; } sink_t;
static void sink_bit(void *u, int bit) { sink_t *s = u; if (s->n < s->max) s->b[s->n] = (uint8_t)bit; s->n++; }
/* each end's: one user pointer for both */
typedef struct { src_t g; sink_t s; } io_t;
static int io_get(void *u) { return src_bit(&((io_t *)u)->g); }
static void io_put(void *u, int bit) { sink_bit(&((io_t *)u)->s, bit); }

/* mute_caller: silence the caller from training 1 or later (it runs on).
 * (0.8.13) decoy: once started (decoy_n 0), a burst over the caller's
 * line that looks like a training 1's start, S and S-bar, then DECOY_JUNK
 * symbols of no training (what a lock can be taken on and fail) */
static int mute_caller;
/* (0.8.13) the test caller's 800 Hz reversed this many samples before its
 * end (vfccall_t.rev800; 0 none) */
static int rev800;
#define DECOY_JUNK 1000
static int decoy_n = -1;
static vfc_mod_t decoy_mod;
static vfc_trn_t decoy_trn;
static uint32_t decoy_seed;
static int16_t decoy_tick(void)
{
    if (decoy_n < 0) return 0;
    if (decoy_n == 0) { vfc_mod_init(&decoy_mod, 2053); vfc_trn_init(&decoy_trn, V34_GPC, VFC_S1_LEN); decoy_seed = 0xDEC0u; }
    while (vfc_mod_want(&decoy_mod)) {
        if (decoy_n < VFC_S1_LEN + VFC_SBAR_LEN) vfc_mod_push_q(&decoy_mod, vfc_trn_next(&decoy_trn, 3));
        else if (decoy_n < VFC_S1_LEN + VFC_SBAR_LEN + DECOY_JUNK) {
            decoy_seed = decoy_seed * 1103515245u + 12345u;
            vfc_mod_push_q(&decoy_mod, decoy_seed >> 30);
        } else vfc_mod_push(&decoy_mod, 0, 0);
        decoy_n++;
    }
    return vfc_mod_out(&decoy_mod);
}
static double caller_tick(void *u, double rxd)
{
    long q = lrint(rxd);
    int16_t y = vfccall_tick(u, (int16_t)(q > 32767 ? 32767 : q < -32768 ? -32768 : q));
    y = (int16_t)(y + decoy_tick());
    return mute_caller && ((const vfccall_t *)u)->stage > 0 ? 0 : y;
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

/* echo_db: our hybrid's echo; c_echo_db the caller's (sim/vfccall has no canceller) */
/* rate: the test caller's (0: 14400); max: our ceiling (vfc_ans_line; 0
 * none); peer: the test caller as it is (a Courier's layout), in a WebTV's
 * (vfccall_webtv), with no E in its sequence 2 (we end VFCA_ERR_NO_E), or
 * with no switch in its training 1 (VFCA_ERR_NO_SWITCH); a WebTV with
 * our adaptation off (vfc_ans_webtv 0: our switch a Courier's, which its
 * receiver, trained to 7936, never finds: no training 1 from it,
 * VFCA_ERR_NO_S); a Courier sending a WebTV's mark, our adaptation off
 * (our switch a Courier's again, the call through). (0.8.12) A WebTV that
 * trains after us (vfccall_late, as two field calls' did), 6 or 12 dB
 * quieter than our caller, its E LATE_ABS symbols late (some 6 s after its
 * switch), and the same box unheard from its training 1 on (we must not
 * hear an S in our echo and the noise: VFCA_ERR_NO_S), and one with no E
 * (VFCA_ERR_NO_E at its switch + E_AFTER_SW_WEBTV) */
enum { PEER_COURIER, PEER_WEBTV, PEER_NO_E, PEER_NO_SWITCH, PEER_WEBTV_OFF, PEER_MARK_OFF,
       PEER_LATE, PEER_LATE_12, PEER_LATE_SILENT, PEER_LATE_NO_E, PEER_RETRY, PEER_MESSAGE, PEER_STUCK,
       PEER_PLAIN_LATE, PEER_PLAIN_LATE_OFF, PEER_DECOY, PEER_DECOY_OFF };
/* (0.8.13) a caller in a Courier's layout and frames, no mark, that
 * trains after us and sends its E late (as D-Modem trains, on a local SIP
 * call): our late waits by its S in our silence, not by a mark; our
 * adaptations off (VFCA_ERR_NO_E at its switch + 3700). And the same 1.2
 * s later still, a decoy (decoy_tick) 100 ms after our zeros: the lock on
 * the decoy dropped and the caller's own S heard; off: the decoy's lock
 * kept and the call lost */
static int plain_late(int peer) { return peer >= PEER_PLAIN_LATE; }
static int adapt_off(int peer) { return peer == PEER_PLAIN_LATE_OFF || peer == PEER_DECOY_OFF; }
#define LATE_ABS 18000
static int late(int peer) { return peer == PEER_RETRY || peer == PEER_MESSAGE || peer == PEER_STUCK || peer == PEER_LATE || peer == PEER_LATE_12 || peer == PEER_LATE_SILENT || peer == PEER_LATE_NO_E; }
typedef struct { const char *name; double echo_db, c_echo_db, noise, foff, ppm; int mulaw, delay, off3429, rate, max, peer; } call_case;

/* the frame a WebTV sends after its C3 (sim/vfccall.c) */
#define WEBTV_CX 0x1700E08u

static void print_bits(uint32_t b) { int i; for (i = 0; i < 25; i++) putchar('0' + (int)((b >> i) & 1u)); }

static void test_offer(const call_case *cc, unsigned expected_r)
{
    static vfccall_t c;
    static vfc_ans_t v;
    static v32line_t line;
    static uint8_t got_a[NBITS + 100], got_c[NBITS + 100];
    static io_t io, cio;
    v32line_cfg cfg;
    ansam_t ans;
    int16_t a_tx = 0;
    int32_t n, data_n = -1, end = 40 * FS;
    int started = 0, bad_a, bad_c, chk_a, chk_c;
    const vfc_rate_t *want = cc->rate ? vfc_rate_of_bps(cc->rate) : VFC_R14400;
    printf("call %s: echo %.0f / %.0f dB, noise %.0f dBm0, %.1f Hz, %.0f ppm, %s, delay %d; the caller's rate %u, our ceiling %d\n",
           cc->name, cc->echo_db, cc->c_echo_db, cc->noise, cc->foff, cc->ppm, cc->mulaw ? "mu-law" : "linear", cc->delay,
           (unsigned)want->bps, cc->max);
    cio.g.s = 0xCA11u; cio.g.n = 0; cio.s.b = got_c; cio.s.n = 0; cio.s.max = NBITS;
    vfccall_init(&c, io_get, io_put, &cio);
    vfccall_rate(&c, want);
    if (cc->peer == PEER_WEBTV || cc->peer == PEER_WEBTV_OFF || late(cc->peer)) vfccall_webtv(&c);
    if (late(cc->peer)) {
        vfccall_late(&c, LATE_ABS);
        c.tx_gain = cc->peer == PEER_LATE_12 ? 1029 : 2053;    /* -12 dB, -6 dB */
    }
    if (cc->peer == PEER_RETRY || cc->peer == PEER_MESSAGE || cc->peer == PEER_STUCK) {
        vfccall_late(&c, 2174);
        c.s2.ones2 = 8;
        c.wait_sync = cc->peer == PEER_RETRY ? 2 : cc->peer == PEER_MESSAGE ? 3 : 4;
    }
    mute_caller = cc->peer == PEER_LATE_SILENT;
    c.rev800 = rev800;
    decoy_n = -1;
    if (plain_late(cc->peer)) {
        vfccall_late(&c, LATE_ABS);
        c.tx_gain = 2053;
        if (cc->peer == PEER_DECOY || cc->peer == PEER_DECOY_OFF) c.t1_wait = 1200 * 8;
    }
    if (cc->peer == PEER_MARK_OFF) { c.cx = WEBTV_CX; c.cx_reps = 5; }
    if (cc->peer == PEER_NO_E || cc->peer == PEER_LATE_NO_E) c.s2.e_reps = 0;
    if (cc->peer == PEER_NO_SWITCH) c.t1_sw = INT32_MAX;
    /* 3429 off: C0's frame bits 28 and 36 flip (spec 4.2); and a C2 as the
     * Courier sent it in vfc-p10 (frame bits 19 and 35 flipped) */
    if (cc->off3429) { c.c_cf[0] ^= 1u << (28 - 15) | 1u << (36 - 15); c.c_cf[2] ^= 1u << (19 - 15) | 1u << (35 - 15); }
    io.g.s = 0x5EED1u; io.g.n = 0; io.s.b = got_a; io.s.n = 0; io.s.max = NBITS;
    vfc_ans_init(&v, 4096, io_get, io_put, &io);
    if (cc->max) vfc_ans_line(&v, -1, cc->max);
    if (cc->peer == PEER_WEBTV_OFF || cc->peer == PEER_MARK_OFF || adapt_off(cc->peer)) vfc_ans_webtv(&v, 0);
    memset(&cfg, 0, sizeof cfg);
    cfg.loss_db = 6; cfg.delay = cc->delay; cfg.mulaw = cc->mulaw;
    cfg.near_db = cc->echo_db; cfg.c_near_db = cc->c_echo_db; cfg.far_db = cfg.c_far_db = 300;
    cfg.noise_a_dbm0 = cfg.noise_c_dbm0 = cc->noise;
    cfg.freq_offset = cc->foff; cfg.ppm = cc->ppm; cfg.seed = 3;
    v32line_init(&line, &cfg);
    ansam_init(&ans, FS, 4000, 1);
    ansam_plain(&ans);
    for (n = 0; n < end; n++) {
        int16_t a_rx = v32line_tick(&line, a_tx, caller_tick, &c);
        if (!started) {
            ansam_run(&ans, &a_tx, 1);
            a_tx = (int16_t)(a_tx + vfc_ans_id(&v));
            if (vfc_ans_watch(&v, a_rx)) { vfc_ans_start(&v, &ans); started = 1; }
            continue;
        }
        a_tx = vfc_ans_tick(&v, a_rx);
        if ((cc->peer == PEER_DECOY || cc->peer == PEER_DECOY_OFF) && decoy_n < 0 && v.state == VFCA_WAIT && v.t == 800) decoy_n = 0;
        if (data_n < 0 && vfc_ans_data(&v)) { data_n = n; end = n + 6 * FS; }
        if (v.state == VFCA_FAILED) break;
    }
    if (rev800) {
        /* (0.8.13) its reversal heard (adaptations on) and our answer
         * tone ended and our marker placed by it; or not watched (off) */
        int on = !(cc->peer == PEER_WEBTV_OFF || cc->peer == PEER_MARK_OFF || adapt_off(cc->peer));
        printf("  its 800 Hz reversed %d samples before its end: %s, by 16 either side at %d, by 40 at %d\n", rev800,
               v.rev_st == VFC_REV_PLACED ? "heard, our marker placed" : v.rev_st == VFC_REV_HEARD ? "heard, not placed" : "not heard",
               (int)v.rev_fast, (int)v.rev_at);
        CHECK_EQ_I(v.rev_st, on ? VFC_REV_PLACED : VFC_REV_WATCH);
        if (on) CHECK(v.rev_at - v.rev_fast >= -2 && v.rev_at - v.rev_fast <= 2);
    }
    printf("  answerer: state %d err %d, caller's R %04X E %04X, ours %04X (the line %.1f dB), data at %.2f s, %.1f dB; %u shell errors, %u trellis violations\n",
           v.state, v.err, (unsigned)v.r_far, (unsigned)v.e_far, (unsigned)v.r_ours, v.line_db10 / 10.0, data_n / (double)FS,
           vfc_ans_snr_db10(&v) / 10.0, (unsigned)v.rx.shell_bad, (unsigned)v.rx.viol);
    {
        /* a WebTV's mark (its frame with C0's step code after C3) and our
         * training 1's switch: at its receiver's symbol 7936 (our 8373)
         * when heard and on, else 8191 (8628); as the test caller's
         * receiver heard it in its bits */
        int mark = cc->peer == PEER_WEBTV || cc->peer == PEER_WEBTV_OFF || cc->peer == PEER_MARK_OFF || late(cc->peer);
        int adapted = cc->peer == PEER_WEBTV || late(cc->peer);
        printf("  the mark: %s (", v.webtv ? "heard" : "none"); print_bits(v.cx);
        printf(" x%d), C0 %s a WebTV's; our switch at its receiver's symbol %d, heard there at %d\n", v.cx_n,
               v.cf[0] == VFC_C0_WEBTV ? "is" : "not", (int)v.t1_sw - (VFC_S1_LEN + VFC_SBAR_LEN), (int)c.ours_sw);
        CHECK_EQ_I(v.webtv, mark);
        CHECK_EQ_I(v.cx, mark ? WEBTV_CX : 0u);
        CHECK(mark ? v.cx_n >= 2 : v.cx_n == 0);
        CHECK_EQ_I(v.cf[0] == VFC_C0_WEBTV, cc->peer == PEER_WEBTV || cc->peer == PEER_WEBTV_OFF || late(cc->peer));
        CHECK_EQ_I(v.t1_sw, adapted ? 8373 : 8628);
        if (cc->peer == PEER_WEBTV_OFF) {
            /* H3 in the test caller: trained on "zeros" over our ones from
             * 7936, it never hears our switch at 8191 nor sends its
             * training 1 */
            CHECK_EQ_I(c.ours_sw, -1);
            CHECK_EQ_I(v.state, VFCA_FAILED); CHECK_EQ_I(v.err, VFCA_ERR_NO_S);
            CHECK(data_n < 0);
            return;
        }
        CHECK_EQ_I(c.ours_sw, adapted ? 7936 : 8191);
    }
    if (cc->peer == PEER_LATE_SILENT) {
        /* our echo, its residue and the noise only: no S heard, the end
         * the WebTV's wait for one after our training 1 */
        printf("  unheard: S %s, ended in state %d err %d %.3f s into our training 1; loudest block %.1f dB over our residue,"
               " %.1f dBm0\n", v.s_heard ? "heard" : "not heard", v.state, v.err, v.t1_n / 8000.0,
               probe_db10(v.s_peak, v.res_acc / v.res_n * 40) / 10.0, (probe_db10(v.s_peak / 40, 78000) - 350) / 10.0);
        CHECK_EQ_I(v.s_heard, 0); CHECK_EQ_I(v.s_at, -1);
        CHECK_EQ_I(v.state, VFCA_FAILED); CHECK_EQ_I(v.err, VFCA_ERR_NO_S);
        /* at our zeros' end (ZEROS_CUT; the modulator's delay) + S_WAIT_WEBTV */
        CHECK(v.t1_n > (8373 + 271) * 7 / 3 + 3000 * 8 - 40 && v.t1_n < (8373 + 271) * 7 / 3 + 3000 * 8 + 40);
        CHECK(data_n < 0);
        return;
    }
    if (plain_late(cc->peer)) {
        printf("  no mark: its S %s %.3f s into our training 1 (our zeros ended at %.3f s), late %d; locks dropped %u (the last's misses %u),"
               " known-symbol misses %u; its switch at %d, E %d symbols after it; records %u%s\n",
               v.s_heard ? "heard" : "last heard", v.s_at / 8000.0, (8628 + 271) * 7 / 3 / 8000.0, v.s_late, (unsigned)v.s_drops,
               (unsigned)v.drop_bad, (unsigned)v.known_bad, (int)v.rx_sw,
               v.rx_data_at >= 0 ? (int)(v.rx_data_at - 1 - v.rx_sw) : -1, (unsigned)v.msg.n, vfc_msgrx_zero(&v.msg) ? " zero" : "");
        CHECK_EQ_I(v.webtv, 0);
        if (cc->peer == PEER_PLAIN_LATE_OFF) {
            /* 0.8.12's waits: its E not by its switch + 3700 */
            CHECK_EQ_I(v.s_late, 0);
            CHECK_EQ_I(v.state, VFCA_FAILED); CHECK_EQ_I(v.err, VFCA_ERR_NO_E);
            CHECK_EQ_I(v.rx.q.nsym - 1, 8191 + 3701);
            CHECK(data_n < 0);
            return;
        }
        if (cc->peer == PEER_DECOY_OFF) {
            /* the decoy's lock kept: no call */
            CHECK_EQ_I(v.s_drops, 0);
            CHECK_EQ_I(v.state, VFCA_FAILED);
            CHECK(data_n < 0);
            return;
        }
        CHECK_EQ_I(v.s_late, 1);
        CHECK(v.s_at > (8628 + 271) * 7 / 3 + 320);
        CHECK_EQ_I(v.s_drops, cc->peer == PEER_DECOY ? 1 : 0);
        if (cc->peer == PEER_DECOY) CHECK(v.drop_bad > 170);
        CHECK(v.known_bad < 10);
        CHECK(v.rx_data_at - 1 - v.rx_sw > 3700 + 15000);
        CHECK_EQ_I(v.msg.n, 6); CHECK(vfc_msgrx_zero(&v.msg));
    }
    if (cc->peer == PEER_NO_SWITCH) {
        /* ones on and on: no switch by a Courier's + 500 symbols, nothing
         * of ours after our training 1 */
        printf("  no switch: failed at our receiver's symbol %d, known-symbol misses %u\n", (int)(v.rx.q.nsym - 1), (unsigned)v.known_bad);
        CHECK_EQ_I(v.state, VFCA_FAILED); CHECK_EQ_I(v.err, VFCA_ERR_NO_SWITCH);
        CHECK_EQ_I(v.rx_sw, -1); CHECK_EQ_I(v.rx.q.nsym - 1, 8191 + 501);
        CHECK_EQ_I(v.line_db10, -1); CHECK_EQ_I(v.r_far, 0); CHECK_EQ_I(v.r_ours, 0); CHECK(data_n < 0);
        return;
    }
    /* its switch as our receiver heard it: its first zero symbol */
    CHECK_EQ_I(v.rx_sw, cc->peer == PEER_WEBTV || late(cc->peer) ? 7936 : 8191);
    if (late(cc->peer)) {
        /* its S in our silence: after our zeros (ZEROS_CUT, 271 symbols)
         * have gone; its E some 6 s after its switch, inside our wait */
        printf("  its S heard %.3f s into our training 1 (ours ended at %.3f s), loudest block %.1f dB over our residue;"
               " its E %d symbols after its switch, known-symbol misses %u\n",
               v.s_at / 8000.0, (8373 + 271) * 7 / 3 / 8000.0,
               probe_db10(v.s_peak, v.res_acc / v.res_n * 40) / 10.0,
               v.rx_data_at >= 0 ? (int)(v.rx_data_at - 1 - v.rx_sw) : -1, (unsigned)v.known_bad);
        CHECK(v.s_at > (8373 + 271) * 7 / 3);
        if (c.wait_sync) {
            CHECK_EQ_I(c.syncs, cc->peer == PEER_RETRY ? 2 : 3);
            CHECK_EQ_I(v.msg_repeated, cc->peer != PEER_RETRY);
            CHECK_EQ_I(c.messages, cc->peer == PEER_RETRY ? 1 : 2);
            CHECK_EQ_I(v.msg.n, 6);
            if (cc->peer == PEER_STUCK) {
                CHECK_EQ_I(v.state, VFCA_FAILED); CHECK_EQ_I(v.err, VFCA_ERR_NO_E);
                CHECK_EQ_I(v.rx.q.nsym - 1, 7936 + 30001);
                CHECK_EQ_I(v.r_far, 0); CHECK_EQ_I(v.e_far, 0); CHECK(data_n < 0);
                return;
            }
        } else if (cc->peer != PEER_LATE_NO_E) CHECK(v.rx_data_at - 1 - v.rx_sw > 3700 + 15000);
        CHECK(v.known_bad < 10);
    }
    if (cc->peer == PEER_WEBTV || late(cc->peer)) printf("  its switch heard at our receiver's symbol %d\n", (int)v.rx_sw);
    if (cc->peer == PEER_NO_E || cc->peer == PEER_LATE_NO_E) {
        /* the diagnosis (vfc_ans_t): its R heard, the training's misses,
         * the line, the last 64 bits; the end at its switch + 3700 (a
         * WebTV's with our adaptations: + 30000) */
        printf("  no E: its switch at %d, the end at %d; its R %04X, known-symbol misses %u, the line %.1f dB, the last 64 bits %016llX\n",
               (int)v.rx_sw, (int)(v.rx.q.nsym - 1), (unsigned)v.r_far, (unsigned)v.known_bad, v.line_db10 / 10.0,
               (unsigned long long)v.win);
        CHECK_EQ_I(v.state, VFCA_FAILED); CHECK_EQ_I(v.err, VFCA_ERR_NO_E);
        CHECK_EQ_I(v.rx.q.nsym - 1, cc->peer == PEER_NO_E ? 8191 + 3701 : 7936 + 30001);
        CHECK_EQ_I(v.r_far, vfc_r_of(vfc_rates_for(1000, (int)want->bps)));
        CHECK_EQ_I(v.e_far, 0); CHECK(v.line_db10 >= 200); CHECK(v.known_bad < 10);
        CHECK(v.nbits >= 64); CHECK(data_n < 0);
        return;
    }
    if (cc->max && cc->max < (int)want->bps) {
        /* its E over our R: we fail, nothing in data mode */
        CHECK_EQ_I(v.state, VFCA_FAILED); CHECK_EQ_I(v.err, VFCA_ERR_BAD_E);
        CHECK_EQ_I(v.e_far, vfc_e_of(want)); CHECK(!(v.r_ours & want->bit));
        CHECK(data_n < 0);
        return;
    }
    CHECK_EQ_I(v.r_far, vfc_r_of(vfc_rates_for(1000, (int)want->bps)));     /* its rate and those under it */
    CHECK_EQ_I(v.e_far, vfc_e_of(want));
    CHECK(v.rate == want);
    CHECK(v.r_ours & want->bit);
    if (expected_r) CHECK_EQ_I(v.r_ours, expected_r);
    {
        /* (0.9.0) the caller's clock as our receiver held it at our
         * sequence 2: its symbols 1e6 / (1 + ppm 1e-6) - 1e6 ppm longer
         * than ours; a Rockwell's (539/540 of ours, -1851.85 ppm of the
         * line's: 1855 ppm longer) found, our sequence 2 and data at it */
        int want_ppm = (int)(1e6 / (1.0 + cc->ppm * 1e-6) - 1e6 + (cc->ppm < 0 ? 0.5 : -0.5));
        int rw = cc->ppm <= -1000;
        printf("  the caller's clock: %d ppm (the line's %d), %s\n", (int)v.clock_ppm, want_ppm,
               v.rockwell ? "a Rockwell's: our sequence 2 and data at it" : "ours");
        CHECK(v.clock_ppm - want_ppm >= -100 && v.clock_ppm - want_ppm <= 100);
        CHECK_EQ_I(v.rockwell, rw);
        CHECK_EQ_I(v.mod.rw, rw);
    }
    {
        /* the frames: what we decoded (logged only), what the caller heard
         * (ours, fixed whatever it sent) */
        int i, k;
        printf("  onset at %d, A0 at %d (n_idle %d), training 1 at %d; frames with another step %d\n",
               (int)v.onset_at, (int)vfc_a8_a0(&v.a8), (int)v.a8.n_idle, (int)v.t1_at, v.cf_other);
        /* (0.9.0) with a clock 1852 ppm off (a Rockwell's), the 800-baud
         * frames are logged only: the 800-baud receivers, our C frames'
         * and the test caller's A frames', time their symbols by the clock
         * they are given, and 1852 ppm moves that 0.8 of a symbol over the
         * frames (vfc/README.md, "A Rockwell caller's clock"); C0 still
         * read */
        int far_clock = cc->ppm <= -1000;
        for (i = 0; i < 5; i++) {
            printf("  C%d ", i); print_bits(v.cf[i]); printf(" x%d\n", v.cf_n[i]);
            if (far_clock && i > 0) continue;
            CHECK_EQ_I(v.cf[i], c.c_cf[i]);
            CHECK(v.cf_n[i] >= 3);
        }
        /* the caller heard A0-A5 x 4 and at least 3 of A6, in order */
        for (i = 0, k = 0; i < 7 && !far_clock; i++) {
            int got = 0;
            while (k < c.n_heard && c.heard[k] == vfc_a8_fixed[i]) { k++; got++; }
            CHECK(got >= (i == 6 ? 3 : 4));
        }
        /* A0 298.25 ms (+- a symbol) after the onset our detector saw */
        CHECK(vfc_a8_a0(&v.a8) - (v.onset_at + 2386) >= -5 && vfc_a8_a0(&v.a8) - (v.onset_at + 2386) <= 5);
        CHECK_EQ_I(v.t1_at, vfc_a8_a0(&v.a8) + 5628);
    }
    CHECK_EQ_I(v.state, VFCA_DATA);
    CHECK(data_n > 0);
    bad_a = compare(got_a, io.s.n, 0xCA11u, NBITS, &chk_a);
    /* our data: the source the answerer read, seeded 0x5EED1 */
    bad_c = compare(got_c, cio.s.n, 0x5EED1u, NBITS, &chk_c);
    printf("  caller -> answerer: %d of %d bits wrong; answerer -> caller: %d of %d bits wrong\n", bad_a, chk_a, bad_c, chk_c);
    CHECK(chk_a > 40000); CHECK(chk_c > 40000);
    CHECK_EQ_I(bad_a, 0); CHECK_EQ_I(bad_c, 0);
    CHECK_EQ_I(v.rx.shell_bad, 0);
}

static void test_call(const call_case *cc) { test_offer(cc, 0); }

/* (0.8.13) the caller's 800 Hz reversal (vfc_ans.c rev_tick), on its
 * own: an 800 Hz (amplitude amp) from REV_ON, reversed at rev (-1: none)
 * and ended REV_TAIL after it (a plain tone: 302 ms), under our answer
 * tone and ID, with our echo (echo, of amplitude; REV_ECHO_D samples back)
 * and noise (uniform, +-noise). The ANS's end (the first sample of our
 * silence) and the marker's first sample, -1 none. With ch >= 0, the
 * caller's 1025 Hz channel's alternation from sample ch on (its lines,
 * 625 and 1425 Hz, at 1500 each), and the onset our start-up took
 * (onset), the block watch's (onset_blk), as samples heard, -1 none */
#define REV_ON      400
#define REV_TAIL    170         /* a Courier's: 21.3 ms */
#define REV_ECHO_D  120
/* A marker followed by silence, before the 1025 Hz channel. */
#define REV_MARKER_ONLY (-2)
typedef struct { int32_t ans_end, marker, onset, onset_blk; int st, err; } rev_out;
static rev_out rev_run(int32_t rev, int32_t tone_end, int on, double amp, double echo, double noise, int32_t ch)
{
    static vfc_ans_t v;
    static io_t io;
    static int16_t txh[256];
    ansam_t ans;
    rev_out o = { -1, -1, -1, -1, 0, 0 };
    uint32_t seed = 0x5EEDu;
    int32_t i;
    int started = 0;
    int16_t tx = 0;
    memset(txh, 0, sizeof txh);
    vfc_ans_init(&v, 4096, io_get, io_put, &io);
    if (!on) vfc_ans_webtv(&v, 0);
    ansam_init(&ans, FS, 4000, 1);
    ansam_plain(&ans);
    for (i = 0; i < REV_ON + 16000 && (ch == -1 ? o.marker < 0 : o.onset < 0); i++) {
        double x = echo * txh[(i - REV_ECHO_D) & 255];
        long q;
        if (i >= REV_ON && i < tone_end)
            x += amp * sin(6.283185307179586 * 800 * i / FS + (rev >= 0 && i >= rev ? 3.141592653589793 : 0));
        if (ch == REV_MARKER_ONLY && i >= tone_end + 128 && i < tone_end + 896) {
            int f;
            for (f = 625; f <= 3025; f += 800)
                x += 1200 * cos(6.283185307179586 * f * (i - tone_end - 128) / FS);
        }
        if (ch >= 0 && i >= ch)
            x += 1500 * (cos(6.283185307179586 * 625 * (i - ch) / FS) + cos(6.283185307179586 * 1425 * (i - ch) / FS));
        seed = seed * 1103515245u + 12345u;
        x += noise * ((double)(seed >> 16) / 32768.0 - 1.0);
        q = lrint(x);
        {
            int16_t rx = (int16_t)(q > 32767 ? 32767 : q < -32768 ? -32768 : q);
            if (!started) {
                ansam_run(&ans, &tx, 1);
                tx = (int16_t)(tx + vfc_ans_id(&v));
                if (vfc_ans_watch(&v, rx)) { vfc_ans_start(&v, &ans); started = 1; }
            } else {
                int st = v.state;
                if (st == VFCA_S800 && v.a8.n == VFC_A8_MARKER) o.marker = i;
                tx = vfc_ans_tick(&v, rx);
                if (st == VFCA_ANS && v.state != VFCA_ANS) o.ans_end = i + 1;
                if (o.onset < 0 && v.onset_at >= 0) {
                    /* a8.n - 1: this sample's */
                    o.onset = i - (v.a8.n - 1 - v.onset_at);
                    o.onset_blk = v.onset_blk < 0 ? -1 : i - (v.a8.n - 1 - v.onset_blk);
                }
                if (v.state == VFCA_FAILED) break;
            }
        }
        txh[i & 255] = tx;
    }
    o.st = v.rev_st; o.err = v.err;
    return o;
}

/* every one of our 800 Hz watch's block phases (its 80-sample blocks from
 * the watch's first sample, here sample 0): the reversal at REV_AT + k,
 * our answer tone's end at REV_ANS_END after it and the marker's first
 * sample at REV_MARKER after it, to 2 samples; with our adaptations off
 * (V90M_OPT_NO_VFC_WEBTV_T1) the block watch's end and ANS_TAIL as ever.
 * And a plain tone (our own caller's, no reversal) ending at each phase:
 * the same end and marker on as off */
#define REV_AT      (REV_ON + 2240)     /* 280 ms in: a block's start (33 x 80) */
static void test_rev(void)
{
    static const struct { const char *name; double amp, echo, noise; } lines[] = {
        { "clean, -17 dBm0", 3000, 0, 0 },
        { "our echo 12 dB down, noise", 3000, 0.25, 120 },
        { "-27 dBm0, our echo 24 dB down, noise", 1000, 0.0625, 120 },
    };
    unsigned l;
    int k;
    for (l = 0; l < sizeof lines / sizeof lines[0]; l++) {
        int e_lo = 99999, e_hi = -99999, m_lo = 99999, m_hi = -99999, o_lo = 99999, o_hi = -99999, same = 0;
        for (k = 0; k < 80; k++) {
            int32_t r = REV_AT + k;
            rev_out a = rev_run(r, r + REV_TAIL, 1, lines[l].amp, lines[l].echo, lines[l].noise, -1);
            rev_out b = rev_run(r, r + REV_TAIL, 0, lines[l].amp, lines[l].echo, lines[l].noise, -1);
            rev_out p = rev_run(-1, r + REV_TAIL, 1, lines[l].amp, lines[l].echo, lines[l].noise, -1);
            rev_out q = rev_run(-1, r + REV_TAIL, 0, lines[l].amp, lines[l].echo, lines[l].noise, -1);
            int e = a.ans_end - r, m = a.marker - r, o = b.ans_end - r;
            if (e < e_lo) e_lo = e;
            if (e > e_hi) e_hi = e;
            if (m < m_lo) m_lo = m;
            if (m > m_hi) m_hi = m;
            if (o < o_lo) o_lo = o;
            if (o > o_hi) o_hi = o;
            CHECK_EQ_I(a.st, VFC_REV_PLACED);
            CHECK(e >= 24 - 2 && e <= 24 + 2);
            CHECK(m >= 799 - 2 && m <= 799 + 2);
            /* off: as ever, the marker 760 after our tone */
            CHECK_EQ_I(b.st, VFC_REV_WATCH);
            CHECK(o > 900); CHECK_EQ_I(b.marker - b.ans_end, 760);
            /* no reversal: the same on as off */
            CHECK_EQ_I(p.st, VFC_REV_WATCH);
            CHECK(p.ans_end > 0); CHECK_EQ_I(p.ans_end, q.ans_end); CHECK_EQ_I(p.marker, q.marker);
            CHECK_EQ_I(p.marker - p.ans_end, 760);
            same += p.ans_end > 0 && p.ans_end == q.ans_end && p.marker == q.marker;
        }
        printf("reversal at each of the 80 block phases, %s: our tone's end r + %d..%d, marker r + %d..%d"
               " (off: tone's end r + %d..%d, marker 760 after); a plain tone, on as off: %d of 80\n",
               lines[l].name, e_lo, e_hi, m_lo, m_hi, o_lo, o_hi, same);
    }
}

/* (0.8.13) the caller's 1025 Hz onset to the sample, with the reversal
 * placed (vfc_ans.c onset_fine): the channel beginning at each tenth
 * sample of our 160-sample onset blocks, on a clean line the onset to a
 * sample of its start (measured: exact), with our echo 12 dB down and
 * noise to 8 (measured: -6..+1). The block watch's, all we have with our
 * adaptations off (or no reversal), within a block of it */
static void test_onset(void)
{
    static const struct { const char *name; double echo, noise; int tol; } lines[] = {
        { "clean", 0, 0, 1 },
        { "our echo 12 dB down, noise", 0.25, 120, 8 },
    };
    unsigned l;
    int j;
    for (l = 0; l < sizeof lines / sizeof lines[0]; l++) {
        int lo = 99999, hi = -99999, blo = 99999, bhi = -99999, olo = 99999, ohi = -99999;
        for (j = 0; j < 16; j++) {
            int32_t r = REV_AT, ch = REV_AT + 4000 + 10 * j;
            rev_out a = rev_run(r, r + REV_TAIL, 1, 3000, lines[l].echo, lines[l].noise, ch);
            rev_out b = rev_run(r, r + REV_TAIL, 0, 3000, lines[l].echo, lines[l].noise, ch);
            int d = a.onset - ch, e = a.onset_blk - ch, f = b.onset - ch;
            if (d < lo) lo = d;
            if (d > hi) hi = d;
            if (e < blo) blo = e;
            if (e > bhi) bhi = e;
            if (f < olo) olo = f;
            if (f > ohi) ohi = f;
            CHECK_EQ_I(a.st, VFC_REV_PLACED);
            CHECK(a.onset > 0 && d >= -lines[l].tol && d <= lines[l].tol);
            CHECK(a.onset_blk > 0 && e >= -160 && e <= 160);
            /* off: the block watch's as ever */
            CHECK_EQ_I(b.st, VFC_REV_WATCH);
            CHECK_EQ_I(b.onset_blk, b.onset);
            CHECK(b.onset > 0 && f >= -160 && f <= 160);
        }
        printf("the 1025 Hz onset at each tenth sample of a block, %s: ours %+d..%+d from the channel's start,"
               " the block watch's %+d..%+d (off: %+d..%+d)\n", lines[l].name, lo, hi, blo, bhi, olo, ohi);
    }
}

/* (0.9.0) a retrain of the caller's in data mode (vfccall_retrain, as a
 * Courier's after ATO1; vfc/README.md, "A retrain of the Courier's"): its
 * carrier alone; heard (VFC_RT_DET symbols), our pattern and R; its
 * reversal, R and E; our E; data again both ways at its E's rate, each
 * side's bits from where its encoder started again (the sources run on:
 * found by a search for their LCG). e_none: its E with no rate, and its
 * carrier gone after it (as a Courier's): our VFCA_ERR_CLEARDOWN.
 * drop_bps: its rate for the retrain (0 its own). min_alt: alternation
 * required to hear us (0 default, UINT16_MAX holds until hangup) */
#define RT_BITS 400000
static uint8_t rt_got_a[RT_BITS], rt_got_c[RT_BITS];
static uint8_t rt_src[RT_BITS];
/* the bits from the receiver's restart (from), against the source's,
 * seeded seed, from its encoder's restart somewhere within +-4096 bits of
 * near: the start that matches the 200 bits after the descrambler's mute,
 * and the wrong bits from there on (-1: none matched) */
static int rt_compare(const uint8_t *got, uint32_t n_got, uint32_t from, uint32_t seed, uint32_t near, int *checked)
{
    src_t g = { seed, 0 };
    uint32_t i, p, lo = near > 4096 ? near - 4096 : 0;
    int bad = 0;
    *checked = 0;
    for (i = 0; i < RT_BITS; i++) rt_src[i] = (uint8_t)src_bit(&g);
    if (n_got > RT_BITS) n_got = RT_BITS;
    for (p = lo; p < near + 4096 && p + 225 < RT_BITS; p++) {
        for (i = 25; i < 225 && from + i < n_got && got[from + i] == rt_src[p + i]; i++) ;
        if (i == 225) break;
    }
    if (p >= near + 4096 || p + 225 >= RT_BITS) return -1;
    for (i = 25; from + i < n_got && p + i < RT_BITS; i++) { bad += got[from + i] != rt_src[p + i]; (*checked)++; }
    return bad;
}
static void test_retrain(const char *name, int bps, int e_none, int drop_bps, uint16_t min_alt)
{
    static vfccall_t c;
    static vfc_ans_t v;
    static v32line_t line;
    static io_t io, cio;
    v32line_cfg cfg;
    ansam_t ans;
    int16_t a_tx = 0;
    int32_t n, data_n = -1, rt_n = -1, rn_n = -1, back_a = -1, back_c = -1, end = 40 * FS, end_n = -1;
    uint32_t from_a = 0, from_c = 0, near_a = 0, near_c = 0;
    int started = 0, bad_a, bad_c, chk_a = 0, chk_c = 0;
    const vfc_rate_t *want = vfc_rate_of_bps(bps), *after = drop_bps ? vfc_rate_of_bps(drop_bps) : want;
    printf("retrain %s: the caller at %d, its retrain at %d%s\n", name, bps, after->bps, e_none ? ", its E with no rate" : "");
    cio.g.s = 0xCA11u; cio.g.n = 0; cio.s.b = rt_got_c; cio.s.n = 0; cio.s.max = RT_BITS;
    vfccall_init(&c, io_get, io_put, &cio);
    vfccall_rate(&c, want);
    if (min_alt) {
        vfccall_webtv(&c);
        c.rt_min_alt = min_alt;
    }
    c.rt_e_none = (uint8_t)e_none; c.rt_bps = (uint16_t)drop_bps;
    mute_caller = 0; c.rev800 = 0; decoy_n = -1;
    io.g.s = 0x5EED1u; io.g.n = 0; io.s.b = rt_got_a; io.s.n = 0; io.s.max = RT_BITS;
    vfc_ans_init(&v, 4096, io_get, io_put, &io);
    memset(&cfg, 0, sizeof cfg);
    cfg.loss_db = 6; cfg.delay = 160; cfg.near_db = 20; cfg.c_near_db = 300; cfg.far_db = cfg.c_far_db = 300;
    cfg.noise_a_dbm0 = cfg.noise_c_dbm0 = -65; cfg.freq_offset = 1.5; cfg.ppm = min_alt ? 50 : 15; cfg.seed = 3;
    v32line_init(&line, &cfg);
    ansam_init(&ans, FS, 4000, 1);
    ansam_plain(&ans);
    for (n = 0; n < end; n++) {
        int16_t a_rx = v32line_tick(&line, a_tx, caller_tick, &c);
        if (!started) {
            ansam_run(&ans, &a_tx, 1);
            a_tx = (int16_t)(a_tx + vfc_ans_id(&v));
            if (vfc_ans_watch(&v, a_rx)) { vfc_ans_start(&v, &ans); started = 1; }
            continue;
        }
        /* An unanswered request followed by silence must still fail. */
        if (min_alt == UINT16_MAX && rn_n >= 0 && n - rn_n >= 1294 * 8) mute_caller = 1;
        a_tx = vfc_ans_tick(&v, a_rx);
        if (data_n < 0 && vfc_ans_data(&v) && vfccall_data(&c)) { data_n = n; end = n + 12 * FS; }
        /* its request 2 s into data */
        if (data_n >= 0 && rt_n < 0 && n == data_n + 2 * FS) {
            CHECK_EQ_I(vfccall_retrain(&c), 0);
            rt_n = n; near_c = io.g.n; near_a = cio.g.n;
        }
        if (rt_n >= 0 && rn_n < 0 && v.state == VFCA_RN) rn_n = n;
        /* each receiver's restart: its sink's count then */
        if (rn_n >= 0 && back_a < 0 && v.rn_rx == 2) { back_a = n; from_a = io.s.n; }
        if (rt_n >= 0 && back_c < 0 && c.rt == 3 && c.rx_stage == 4) { back_c = n; from_c = cio.s.n; }
        if (v.state == VFCA_FAILED) { end_n = n; break; }
    }
    printf("  data at %.3f s; its request at %.3f s, heard at %.3f s (%d samples); its R %04X E %04X; ours R %04X E %04X as it read them;"
           " our receiver again at %.3f s, its at %.3f s; state %d err %d at %.3f s, rate %d, retrains %u\n",
           data_n / (double)FS, rt_n / (double)FS, rn_n / (double)FS, (int)(rn_n - rt_n), (unsigned)v.rn_r, (unsigned)v.rn_e,
           (unsigned)c.rt_r, (unsigned)c.rt_e, back_a / (double)FS, back_c / (double)FS, v.state, v.err, end_n / (double)FS,
           v.rate->bps, (unsigned)v.rn_n);
    CHECK(data_n > 0); CHECK(rt_n > 0);
    /* heard: VFC_RT_DET symbols (37.3 ms), the line's 20 ms and both
     * modems' filters (74 ms here), within 80 ms */
    CHECK(rn_n > rt_n + 128 * 7 / 3 && rn_n - rt_n < 80 * 8);
    CHECK_EQ_I(v.rn_n, 1);
    CHECK_EQ_I(v.rn_retry, min_alt > VFC_RT_DET ? 2 : min_alt != 0);
    if (min_alt == UINT16_MAX) {
        CHECK_EQ_I(v.state, VFCA_FAILED); CHECK_EQ_I(v.err, VFCA_ERR_LOST);
        CHECK_EQ_I(v.rn_r, 0); CHECK_EQ_I(v.rn_e, 0);
        CHECK_EQ_I(v.rn_e_at, -1); CHECK_EQ_I(back_a, -1);
        return;
    }
    CHECK_EQ_I(c.rt_r, v.r_ours);
    CHECK_EQ_I(v.rn_r, c.s2.r);
    if (e_none) {
        /* its cleardown: ours to it (R with none), then our hold of its
         * carrier ends the call (it has none to drop here) */
        CHECK_EQ_I(v.rn_e, VFC_E_NONE);
        CHECK_EQ_I(v.state, VFCA_FAILED); CHECK_EQ_I(v.err, VFCA_ERR_CLEARDOWN);
        CHECK(v.far_cd);
        return;
    }
    CHECK_EQ_I(v.rn_e, vfc_e_of(after));
    CHECK_EQ_I(c.rt_e, vfc_e_of(after));
    CHECK(v.rate == after); CHECK(c.rate == after);
    CHECK_EQ_I(v.state, VFCA_DATA); CHECK(vfccall_data(&c));
    CHECK(back_a > 0 && back_c > 0);
    bad_a = rt_compare(rt_got_a, io.s.n, from_a, 0xCA11u, near_a, &chk_a);
    bad_c = rt_compare(rt_got_c, cio.s.n, from_c, 0x5EED1u, near_c, &chk_c);
    printf("  after: caller -> answerer %d of %d bits wrong; answerer -> caller %d of %d bits wrong; %u shell errors, %u violations\n",
           bad_a, chk_a, bad_c, chk_c, (unsigned)v.rx.shell_bad, (unsigned)v.rx.viol);
    CHECK_EQ_I(bad_a, 0); CHECK_EQ_I(bad_c, 0);
    CHECK(chk_a > 8 * (int)after->bps); CHECK(chk_c > 8 * (int)after->bps);
}

int main(void)
{
    static const call_case calls[] = {
        { "clean",   300, 300, -70, 0.0,   0, 0,  40, 0, 0, 0, 0 },
        { "a line",   25,  25, -50, 2.0, -20, 1, 120, 0, 0, 0, 0 },
        /* an echo only 12 dB down: our canceller (vfc_ans_t.ec); and
         * other C frames to echo */
        { "echo",     12,  25, -50, 0.0,   0, 1, 120, 1, 0, 0, 0 },
        /* a caller at 28800 (&N) and our ceiling 21600 */
        { "over our ceiling", 25, 300, -65, 0.0, 0, 0, 120, 0, 28800, 21600, 0 },
        /* (0.9.0) a Rockwell modem's clock, 539/540 of ours (D-Modem's
         * 3422.22 baud on 1955.56 Hz): found, our sequence 2 and data at
         * it, our receiver following it (QRX_TWIDE) */
        { "a Rockwell's clock", 25, 25, -50, 0.0, -1851.85, 1, 120, 0, 0, 0, 0 },
        { "a Rockwell's clock at 26400", 20, 300, -65, 1.5, -1851.85, 0, 160, 0, 26400, 0, 0 },
        { "a Rockwell's clock at 28800", 20, 300, -65, 1.5, -1851.85, 0, 160, 0, 28800, 0, 0 },
    };
    unsigned i;
    test_rev();
    test_onset();
    {
        rev_out o = rev_run(REV_AT, REV_AT + REV_TAIL, 1, 3000, 0.16, 12, REV_MARKER_ONLY);
        CHECK_EQ_I(o.st, VFC_REV_PLACED);
        CHECK(o.marker > 0);
        CHECK_EQ_I(o.onset, -1);
        CHECK_EQ_I(o.err, VFCA_ERR_ONSET);
    }
    for (i = 0; i < sizeof calls / sizeof calls[0]; i++) test_call(&calls[i]);
    /* Isolate our offer on the same late, 14400-only caller and clock.
     * This tests interoperability of the masks, not a physical DSP. */
    {
        call_case cc = { "late WebTV, full offer", 25, 25, -70, 0.0, -53, 0, 120, 0, 14400, 0, PEER_LATE };
        test_offer(&cc, VFC_RATE_ALL);
        cc.name = "late WebTV, matching offer";
        cc.max = 14400;
        test_offer(&cc, VFC_RATE_14400);
        cc.max = 0;
        cc.name = "late WebTV, misses first rate delimiter";
        cc.peer = PEER_RETRY;
        test_offer(&cc, VFC_RATE_ALL);
        cc.name = "late WebTV, waits for the message again";
        cc.peer = PEER_MESSAGE;
        test_offer(&cc, VFC_RATE_ALL);
        cc.name = "late WebTV, ignores all three delimiters";
        cc.peer = PEER_STUCK;
        test_call(&cc);
    }
    /* each rate over 14400, the caller set to it: a line with offsets and
     * our echo 20 dB down (none of the caller's: it has no canceller, and
     * 25 dB of its own echo is under what 19200 needs) */
    for (i = 1; i < VFC_NRATES; i++) {
        call_case cc = { "at its rate", 20, 300, -65, 1.5, 15, 0, 160, 0, 0, 0, 0 };
        cc.rate = vfc_rates[i].bps;
        test_call(&cc);
    }
    {
        /* a caller in a WebTV's layout (vfccall_webtv: absolute segment
         * 1024, its switch at our receiver's symbol 7936, 506 zeros or
         * more): a field call ended VFCA_ERR_NO_E, our receiver trained on
         * "ones" that were its zeros from 7936 and the line estimate
         * collapsed to -1 dB. At 28800 over the rates' line, and at 14400
         * over "a line" (mu-law, offsets, both echoes) */
        static const call_case peers[] = {
            { "WebTV layout", 20, 300, -65, 1.5, 15, 0, 160, 0, 28800, 0, PEER_WEBTV },
            { "WebTV layout, a line", 25, 25, -50, 2.0, -20, 1, 120, 0, 0, 0, PEER_WEBTV },
            /* the answerer's own ends without them: no E (and the
             * diagnosis), no switch */
            { "no E", 25, 25, -50, 2.0, -20, 1, 120, 0, 0, 0, PEER_NO_E },
            { "no switch", 25, 25, -50, 2.0, -20, 1, 120, 0, 0, 0, PEER_NO_SWITCH },
            /* our adaptation off (V90M_OPT_NO_VFC_WEBTV_T1): our switch a
             * Courier's, for a WebTV (H3: it is lost) and for a Courier
             * that sends the mark (through, as without the mark) */
            { "WebTV layout, adaptation off", 25, 25, -50, 2.0, -20, 1, 120, 0, 0, 0, PEER_WEBTV_OFF },
            { "the mark from a Courier, adaptation off", 25, 25, -50, 2.0, -20, 1, 120, 0, 0, 0, PEER_MARK_OFF },
            /* (0.8.12) a WebTV that trains after us and sends its E late:
             * over "a line"; with our echo 12 dB down, the -6 dB caller
             * about as loud as our echo (field call 2), and a -12 dB one
             * 6 dB under it (-35 dBm0 here, 0.8.11's floor: its S heard
             * too late, VFCA_ERR_NO_SBAR) on a quieter line (at -50 dBm0
             * of noise 14400 fails it in data mode, not in the start-up);
             * unheard after its frames, over our echo and over a clean
             * line */
            { "late WebTV -6 dB, a line", 25, 25, -50, 2.0, -20, 1, 120, 0, 0, 0, PEER_LATE },
            { "late WebTV -6 dB, echo", 12, 25, -50, 0.0, 0, 1, 120, 0, 0, 0, PEER_LATE },
            { "late WebTV -12 dB, echo", 12, 25, -65, 0.0, 0, 1, 120, 0, 0, 0, PEER_LATE_12 },
            { "late WebTV unheard, echo", 12, 25, -50, 0.0, 0, 1, 120, 0, 0, 0, PEER_LATE_SILENT },
            { "late WebTV unheard, clean", 300, 300, -70, 0.0, 0, 0, 40, 0, 0, 0, PEER_LATE_SILENT },
            { "late WebTV, no E", 25, 25, -50, 2.0, -20, 1, 120, 0, 0, 0, PEER_LATE_NO_E },
            /* (0.8.13) late without the mark; a decoy before its S; each
             * with our adaptations off */
            { "late, no mark, a line", 25, 25, -50, 2.0, -20, 1, 120, 0, 0, 0, PEER_PLAIN_LATE },
            { "late, no mark, echo", 12, 25, -50, 0.0, 0, 1, 120, 0, 0, 0, PEER_PLAIN_LATE },
            { "late, no mark, adaptations off", 25, 25, -50, 2.0, -20, 1, 120, 0, 0, 0, PEER_PLAIN_LATE_OFF },
            { "late, no mark, a decoy first", 25, 300, -50, 2.0, -20, 1, 120, 0, 0, 0, PEER_DECOY },
            { "late, no mark, a decoy first, adaptations off", 25, 300, -50, 2.0, -20, 1, 120, 0, 0, 0, PEER_DECOY_OFF },
        };
        for (i = 0; i < sizeof peers / sizeof peers[0]; i++) test_call(&peers[i]);
        /* (0.8.13) the test caller's 800 Hz reversed 21.3 ms before its
         * end, as a Courier's and a WebTV's are: our tone's end and marker
         * by it, the calls through as without it; with our adaptations off
         * not watched (the mark from a Courier: through as ever) */
        rev800 = 170;
        test_call(&calls[0]);
        test_call(&calls[1]);
        test_call(&calls[2]);
        for (i = 0; i < sizeof peers / sizeof peers[0]; i++)
            if (peers[i].peer == PEER_WEBTV || peers[i].peer == PEER_MARK_OFF || peers[i].peer == PEER_LATE
                || peers[i].peer == PEER_PLAIN_LATE) test_call(&peers[i]);
        rev800 = 0;
    }
    test_retrain("at 28800", 28800, 0, 0, 0);
    test_retrain("at 14400", 14400, 0, 0, 0);
    test_retrain("held request", 14400, 0, 0, VFC_RT_DET);
    test_retrain("WebTV layout, two detector intervals", 14400, 0, 0, 2 * VFC_RT_DET);
    test_retrain("held until carrier loss", 14400, 0, 0, UINT16_MAX);
    test_retrain("a drop to 24000", 28800, 0, 24000, 0);
    test_retrain("its cleardown", 28800, 1, 0, 0);
    T_REPORT("vfc test_ans");
}
