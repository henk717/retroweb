/* v90d/vfc - V.FC's answerer (vfc_ans.h; spec 1-7). */
#include "vfc_ans.h"
#include "vfc_priv.h"
#ifdef P34D_TRACE
int16_t vfc_ans_trace_tx(int16_t y);    /* tools/trace.c: what the box really sent */
#endif
#include "../modem/sintab.h"
#include "../modem/callev.h"
#include <string.h>

/* ---- timings (samples at 8 kHz; symbols at 3429 baud) ---------------- */

#define MS8(ms) ((int32_t)(ms) * 8)
#define ANS_TAIL        928     /* the answer tone ends 116 ms after the 800 Hz (3.1) */
#define A0_AFTER_ONSET  2386    /* A0's first symbol 298.25 ms after the 1025 Hz onset (4.3) */
#define T1_SWITCH       8628    /* training 1's ones -> zeros switch, symbol (5.2) */
#define T1_SWITCH_WEBTV (T1_SWITCH - 255)   /* a WebTV's: its receiver's symbol 7936 (vfc_ans_webtv) */
#define ZEROS_CUT       271     /* our zeros cut after this many symbols at the latest (5.3) */
#define ZEROS_MAX       (VFC_T1_ZEROS_MAX / 2)  /* no caller S by then: none (9) */
#define S_CUT           126     /* zeros cut 20.7 ms after the caller's S, 5 ms after we see it */
#define E_BLOCK         40      /* 5 ms: the caller's S over our echo (5.3) */
#define E_SETTLE        800     /* our echo's level from 100 ms into training 1 */
#define E_FLOOR         (78000LL * E_BLOCK)     /* a block's energy at -35 dBm0 */
#define SBAR_MAX        MS8(400)    /* the caller's S-bar within this of its S */
/* the receiver's symbols: 0 is the caller's first 2-point symbol. Known
 * through its absolute segment, where every caller's training 1 agrees;
 * then 4-point decisions (training on them is training on the known
 * symbols while they are right), for a WebTV's absolute segment is a
 * symbol longer than a Courier's and its zeros begin 255 symbols sooner:
 * a receiver trained on a Courier's "ones" over them collapses (-1 dB) */
#define RX_PRE          (VFC_S1_LEN + VFC_SBAR_LEN)     /* 437 */
#define RX_KNOWN        (VFC_TWO_LEN + VFC_ABS_LEN)     /* 1279: known symbols */
#define RX_SWITCH       (T1_SWITCH - RX_PRE)            /* 8191: a Courier's switch */
/* its switch heard (rx_sw, its first zero symbol): SW_ZEROS zero bits in a
 * row after SW_ONES ones. A wrong decision costs at most 3 bits (the
 * descrambler's taps), so the ones cannot fake it; the 16th zero is the
 * second bit of symbol rx_sw + 7, or with the last one bit wrong the
 * first */
#define SW_ONES         1000
#define SW_ZEROS        16
#define SW_LATE         (RX_SWITCH + 500)   /* none by then (a Courier's + 146 ms): VFCA_ERR_NO_SWITCH */
#define SEQ2_AFTER_SW   56      /* our sequence 2's S at the switch heard + 24.0 ms,
                                   where vfc_p8, p9 and p10 sent it (6.1 gives 24.3): decided on
                                   symbol k, S leaves about 26 symbols (7.7 ms) after
                                   k's centre (receiver and modulator delays) */
#define E_AFTER_SW      3700    /* its zeros until our sequence 2 reaches it, its
                                   sequence 2 (1991 symbols) and E by then: a Courier's
                                   2700, and 1000 for a caller slower to start */
/* Two WebTV calls sent 8 ones and 01010101 after record six, then
 * 1600 symbols of ones before R. A stalled one sent only ones for
 * 13030 symbols. Allow more than that normal pause before intervening. */
#define R_WAIT_ONES     4096    /* bits, about 0.60 s */
#define R_REPS          36      /* our R at least this often (6.2) */
/* (0.8.12) a WebTV (its mark heard, vfc_ans_webtv on) trains AFTER our
 * training 1, in our silence, not over our zeros as a Courier does, and
 * sends its E late (two field calls on 0.8.11, 2026-12-10: its training 1
 * began as ours ended; one's E had not come E_AFTER_SW after its switch,
 * the other's S was not heard). For it:
 * - the S watch's floor is S_FLOOR_WEBTV (-43 dBm0, lost_watch's floor,
 *   V.34's carrier-on level), not E_FLOOR's -35 dBm0, and its reference
 *   our echo's residue late in our training 1 (res_acc, the canceller
 *   settled), not its mean over all of the ones, which the canceller's
 *   first steps can only raise (by 1.9 dB in test_ans with our echo 12 dB
 *   down; unmeasured on the field call, whose levels were not logged): an
 *   S 6 dB over both is heard. In test_ans the floor decides: a caller at
 *   -35 dBm0 was heard too late by 0.8.11's watch
 * - S_WAIT_WEBTV for its S after our training 1 (both calls' began within
 *   0.1 s of our end; a Courier's 0.88 s, ZEROS_MAX, is where a Courier
 *   gives up its zeros and means nothing to a box that waits for ours to
 *   end), and SBAR_MAX from its S heard, not from our training's end
 * - E_AFTER_SW_WEBTV for its E: 30000 symbols, 8.75 s. Its sequence 2's
 *   absolute segment ran 2950 symbols or more in 0.8.10's call 2 (a
 *   Courier's: 1023), which puts its E 4630 symbols (1.35 s) or more after
 *   its switch, with no upper bound seen; 8.75 s is six times that bound,
 *   and our R goes on meanwhile (R_REPS). Nothing else times the wait:
 *   ANS_VFC has no phase backstop (modem/answer.c phase_budget) */
/* (0.8.13) the same waits for every caller that trains after us (s_late:
 * its S heard once our zeros were cut, in our silence), mark or none: a
 * D-Modem (a Rockwell implementation, no mark) does, and a WebTV whose
 * mark was not heard would. A Courier trains over our zeros and keeps
 * 0.8.10's start-up. Over our silence the S watch's reference is our
 * echo's residue and its floor S_FLOOR_WEBTV, for every caller.
 * KNOWN_BAD_MAX: a lock on the caller's training 1 failed by the end of
 * its absolute segment (a quarter of the 679 known symbols checked off; 0
 * on the Courier's, WebTV's and D-Modem's recorded calls, 503 on a WebTV
 * field call of 2026-12-10 that then heard a false switch at 6525 and
 * failed VFCA_ERR_NO_E 11 s later): dropped, the S watch again */
#define KNOWN_BAD_MAX   170
/* "in our silence": LATE_AFTER after our zeros were cut (VFCA_WAIT). A
 * Courier's S is heard over them or within 15 ms of their end in test_ans
 * (our zeros 79 ms, its S 12 ms after our switch reached it); the late
 * WebTV of test_ans at 54-64 ms, D-Modem's on a local SIP call at 169 ms */
#define LATE_AFTER      MS8(40)
#define S_FLOOR_WEBTV   (12400LL * E_BLOCK)
#define S_WAIT_WEBTV    MS8(3000)
#define E_AFTER_SW_WEBTV 30000
/* the start-up's estimate of the line (vfc_line_db10): our echo's residue
 * from this far into training 1 (the canceller settled: ec_mu) to its
 * switch; the caller's training 1 from this symbol of the receiver's to
 * our sequence 2 */
#define RES_FROM        (EC_FAST_N + 4000)
#define FAR_FROM        600

/* ---- the block tone detector ---- */

static void tone_init(vfc_tone_t *t, uint32_t hz, unsigned len, unsigned need, unsigned share4)
{
    t->ph = 0; t->dph = (uint32_t)(((uint64_t)hz << 32) / VFC_FS);
    t->re = t->im = 0; t->pw = 0; t->m2 = 0; t->n = 0; t->len = (uint16_t)len;
    t->run = 0; t->need = (uint8_t)need; t->share4 = (uint8_t)share4; t->on = 0;
}

/* 1 at the end of a block; t->on: the tone on for t->need blocks in a row */
static int tone_tick(vfc_tone_t *t, int16_t x)
{
    int32_t c = sintab[((t->ph >> 22) + SIN_N / 4) & SIN_MASK], s = sintab[(t->ph >> 22) & SIN_MASK];
    t->re += (x * c) >> 15; t->im += (x * s) >> 15;
    t->pw += (int32_t)x * x;
    t->ph += t->dph;
    if (++t->n < t->len) return 0;
    {
        /* a tone of power P: |sum|^2 = N^2 P / 2, so its share of the
         * block is 2 |sum|^2 / (N sum x^2) */
        int64_t m2 = (int64_t)t->re * t->re + (int64_t)t->im * t->im;
        t->m2 = m2;
        int on = t->pw > (int64_t)t->len * 10000 && 8 * m2 >= (int64_t)t->share4 * t->len * t->pw;
        t->run = on ? (uint8_t)(t->run < 255 ? t->run + 1 : 255) : 0;
        t->on = t->run >= t->need;
    }
    t->re = t->im = 0; t->pw = 0; t->n = 0;
    return 1;
}

/* ---- the caller's 800 Hz reversal (0.8.13) ----
 * A Courier and a WebTV calling both reverse their 800 Hz's phase about
 * 21 ms before it ends (bench and field captures, 2026-12-10), and a
 * Courier answering ends its answer tone 21-27 samples after that
 * reversal reaches it and begins its marker 797-801 after it, whatever
 * the tone does next (our caller's 12-08 captures, which replayed the
 * Courier's own 800 Hz). Our block watch (t800) hears the reversal as the
 * tone's end at some block offsets and the real end at the others, and
 * then waits ANS_TAIL: 117-147 ms late, 30 ms apart. So: what we hear
 * shifted down 800 Hz and summed over REV_MA samples (z: its image at
 * 1600 Hz, period 5, gone; our echo's answer tone and ID, near 1300 and
 * 1200 Hz in z, some 13 dB down), and the reversal where the sums of z
 * either side differ most, |sum z[c-h,c) - sum z[c,c+h)|: the reversal's
 * first sample is r = c - REV_MA_LAG (z's step is centred that late).
 * Only with the difference over REV_RATIO times the sum (a phase step of
 * 143 degrees or more; a steady tone, its end or a change of level give
 * a ratio near 1 or under), over REV_FLOOR, and each half within 6 dB of
 * the tone as the watch last heard it on (rev_ref: once the tone has
 * ended, our echo's leak into the sums can pass the ratio on its own, as
 * it did on test_ans's line with our echo 12 dB down). Heard with h =
 * REV_HF (rev_fast) REV_PAST samples after the best, at r + 21: our
 * answer tone ends REV_ANS_END after r (or at once, were that past).
 * Then placed with h = REV_HP (rev_at), the best within REV_LOOK of
 * rev_fast, in our silence: the marker's first sample at rev_at +
 * REV_MARKER. No reversal (a plain tone, as our own caller sends): the
 * block watch and ANS_TAIL as ever. */
#define REV_ANS_END 24
#define REV_MARKER  799
#define REV_MA      5
#define REV_MA_LAG  2
#define REV_HF      16
#define REV_HP      40
#define REV_RING    (2 * REV_HP)
#define REV_PAST    4
#define REV_LOOK    8
#define REV_RATIO   3
#define REV_FLOOR   50000000LL      /* |difference|^2, h = REV_HF, of a reversed 800 Hz of amplitude
                                       100 (-36 dBm0): (0.94 x 2 x 16 x 5 x 50)^2 = 7520^2 */
/* the shift down 800 Hz: cos and sin at 2 pi k / 10, Q15 */
static const int16_t rev_cos[10] = { 32767, 26509, 10126, -10126, -26509, -32767, -26509, -10126, 10126, 26509 };
static const int16_t rev_sin[10] = { 0, 19260, 31163, 31163, 19260, 0, -19260, -31163, -31163, -19260 };

static void rev_init(vfc_ans_t *v)
{
    memset(v->rev_x, 0, sizeof v->rev_x);
    memset(v->rev_z, 0, sizeof v->rev_z);
    memset(v->rev_w, 0, sizeof v->rev_w);
    v->rev_ma[0] = v->rev_ma[1] = 0;
    v->rev_best = v->rev_ref = 0;
    v->rev_n = 0; v->rev_fast = v->rev_at = -1;
    v->rev_pos = v->rev_xpos = v->rev_ph = 0; v->rev_st = VFC_REV_WATCH;
}

static int64_t rev_mag2(int32_t re, int32_t im) { return (int64_t)re * re + (int64_t)im * im; }

/* one sample heard, each from VFCA_ANS's first while rev_st is
 * VFC_REV_WATCH or VFC_REV_HEARD: 1 when it decides, VFC_REV_HEARD
 * (rev_fast) or VFC_REV_PLACED (rev_at) */
static int rev_tick(vfc_ans_t *v, int16_t rx)
{
    /* the newest sample is n; the ring holds z[n-k] at p - k (mod
     * REV_RING), so z[n-REV_RING] at p. rev_w: the sums of z[n-2h+1 ..
     * n-h] and z[n-h+1 .. n], h = REV_HF (0, 1) and REV_HP (2, 3) */
    unsigned p = v->rev_pos, k;
    int32_t n = v->rev_n, c;
    int16_t x[2];
    x[0] = (int16_t)(((int32_t)rx * rev_cos[v->rev_ph]) >> 15);
    x[1] = (int16_t)(((int32_t)rx * rev_sin[v->rev_ph]) >> 15);
    v->rev_ph = (uint8_t)(v->rev_ph == 9 ? 0 : v->rev_ph + 1);
    for (k = 0; k < 2; k++) {
        int32_t z, zf, zp;
        v->rev_ma[k] += x[k] - v->rev_x[v->rev_xpos][k];
        v->rev_x[v->rev_xpos][k] = x[k];
        z = v->rev_ma[k];
        zf = v->rev_z[(p + REV_RING - REV_HF) % REV_RING][k];
        zp = v->rev_z[(p + REV_RING - REV_HP) % REV_RING][k];
        v->rev_w[0][k] += zf - v->rev_z[(p + REV_RING - 2 * REV_HF) % REV_RING][k];
        v->rev_w[1][k] += z - zf;
        v->rev_w[2][k] += zp - v->rev_z[p][k];
        v->rev_w[3][k] += z - zp;
        v->rev_z[p][k] = z;
    }
    v->rev_xpos = (uint8_t)(v->rev_xpos + 1 == REV_MA ? 0 : v->rev_xpos + 1);
    v->rev_pos = (uint8_t)(p + 1 == REV_RING ? 0 : p + 1);
    v->rev_n = n + 1;
    if (n < REV_RING + REV_MA - 2) return 0;    /* the windows not yet full of what was heard */
    if (v->rev_st == VFC_REV_WATCH) {
        /* the split at n - REV_HF + 1: rev_w[0] before it, rev_w[1] after */
        int64_t d2 = rev_mag2(v->rev_w[0][0] - v->rev_w[1][0], v->rev_w[0][1] - v->rev_w[1][1]);
        int64_t s2 = rev_mag2(v->rev_w[0][0] + v->rev_w[1][0], v->rev_w[0][1] + v->rev_w[1][1]);
        /* each half's sum, for a tone of amplitude a 16 x 5 x a / 2, as
         * t800's 80-sample one (rev_ref): at least half of that */
        int64_t a2 = rev_mag2(v->rev_w[0][0], v->rev_w[0][1]), b2 = rev_mag2(v->rev_w[1][0], v->rev_w[1][1]);
        c = n - REV_HF + 1 - REV_MA_LAG;
        if (v->rev_ref > 0 && 4 * a2 >= v->rev_ref && 4 * b2 >= v->rev_ref
            && d2 > REV_FLOOR && d2 > REV_RATIO * REV_RATIO * s2 && d2 > v->rev_best) { v->rev_best = d2; v->rev_fast = c; }
        if (v->rev_best > 0 && c - v->rev_fast >= REV_PAST) {
            v->rev_st = VFC_REV_HEARD; v->rev_best = 0;
            return 1;
        }
        return 0;
    }
    if (v->rev_st != VFC_REV_HEARD) return 0;
    /* the split at n - REV_HP + 1: rev_w[2] before it, rev_w[3] after */
    c = n - REV_HP + 1 - REV_MA_LAG;
    if (c >= v->rev_fast - REV_LOOK) {
        int64_t d2 = rev_mag2(v->rev_w[2][0] - v->rev_w[3][0], v->rev_w[2][1] - v->rev_w[3][1]);
        if (v->rev_at < 0 || d2 > v->rev_best) { v->rev_best = d2; v->rev_at = c; }
        if (c == v->rev_fast + REV_LOOK) { v->rev_st = VFC_REV_PLACED; return 1; }
    }
    return 0;
}

/* ---- the engine ---- */

static void enter(vfc_ans_t *v, int state) { v->state = (uint8_t)state; v->t = 0; v->t_end = -1; }
/* (0.8.13) our zeros gone LATE_AFTER ago (none of a Courier's S then to
 * come over them), the adaptations on */
static int in_silence(const vfc_ans_t *v) { return v->webtv_t1 && v->state == VFCA_WAIT && v->t > LATE_AFTER; }
/* a WebTV's waits: its mark heard, or (0.8.13) its S in our silence */
static int waits_late(const vfc_ans_t *v) { return v->webtv_on || (v->webtv_t1 && v->s_late); }
static void fail(vfc_ans_t *v, int err) { enter(v, VFCA_FAILED); v->err = (uint8_t)err; }

static int16_t clip_gain(int gain_q12) { return (int16_t)(gain_q12 < 0 ? 0 : gain_q12 > 32767 ? 32767 : gain_q12); }

/* x in Q1 of the spec's units at our gain, saturated */
static int16_t scaled(const vfc_ans_t *v, int32_t x)
{
    int64_t y = ((int64_t)x * v->gain) >> 13;
    return (int16_t)(y > 32767 ? 32767 : y < -32768 ? -32768 : y);
}

static int16_t add_sat(int16_t a, int16_t b)
{
    int32_t y = (int32_t)a + b;
    return (int16_t)(y > 32767 ? 32767 : y < -32768 ? -32768 : y);
}

static void ans_init(vfc_ans_t *v, int gain_q12, v34_getbit_fn get, v34_putbit_fn put, void *user, int restart)
{
    unsigned i;
    v->state = VFCA_ANS; v->err = VFCA_OK;
    v->heard800 = v->s_heard = v->synced = 0; v->clr = 0; v->clr_sym = 0;
    v->clr_ext = 0; v->far_cd = 0; v->quiet = 0; v->hold = -1; v->gone = -1;
    memset(&v->note, 0, sizeof v->note);
    memset(&v->trial, 0, sizeof v->trial);
    v->t = 0; v->t_end = -1;
    v->gain = clip_gain(gain_q12);
    v->get = get; v->put = put; v->user = user;
    v->sym = v->zeros = 0;
    v->e_acc = v->e_base = 0; v->e_n = v->e_blocks = 0; v->e_run = 0;
    /* A full restart can have overlapping training. Keep the trained
     * echo path until the new C frames tell us whether we can measure it. */
    if (!restart) {
        ec_init(&v->ec); v->last_tx = 0;
        ecdly_init(&v->ecd, 0); v->echo_delay = -1;
        v->max_bps = 0;
    }
    v->res_acc = v->far_acc = 0; v->res_n = v->far_n = 0;
    v->line_db10 = -1; v->r_ours = 0; v->rate = VFC_R14400;
    v->win = 0; v->nbits = 0; v->r_far = v->e_far = 0;
    v->rx_sw = -1; v->sw_ones = 0; v->sw_zeros = 0;
    v->rx_data_at = -1; v->known_bad = 0;
    v->s_late = 0; v->s_drops = 0; v->drop_bad = 0;
    vfc_msgrx_init(&v->msg);
    v->post_ones = v->r_repeat = v->msg_repeated = 0;
    v->clock_ppm = 0; v->rockwell = 0;
    v->short_n = v->short_r = 0;
    v->rn_c0_run = 0; v->rn_c0_at = 0;
    v->rn_left = 0;
    v->rn_n = 0; v->rn_at = -1; v->rn_sym = 0; v->rn_retry = 0; v->rn_e_at = -1;
    v->rn_rx = 0; v->rn_q = 0; v->rn_rev = 0; v->rn_r = v->rn_e = 0; v->rn_win = 0; v->rn_bits = 0;
    /* our sequence 2 (6.2): 506 ones, the message, 36 ones, 01010101,
     * R x 36 and on (our rates: set when it begins), E x 4 (the caller's
     * E's rate: set when it is heard) */
    v->seq2.ones1 = 506; v->seq2.ones2 = 36; v->seq2.r = VFC_RATE_14400; v->seq2.e = VFC_E_14400;
    v->seq2.r_reps = R_REPS; v->seq2.e_reps = 4;
    vfc_shell_init(&v->shell, v->rate);
    vfc_rx_init(&v->rx, &v->shell, V34_GPC, put, user);
    v->onset_at = v->t1_at = -1;
    rev_init(v);
    memset(v->os_x, 0, sizeof v->os_x); v->os_pos = 0; v->onset_blk = -1;
    for (i = 0; i < 5; i++) { v->cf[i] = 0; v->cf_n[i] = 0; }
    v->cf_other = 0;
    v->c3_heard = 0; v->cx = 0; v->cx_n = 0;
    v->webtv = 0; v->webtv_t1 = 1; v->webtv_on = 0;
    v->t1_sw = 0;                   /* set as our training 1 begins */
    v->t1_n = v->s_at = -1; v->s_peak = 0;
    vfc_a8_init(&v->a8);
    vfc_ans_watch_init(v, gain_q12);
}

void vfc_ans_init(vfc_ans_t *v, int gain_q12, v34_getbit_fn get, v34_putbit_fn put, void *user)
{
    ans_init(v, gain_q12, get, put, user, 0);
}

/* the caller's 800 Hz: 10 ms blocks, more than half of each, 4 in a row
 * (3.1); the ID from the tone's first sample (2) */
void vfc_ans_watch_init(vfc_ans_t *v, int gain_q12)
{
    v->gain = clip_gain(gain_q12);
    tone_init(&v->t800, 800, 80, 4, 2);
    vfc_id_init(&v->id);
}

void vfc_ans_line(vfc_ans_t *v, int echo_delay, int max_bps)
{
    v->echo_delay = (int16_t)(echo_delay < 0 ? -1 : echo_delay > ECDLY_HIST - EC_NTAP ? ECDLY_HIST - EC_NTAP : echo_delay);
    ecdly_init(&v->ecd, v->echo_delay < 0 ? 0 : v->echo_delay);
    v->max_bps = max_bps > 0 ? max_bps : 0;
}

void vfc_ans_webtv(vfc_ans_t *v, int on) { v->webtv_t1 = (uint8_t)(on != 0); }

int16_t vfc_ans_id(vfc_ans_t *v) { return scaled(v, vfc_id_tx(&v->id)); }

int vfc_ans_watch(vfc_ans_t *v, int16_t rx)
{
    tone_tick(&v->t800, rx);
    return v->t800.on;
}

void vfc_ans_start(vfc_ans_t *v, const ansam_t *ans)
{
    v->ans = *ans;
    v->heard800 = 1;
    enter(v, VFCA_ANS);
}

/* Repeated startup frames shared by the WebTV calls that lost carrier
 * after stepping up to 19200. C3 varies between calls. */
static int webtv_frames(const vfc_ans_t *v)
{
    return v->webtv_on && v->cf_n[0] && v->cf[0] == VFC_C0_WEBTV &&
           v->cf_n[1] >= 2 && v->cf[1] == 0x01125e25u &&
           v->cf_n[2] >= 2 && v->cx_n >= 2 && v->cx == 0x01700e08u;
}

static int webtv_levels(const vfc_ans_t *v)
{
    return webtv_frames(v) && (v->cf[2] == 0x01c5ce02u || v->cf[2] == 0x01b5de02u);
}

/* our training 1, or sequence 2 (n_s), from its first symbol */
static void tx_begin(vfc_ans_t *v, unsigned n_s)
{
    /* The complete profile is available only after the 800-baud frames.
     * Use v90d's -10 dBm0 reference for training and data. Keep the
     * configured gain for the tone, ID and 800-baud channel, and mute. */
    int gain = v->gain;
    if (gain && webtv_levels(v)) gain = vfc_gain_of_level(4988);
    vfc_mod_init(&v->mod, gain);
    if (v->rx.b3200) vfc_mod_3200(&v->mod);
    vfc_trn_init(&v->trn, V34_GPA, n_s);
    v->sym = 0;
}

/* a data symbol once the host has cleared down (vfc_cd_push) */
static void cd_push(vfc_ans_t *v)
{
    vfc_cd_push(&v->mod, &v->trn, &v->enc, v->rate, &v->clr_sym, &v->clr_ext, v->far_cd, 1);
}

/* (0.8.13) the receiver did not lock on what the S watch heard: drop it,
 * the receiver back to its start, and watch for an S again within the
 * same wait (VFCA_WAIT's; its S-bar timed from the new S) */
static void relisten(vfc_ans_t *v)
{
    int b3200 = v->rx.b3200;
    v->drop_bad = (uint16_t)(v->known_bad > UINT16_MAX ? UINT16_MAX : v->known_bad);
    if (v->s_drops < UINT8_MAX) v->s_drops++;
    v->known_bad = 0;
    v->s_heard = v->synced = 0;
    v->e_acc = 0; v->e_n = 0; v->e_run = 0;
    v->far_acc = 0; v->far_n = 0;
    vfc_rx_init(&v->rx, &v->shell, V34_GPC, v->put, v->user);
    if (b3200) vfc_rx_3200(&v->rx);
}

/* ---- (0.9.0) the caller's retrain request (vfc_ans.h VFCA_RN) ----
 * Its R and E words on the receiver's bits (rn_win, the newest in bit 63):
 * the oldest of four is rn_win's low 16 bits, the newest its top 16 */
#define RN_WAIT_MS  30000   /* its E by then: a Courier gave up its request 30.4 s
                               after it began, unanswered (vfcrt-2, -3, 2026-12-11) */
#define RN_BACK     32      /* its pattern again (no E): its reversal to come again */
#define RN_REV      4       /* its reversal's symbols in a row (a Courier sends 8): two
                               were heard in its pattern on a replay of vfcrt-3, where
                               the echo of the bench's cleardown met ours cancelled */
#define RN_SYNC     (2 + 23)    /* bits before the descrambler's are right (its first
                                   symbol's two; its 23) */
#define RN_E_REPS   4

/* A bounded experiment on the measured 19200 profiles. No adjustment
 * from local receive SNR alone. One trial per rate exchange, no stacking.
 * Keep it only if the peer acknowledges a frame after the ramp. */
static void trial_restore(vfc_ans_t *v)
{
    if (v->trial.active) {
        v->trial.active = 0;
        supnote(&v->note, SUPR_VFC_TX_RESTORE, SUPA_REPAIR, CEV_NONE, 0);
    }
}

void vfc_ans_feedback(vfc_ans_t *v, int stalled, int blocked, unsigned ack)
{
    if (!vfc_ans_data(v) || v->rate != &v->short_tx || v->clr || v->far_cd ||
        v->quiet || blocked) {
        trial_restore(v);
        return;
    }
    if (v->trial.active) {
        int age = v->t - v->trial.started;
        if (age >= MS8(40) && ack != v->trial.ack) v->trial.confirmed = 1;
        v->trial.ack = (uint8_t)ack;
        if ((!v->trial.confirmed && age >= MS8(1800)) || (v->trial.confirmed && stalled))
            trial_restore(v);
    } else if (stalled && !v->trial.spent && v->mod.gain > 0) {
        v->trial.base = v->mod.gain;
        v->trial.spent = v->trial.active = 1;
        v->trial.ack = (uint8_t)ack;
        v->trial.started = v->t;
        supnote(&v->note, SUPR_VFC_TX_TRIAL, SUPA_REPAIR, CEV_TX_AGAIN, 0);
    }
    if (v->trial.active) v->trial.fresh = MS8(50);
}

static void trial_tick(vfc_ans_t *v)
{
    int target = v->trial.base;
    if (v->trial.active) {
        if (v->clr || v->far_cd || v->quiet || !v->trial.fresh) trial_restore(v);
        else {
            v->trial.fresh--;
            target += (target * 35 + 500) / 1000;  /* +0.30 dB */
        }
    }
    /* One Q12 unit per sample, about 18 ms at the profile level. */
    if (v->mod.gain < target) v->mod.gain++;
    else if (v->mod.gain > target) v->mod.gain--;
    else if (!v->trial.active) v->trial.base = 0;
}

/* its held carrier or short rate request confirmed in data mode: our
 * answer from our next symbol; the host's data stops (modem/ans_vfc.c) */
static void rn_begin(vfc_ans_t *v, int32_t k)
{
    const qamrx_t *q = &v->rx.q;
    if (v->trial.base) {
        trial_restore(v);
        v->mod.gain = v->trial.base;
    }
    memset(&v->trial, 0, sizeof v->trial);
    enter(v, VFCA_RN);
    vfc_f8rx_init(&v->f8, 1025, V34_GPC);
    v->short_n = v->short_r = 0;
    v->rn_c0_run = 0; v->rn_c0_at = 0;
    v->rn_at = k;
    if (v->rn_n < UINT16_MAX) v->rn_n++;
    v->rn_sym = 0; v->rn_retry = 0; v->rn_e_at = -1;
    v->rn_rx = 0; v->rn_rev = 0; v->rn_r = v->rn_e = 0; v->rn_win = 0; v->rn_bits = 0;
    v->rn_q = (uint8_t)(q->zr >= 0 ? (q->zi >= 0 ? 0u : 3u) : (q->zi >= 0 ? 1u : 2u));
}

/* On 3429-baud WebTV calls a short hold (56 or 57 symbols observed)
 * can go straight into a reversal and R. The hold alone also opens a
 * cleardown. Keep receiving data until four complete, aligned copies of
 * one valid offer follow the descrambler's settling time.
 * The training decoder is free during data. Keep its phase for E. */
static void rn_short_watch(vfc_ans_t *v, int32_t k, int prev_x, int prev_y)
{
    const qamrx_t *q = &v->rx.q;
    unsigned point, b, i;
    if (!v->webtv_on || !v->cf_n[0] || v->cf[0] != VFC_C0_WEBTV || v->rx.b3200 ||
        !vfc_rx_pattern_level(&v->rx)) {
        v->short_n = 0;
        return;
    }
    point = q->zr >= 0 ? (q->zi >= 0 ? 0u : 3u) : (q->zi >= 0 ? 1u : 2u);
    if (!v->short_n) {
        unsigned prev = prev_x >= 0 ? (prev_y >= 0 ? 0u : 3u) : (prev_y >= 0 ? 1u : 2u);
        if (point != ((prev + 2u) & 3u)) return;
        vfc_tdem_init(&v->tdem, V34_GPC, prev);
    } else if (v->short_n < RN_REV && point != v->tdem.q) {
        v->short_n = 0;
        return;
    }
    b = vfc_tdem_put(&v->tdem, point);
    i = v->short_n++;
    /* Skip the reversal and two words (32 bits > RN_SYNC). */
    if (i < VFC_CD_REV + 16) return;
    /* In data mode rn_win is idle. Four words overwrite all 64 bits,
     * including any previous exchange. Keep the same bit order as rn_rx. */
    v->rn_win = (v->rn_win >> 2) | (uint64_t)b << 62;
    if (v->short_n == VFC_CD_REV + 16 + 4 * 8) {
        uint16_t r = (uint16_t)v->rn_win;
        if (!vfc_rate_ok(r) || !(r & v->r_ours & VFC_RATE_BITS) ||
            v->rn_win != 0x0001000100010001ULL * r) {
            v->short_n = 0;
            return;
        }
        rn_begin(v, k);
        v->short_r = 1;
        v->rn_rx = 1;
        v->rn_r = r;
        v->rn_win = 0x0001000100010001ULL * r;
        v->rn_bits = v->tdem.n;
    }
}

/* its cleardown in the exchange: our carrier held as data mode holds it
 * (tick_state, vfc.h VFC_HOLD_MS), our words R with no rate */
static void rn_far_cd(vfc_ans_t *v)
{
    v->far_cd = 1;
    v->quiet = 0; v->hold = 0; v->gone = -1;
}

static void scale_units(vfc_rate_t *out, const vfc_rate_t *rt, int permille)
{
    *out = *rt;
    out->scale = (uint16_t)((rt->scale * permille + 500) / 1000);
    out->u_re = (int16_t)((rt->u_re * permille + 500) / 1000);
    out->u_im = (int16_t)((rt->u_im * permille + 500) / 1000);
}

/* The two WebTV profiles raise data amplitude relative to 14400 by
 * about 5.6% at 16800 and 13.6% at 19200. Match the incoming lattice
 * independently of transmission. On the way back keep the working
 * 16800 level and mirror only the step from 16800 to 19200 (~7.5%).
 * The training points, rate bits and mapping are unchanged. */
static const vfc_rate_t *short_units(vfc_ans_t *v, const vfc_rate_t *rt)
{
    if (!v->short_r || !webtv_levels(v) || (rt->bps != 16800 && rt->bps != 19200)) return rt;

    scale_units(&v->short_rx, rt, rt->bps == 16800 ? 1056 : 1136);
    if (rt->bps == 19200) {
        scale_units(&v->short_tx, rt, 1075);
        v->rate = &v->short_tx;
    }
    return &v->short_rx;
}

/* a symbol of its answer: its pattern (rn_rx 0), then its reversal, R and E
 * (1), on 4-point decisions. The equaliser stays the data mode's (its
 * pattern is not at the training's level: 2.7 dB under it on the bench);
 * the carrier loop follows; the clock coasts on its pattern, which has no
 * transitions, and follows from its reversal */
static void rn_rx(vfc_ans_t *v, int32_t k)
{
    unsigned q, b, i;
    if (v->rn_rx == 0) {
        q = vfc_rx_dec4(&v->rx, QRX_CARRIER, 12);
        qamrx_coast(&v->rx.q);
        /* A fresh held carrier supersedes the short offer. Allow the
         * usual WebTV C0 restart within the original deadline. */
        if (vfc_rx_pattern(&v->rx) >= VFC_RT_DET && v->short_r) {
            v->short_r = 0;
            v->rn_r = 0;
        }
        /* Silence has a quadrant too. Do not treat loss of the held
         * carrier as a reversal or replace the last reliable quadrant. */
        if (!vfc_rx_pattern_level(&v->rx)) { v->rn_rev = 0; return; }
        if (q != ((v->rn_q + 2u) & 3u)) { v->rn_q = (uint8_t)q; v->rn_rev = 0; return; }
        /* its reversal: RN_REV symbols of it, then its bits from the first */
        if (++v->rn_rev < RN_REV) return;
        v->rn_rx = 1; v->rn_win = 0; v->rn_bits = 0;
        vfc_tdem_init(&v->tdem, V34_GPC, v->rn_q);
        for (i = 1; i < RN_REV; i++) (void)vfc_tdem_put(&v->tdem, q);
    } else {
        q = vfc_rx_dec4(&v->rx, QRX_CARRIER | QRX_TIMING, 12);
        if (vfc_rx_pattern(&v->rx) >= RN_BACK) {
            /* back on its pattern, no E: its next reversal */
            v->rn_rx = 0; v->rn_q = (uint8_t)q; v->rn_rev = 0;
            return;
        }
    }
    b = vfc_tdem_put(&v->tdem, q);
    for (i = 0; i < 2; i++) {
        unsigned w0, w1, w2, w3;
        v->rn_win = v->rn_win >> 1 | (uint64_t)((b >> i) & 1u) << 63;
        if (++v->rn_bits < RN_SYNC + 32) continue;
        w0 = (unsigned)(v->rn_win >> 48); w1 = (unsigned)(v->rn_win >> 32) & 0xFFFFu;
        if (w0 != w1) continue;
        if (vfc_rate_ok(w0)) { v->rn_r = (uint16_t)w0; continue; }
        if (v->rn_bits < RN_SYNC + 48) continue;
        w2 = (unsigned)(v->rn_win >> 16) & 0xFFFFu;
        if (w2 != w0) continue;
        if (w0 == VFC_RATE_NONE || w0 == VFC_E_NONE) {
            /* R or E with no rate, VFC_CD_REPS alike: its cleardown */
            if (w0 == VFC_E_NONE) v->rn_e = (uint16_t)w0;
            rn_far_cd(v);
            return;
        }
        if (v->rn_bits < RN_SYNC + 64) continue;
        w3 = (unsigned)v->rn_win & 0xFFFFu;
        if (w3 == w0 && vfc_rate_e_bps(w0)) {
            const vfc_rate_t *rt = vfc_rate_of_bps(vfc_rate_e_bps(w0));
            v->rn_e = (uint16_t)w0;
            /* a rate both ways, one we offered and it did (its R, heard) */
            if (!rt || !(v->r_ours & rt->bit) || (v->rn_r && !(v->rn_r & rt->bit))) { fail(v, VFCA_ERR_BAD_E); return; }
            if (v->rx.b3200) rt = &vfc_3200_14400;
            v->rate = rt;
            vfc_shell_init(&v->shell, rt);
            /* its data from the symbol after its E's last, as in its sequence 2 */
            v->rx_data_at = k + 1;
            vfc_rx_data_begin(&v->rx, short_units(v, rt));
            v->rn_rx = 2;
            return;
        }
    }
}

/* our answer's next symbol (vfc_rn_q): our pattern and its reversal, then
 * our R until the caller's E is heard (a word's first symbol decides),
 * our E four times, then data. R with no rate once its cleardown is
 * heard; the host's cleardown takes over at a word's first symbol (or in
 * the pattern) as our own (cd_push, from where the answer stands). 1:
 * data mode from this symbol on (VFCA_DATA, nothing pushed) */
static int rn_push(vfc_ans_t *v)
{
    const unsigned third_at = 2u * VFC_CD_LEN + VFC_RT_DET;
    uint32_t i = v->rn_sym;
    unsigned w;
    /* After 150 R words, repeat only for a caller still holding its
     * request. Keep the original receive state and exchange deadline.
     * A 14400-only WebTV held through both preambles. For that layout
     * alone, try a third after the next 150 R words. */
    if ((i == VFC_CD_LEN ||
         (i == third_at && v->rn_retry == 1 &&
          v->webtv_on && v->cf_n[0] && v->cf[0] == VFC_C0_WEBTV && v->r_far == VFC_RATE_14400)) &&
        !v->rn_rx && !v->rn_rev && !v->rn_r && !v->clr && !v->far_cd &&
        v->rx.pat_run >= VFC_RT_DET)
        v->rn_retry++;
    if (v->rn_retry) {
        /* Prefix each retry with one more even-length detection interval.
         * The preceding retry already consumed its own extra interval. */
        unsigned lead = v->rn_retry * VFC_RT_DET;
        i -= v->rn_retry == 1 ? VFC_CD_LEN : third_at;
        i = i < lead ? (i & 1u) : i - lead;
    }
    if (i >= VFC_CD_PRE + VFC_CD_REV && (i - VFC_CD_PRE - VFC_CD_REV) % 8u == 0) {
        if (v->clr && !v->far_cd) {
            v->clr_sym = VFC_CD_DATA + VFC_CD_PRE + VFC_CD_REV;
            enter(v, VFCA_DATA);
            return 1;
        }
        if (v->rn_e_at < 0 && v->rn_rx == 2 && !v->far_cd) v->rn_e_at = (int32_t)i;
        if (v->rn_e_at >= 0 && i >= (uint32_t)v->rn_e_at + 8u * RN_E_REPS) {
            /* data from the symbol after our E, at j^m, m = qE - 2 (7.6) */
            vfc_enc_init(&v->enc, &v->shell, v->rate, V34_GPA, v->get, v->user);
            v->sym = 0;
            enter(v, VFCA_DATA);
            return 1;
        }
    } else if (i < VFC_CD_PRE + VFC_CD_REV && v->clr) {
        v->clr_sym = (uint16_t)(VFC_CD_DATA + i);
        enter(v, VFCA_DATA);
        return 1;
    }
    w = v->far_cd ? VFC_RATE_NONE : v->rn_e_at >= 0 ? vfc_e_of(v->rate) : v->r_ours;
    vfc_mod_push_q(&v->mod, vfc_rn_q(&v->trn, i, 1, w));
    v->rn_sym++;
    return 0;
}

/* the receiver's symbol k (spec 7.7) */
static void rx_symbol(vfc_ans_t *v)
{
    int32_t k = v->rx.q.nsym - 1;
    if (k < RX_KNOWN) {
        /* the caller's training 1, known: its 2-point and absolute
         * segments, a Courier's and a WebTV's alike */
        unsigned q = vfc_trn_next(&v->known, 3u);
        if (k >= 600) {
            unsigned d = v->rx.q.zr >= 0 ? (v->rx.q.zi >= 0 ? 0u : 3u) : (v->rx.q.zi >= 0 ? 1u : 2u);
            v->known_bad += d != q;
        }
        vfc_rx_known(&v->rx, q, QRX_EQ | QRX_CARRIER | (k > 300 ? QRX_TIMING : 0), k < 600 ? 10 : 11);
        if (k == RX_KNOWN - 1) {
            if (v->webtv_t1 && v->known_bad > KNOWN_BAD_MAX) { relisten(v); return; }
            vfc_tdem_init(&v->tdem, V34_GPC, q);
        }
        return;
    }
    if (v->rx_data_at < 0) {
        /* the rest of its training 1 and its sequence 2 on 4-point
         * decisions: its switch, then its R and E (6.3, 7.7) */
        unsigned q = vfc_rx_dec4(&v->rx, QRX_EQ | QRX_CARRIER | QRX_TIMING, 11), b = vfc_tdem_put(&v->tdem, q), i;
        for (i = 0; i < 2; i++) {
            unsigned bit = (b >> i) & 1u;
            v->win = (v->win >> 1) | ((uint64_t)bit << 63);
            if (v->rx_sw >= 0) {
                if (v->webtv_t1 && !vfc_msgrx_done(&v->msg)) vfc_msgrx_bit(&v->msg, bit);
                else if (v->webtv_on && v->msg.n == VFC_MSG_BLOCKS && !(v->post_ones & 0x8000u)) {
                    if (!bit) v->post_ones |= 0x8000u;
                    else if (v->post_ones < 2 * R_WAIT_ONES) v->post_ones++;
                }
                continue;
            }
            if (bit) { if (v->sw_ones < SW_ONES) v->sw_ones++; v->sw_zeros = 0; }
            else if (v->sw_ones >= SW_ONES && ++v->sw_zeros == SW_ZEROS) v->rx_sw = k - 7;
        }
        v->nbits += 2;
        /* An overlapping caller can reach this point before we finish T1. */
        if (v->rx_sw >= 0 && k >= v->rx_sw + SEQ2_AFTER_SW && v->state == VFCA_WAIT) {
            /* our R: the rates the line carries, from the receiver's error
             * on the caller's training 1 (we silent) and our echo's residue */
            v->line_db10 = (int16_t)vfc_line_db10(v->rx.q.mse, v->res_n ? v->res_acc / v->res_n : -1,
                                                  v->far_n ? v->far_acc / v->far_n : 0);
            v->r_ours = v->rx.b3200 ? VFC_RATE_14400 : (uint16_t)vfc_r_of(vfc_rates_for(v->line_db10, v->max_bps));
            v->seq2.r = v->r_ours;
            /* (0.9.0) the caller's clock: a Rockwell's, ours at it */
            v->clock_ppm = (int16_t)vfc_clock_ppm(&v->rx.q);
            v->rockwell = (uint8_t)(!v->rx.b3200 && v->webtv_t1 &&
                                    v->clock_ppm >= VFC_RW_PPM_MIN && v->clock_ppm <= VFC_RW_PPM_MAX);
            tx_begin(v, VFC_S2_LEN);
            if (v->rockwell) vfc_mod_rockwell(&v->mod);
            enter(v, VFCA_SEQ2);
        }
        if (v->nbits >= 32) {
            unsigned a = (unsigned)(v->win >> 32) & 0xFFFFu, c = (unsigned)(v->win >> 48);
            if (a == c && vfc_rate_ok(c)) v->r_far = (uint16_t)c;
        }
        if (v->nbits >= 64) {
            unsigned e = (unsigned)v->win & 0xFFFFu;
            if (((unsigned)(v->win >> 16) & 0xFFFFu) == e && ((unsigned)(v->win >> 32) & 0xFFFFu) == e
                && (unsigned)(v->win >> 48) == e && vfc_rate_e_bps(e)) {
                const vfc_rate_t *rt = vfc_rate_of_bps(vfc_rate_e_bps(e));
                v->e_far = (uint16_t)e;
                /* its rate is ours both ways (DG898): one we offered, and
                 * one it did (its R, when heard) */
                if (!rt || !(v->r_ours & rt->bit) || (v->r_far && !(v->r_far & rt->bit))) {
                    fail(v, VFCA_ERR_BAD_E);
                    return;
                }
                if (v->rx.b3200) rt = &vfc_3200_14400;
                v->rate = rt;
                v->seq2.e = (uint16_t)vfc_e_of(rt);     /* our E: the transmitter on our R's next block end */
                vfc_shell_init(&v->shell, rt);
                /* frame 0 is the symbol after its E's last (7.7) */
                if (v->rn_left) v->rn_rx = 2; /* full retrain, new E */
                v->rx_data_at = k + 1;
                v->e_acc = 0; v->e_n = 0; v->e_blocks = 0;     /* now lost_watch's */
                vfc_rx_data_begin(&v->rx, rt);
                return;
            }
        }
        if (v->rx_sw < 0 && k > SW_LATE) fail(v, VFCA_ERR_NO_SWITCH);
        else if (v->rx_sw >= 0 && k > v->rx_sw + (waits_late(v) ? E_AFTER_SW_WEBTV : E_AFTER_SW)) fail(v, VFCA_ERR_NO_E);
        return;
    }
    /* the far's cleardown heard: nothing more to decode; our carrier held
     * (tick_state, vfc.h VFC_HOLD_MS) */
    if (v->far_cd) return;
    /* (0.9.0) its answer to ours, after its retrain request, until its
     * data comes again */
    if (v->state == VFCA_RN && v->rn_rx < 2) { rn_rx(v, k); return; }
    if (vfc_rx_data(&v->rx, QRX_EQ | QRX_CARRIER | QRX_TIMING, 12)) {
        v->far_cd = v->clr ? 2 : 1;
        v->quiet = 0; v->hold = 0; v->gone = -1;
        return;
    }
    {
        unsigned held = v->rx.pat_run;
        int prev_x = v->rx.pat_x, prev_y = v->rx.pat_y;
        unsigned run = vfc_rx_pattern(&v->rx);
        if (v->state != VFCA_DATA || v->clr) return;
        if (run >= VFC_RT_DET) rn_begin(v, k);
        else if (v->short_n || (!run && held >= 48 && held <= 64))
            rn_short_watch(v, k, prev_x, prev_y);
    }
}

/* the receiver, from the caller's S on */
static void rx_sample(vfc_ans_t *v, int16_t rx)
{
    if (!v->synced) {
        if (vfc_rx_sdet(&v->rx, rx)) {
            int i;
            vfc_rx_sync(&v->rx, 2 * VFC_SBAR_LEN + 1);      /* the first symbol after S-bar */
            vfc_trn_init(&v->known, V34_GPC, VFC_S1_LEN);
            for (i = 0; i < RX_PRE; i++) (void)vfc_trn_next(&v->known, 3);
            v->synced = 1;
        }
        (void)vfc_rx_tick(&v->rx, rx);      /* the input's power for the AGC */
        return;
    }
    /* the caller's training 1, we silent: its power for our R */
    if (v->state == VFCA_WAIT && v->rx.q.nsym > FAR_FROM) { v->far_acc += (int32_t)rx * rx; v->far_n++; }
    if (vfc_rx_tick(&v->rx, rx)) rx_symbol(v);
}

/* the echo canceller's first step: past the delay's measurement (or at
 * once, the delay given: vfc_ans_line) */
#define EC_FAST_N  4000
static int32_t ec_from(const vfc_ans_t *v) { return v->echo_delay < 0 ? ECDLY_SAMPLES : 0; }

/* the caller's S over our echo (5.3): 5 ms blocks, two in a row 6 dB over
 * the echo of our ones and over -35 dBm0 (an echo 10 dB under the
 * caller's signal still lets it through; each block's energy varies far
 * less than 6 dB). Heard at the second block's end: the cut is timed
 * from the first's. A WebTV's (webtv_on): 6 dB over our echo's residue
 * late in training 1 and over S_FLOOR_WEBTV */
static void s_watch(vfc_ans_t *v, int16_t rx)
{
    v->e_acc += (int32_t)rx * rx;
    if (++v->e_n < E_BLOCK) return;
    /* Overlapping training: use the frozen canceller and the WebTV
     * floor after the channel tail. S-bar and known symbols verify lock. */
    if (!v->rx.b3200 && v->t >= E_SETTLE && v->t >= ec_from(v) && v->sym < v->t1_sw) {
        v->e_base += v->e_acc; v->e_blocks++;
    } else if (v->rx.b3200 ? v->t1_n >= MS8(60) : v->sym >= v->t1_sw && v->e_blocks > 0) {
        int64_t base = v->rx.b3200 ? 0 : v->e_base / v->e_blocks;
        int64_t floor = v->rx.b3200 ? S_FLOOR_WEBTV : E_FLOOR;
        if ((v->webtv_on || in_silence(v)) && v->res_n > 0) {
            base = v->res_acc * E_BLOCK / v->res_n; floor = S_FLOOR_WEBTV;
        }
        v->e_run = (v->e_acc > floor && v->e_acc > 4 * base) ? (uint8_t)(v->e_run + 1) : 0;
        if (v->e_acc > v->s_peak) v->s_peak = v->e_acc;
        if (v->e_run >= 2) {
            v->s_heard = 1;
            v->t_end = v->t + S_CUT - E_BLOCK;
            v->s_at = v->t1_n;
            v->s_late = (uint8_t)in_silence(v);
        }
    }
    v->e_acc = 0; v->e_n = 0;
}

/* the caller's carrier gone in data mode (vfc_lost) */
static void lost_watch(vfc_ans_t *v, int16_t rx)
{
    if (!vfc_lost(&v->e_acc, &v->e_n, &v->e_blocks, &v->quiet, rx)) return;
    supnote(&v->note, SUPR_VFC_LOST, SUPA_GIVE_UP, CEV_OF(WHY_RX_LOST), 0);
    fail(v, VFCA_ERR_LOST);
}

/* the caller's frames C0-C4 (spec 4.2, 10 row 5), told apart by their
 * step codes 000, 101, 010, 110, 111 (vfc_f8_step): logged for the call
 * log (v90m_get_vfc); a WebTV's mark, C0's step code again after C3,
 * moves our training 1's switch (vfc_ans_webtv). Our A frames do not
 * follow them */
static const int8_t c_of_step[8] = { 0, -1, 2, 3, -1, 1, -1, 4 };

static void c_frame(vfc_ans_t *v, uint32_t bits)
{
    int c = c_of_step[vfc_f8_step(bits)];
    if (c < 0) { if (v->cf_other < 255) v->cf_other++; return; }
    if (c == 0 && v->c3_heard) {
        /* C0's step code after C3: a WebTV's mark (vfc_ans_t.cx), C0 kept */
        if (v->cx_n && v->cx == bits) { if (v->cx_n < 255) v->cx_n++; }
        else { v->cx = bits; v->cx_n = 1; }
        if (v->cx_n >= 2) v->webtv = 1;
        return;
    }
    if (v->cf_n[c] && v->cf[c] == bits) { if (v->cf_n[c] < 255) v->cf_n[c]++; }
    else { v->cf[c] = bits; v->cf_n[c] = 1; }
    if (c == 3 && v->cf_n[3] >= 2) v->c3_heard = 1;
}

/* the start-up's receive side: the caller's frames, and its 1025 Hz
 * channel's onset by the alternation's line at 1425 Hz: 20 ms blocks, a
 * quarter of each, 2 in a row (4.3); A0 then at the first block's start +
 * 298.25 ms, training 1 at A0 + 703.5 ms (5.3) */
/* (0.8.13) the onset watch from our probe's start once the caller's
 * reversal has placed our marker: the caller's own marker (16 ms after
 * its 800 Hz, 96 ms of 625, 1425, 2225 and 3025 Hz: spec 10 row 3a) holds
 * a quarter of its power at 1425 Hz and ends 1066 samples after the
 * reversal, our start-up's sample 1027 then; in the Courier's replays it
 * passed for the onset at 305 and 625. Before, our start-up began 940 or
 * more after the reversal: the marker's last 126 samples or fewer, under
 * two blocks */
#define ONSET_FROM_REV  (VFC_A8_MARKER + 800)
/* (0.8.13) with the reversal placed, the onset to the sample, once the
 * block watch has it (two blocks on, the newest sample heard the second's
 * last, d): the 1425 Hz sum over OS_H samples (the alternation's other
 * line, 625 Hz, 800 Hz off: OS_H whole periods of it, cancelled) ending
 * at each sample from OS_BACK before d, and the onset OS_H / 2 - 1 before
 * the first after the last under half the sum ending at d (the
 * alternation by then: the second block passed). The block watch's
 * onset is up to 80 samples early, by where the channel begins in its
 * block (the first block passes with half of it or more), and A0 and our
 * training 1 moved with it: 9 ms apart over three WebTV field calls.
 * None found (not under half that far back, or only in the last block):
 * the block watch's. In samples back from d */
#define OS_RING     512
#define OS_H        40
#define OS_BACK     470
/* sample d - j, shifted down 1425 Hz at the watch's phase then (t->ph is
 * d + 1's), added to (sign 1) or taken from (-1) re, im */
static void os_z(const vfc_ans_t *v, int32_t j, int sign, int32_t *re, int32_t *im)
{
    const vfc_tone_t *t = &v->t1425;
    int32_t x = v->os_x[(v->os_pos + OS_RING - 1 - (uint32_t)j) % OS_RING];
    uint32_t ph = t->ph - t->dph * (uint32_t)(j + 1);
    int32_t c = sintab[((ph >> 22) + SIN_N / 4) & SIN_MASK], s = sintab[(ph >> 22) & SIN_MASK];
    *re += sign * ((x * c) >> 15); *im += sign * ((x * s) >> 15);
}
static int32_t onset_fine(const vfc_ans_t *v)
{
    int32_t re = 0, im = 0, j, under = -1;
    int64_t top;
    for (j = 0; j < OS_H; j++) os_z(v, j, 1, &re, &im);
    top = (int64_t)re * re + (int64_t)im * im;
    /* the sums ending at d - OS_BACK, then each sample on to d */
    re = im = 0;
    for (j = OS_BACK; j < OS_BACK + OS_H; j++) os_z(v, j, 1, &re, &im);
    for (j = OS_BACK; ; j--) {
        if (4 * ((int64_t)re * re + (int64_t)im * im) < top) under = j;
        if (j == 0) break;
        os_z(v, j - 1, 1, &re, &im);
        os_z(v, j - 1 + OS_H, -1, &re, &im);
    }
    /* the onset OS_H / 2 - 1 before the first sample at half or over:
     * back under + OS_H / 2 - 2 from d; in the last block, or none: none */
    if (under < 0 || under + OS_H / 2 - 2 < 160) return -1;
    return under + OS_H / 2 - 2;
}
static void s800_rx(vfc_ans_t *v, int16_t rx)
{
    if (vfc_f8rx_tick(&v->f8, rx)) c_frame(v, v->f8.frame);
    if (v->rev_st == VFC_REV_PLACED) {
        v->os_x[v->os_pos] = rx;
        v->os_pos = (uint16_t)(v->os_pos + 1 == OS_RING ? 0 : v->os_pos + 1);
    }
    if (!v->rn_left && v->onset_at < 0 && (v->rev_st == VFC_REV_WATCH || v->a8.n > ONSET_FROM_REV)
        && tone_tick(&v->t1425, rx) && v->t1425.on) {
        v->onset_at = v->onset_blk = v->a8.n - 2 * 160;
        if (v->rev_st == VFC_REV_PLACED) {
            int32_t back = onset_fine(v);
            if (back >= 0) v->onset_at = v->a8.n - 1 - back;
        }
        (void)vfc_a8_place_a0(&v->a8, v->onset_at + A0_AFTER_ONSET);
    }
    if (v->t1_at < 0 && vfc_a8_a0(&v->a8) >= 0) v->t1_at = vfc_a8_a0(&v->a8) + VFC_A8_T1_AFTER_A0;
}

/* A WebTV can abandon the short retrain and return to the 1025 Hz
 * channel. Require three identical startup C0s, 40 bits at 1600 bit/s
 * apart (allow one symbol of timing movement). Never interrupt a rate
 * agreement or cleardown. The ordinary R/E path runs until confirmed. */
static int rn_restart(vfc_ans_t *v, int16_t rx)
{
    int32_t gap, at, left;
    uint16_t count;
    uint8_t retry;
    uint32_t symbols;
    if (!v->webtv_on || !v->cf_n[0] || v->cf[0] != VFC_C0_WEBTV ||
        v->clr || v->far_cd || v->rn_r || v->rn_e || v->t >= MS8(RN_WAIT_MS) ||
        !vfc_f8rx_tick(&v->f8, rx)) return 0;
    gap = v->t - v->rn_c0_at;
    v->rn_c0_at = v->t;
    if (v->f8.frame != v->cf[0]) { v->rn_c0_run = 0; return 0; }
    if (gap < 190 || gap > 210) v->rn_c0_run = 0;
    if (++v->rn_c0_run < 3) return 0;

    /* Reacquire both directions without leaving the host's retrain.
     * Keep the request history and the configured line, not the old
     * equaliser, scramblers, frame counters or negotiated rate. */
    left = MS8(RN_WAIT_MS) - v->t;
    count = v->rn_n; at = v->rn_at; retry = v->rn_retry; symbols = v->rn_sym;
    ans_init(v, v->gain, v->get, v->put, v->user, 1);
    v->rn_left = left;
    v->rn_n = count; v->rn_at = at; v->rn_retry = retry; v->rn_sym = symbols;
    enter(v, VFCA_S800);
    vfc_f8rx_init(&v->f8, 1025, V34_GPC);
    /* The caller is already waiting for A0. Start our 2400 Hz channel
     * directly, skipping answer tone, marker and probe. */
    v->a8.n = VFC_A8_CHAN;
    (void)vfc_a8_place_a0(&v->a8, VFC_A8_CHAN + A0_AFTER_ONSET);
    v->t1_at = vfc_a8_a0(&v->a8) + VFC_A8_T1_AFTER_A0;
    return 1;
}

/* the echo canceller (spec 5.2: the caller is silent through our training
 * 1's ones): its delay measured on the first ECDLY_SAMPLES (unless given:
 * vfc_ans_line), then the step 1/4 for 0.5 s, 1/32 for the rest (a quarter
 * of the residue's misadjustment the slower step would leave costs the
 * data mode 3 dB; 1/32's, 0.1), then frozen before the caller's S can
 * arrive */
static int16_t tick_state(vfc_ans_t *v, int16_t rx);
static int ec_mu(const vfc_ans_t *v)
{
    if (v->rx.b3200 || v->state != VFCA_T1 || v->sym >= v->t1_sw || v->t < ec_from(v)) return -1;
    return v->t < ec_from(v) + EC_FAST_N ? 2 : 5;
}

int16_t vfc_ans_tick(vfc_ans_t *v, int16_t rx)
{
    int16_t y, e;
    if (v->state == VFCA_FAILED) return 0;
    if (v->rn_left && (v->clr || --v->rn_left == 0)) {
        fail(v, VFCA_ERR_RETRAIN);
        return 0;
    }
    if (v->t < INT32_MAX) v->t++;
    if (v->t1_n >= 0 && v->t1_n < INT32_MAX) v->t1_n++;
    /* our echo out: what we sent ecd.delay samples before the last tick's
     * sample is the newest the canceller holds */
#ifdef P34D_TRACE
    ecdly_put(&v->ecd, vfc_ans_trace_tx(v->last_tx));
#else
    ecdly_put(&v->ecd, v->last_tx);
#endif
    e = ec_tick(&v->ec, ecdly_ref(&v->ecd, 0), rx, ec_mu(v));
    ecdly_next(&v->ecd);
    if (!v->rx.b3200 && v->state == VFCA_T1 && v->sym < v->t1_sw) {
        if (v->echo_delay < 0 && v->t >= 1 && v->t <= ECDLY_SAMPLES && ecdly_measure(&v->ecd, v->t, rx, 1))
            ec_init(&v->ec);
        if (v->t >= ec_from(v) + RES_FROM) { v->res_acc += (int32_t)e * e; v->res_n++; }
    }
    if (v->trial.base) trial_tick(v);
    y = tick_state(v, e);
    v->last_tx = y;
    return y;
}

/* We must choose our training clock before the caller sends S. On full
 * WebTV restarts C3 varies even when the caller sends the same 3200-baud
 * training. Keep the two known C3 matches for incomplete frame logs.
 * For other C3 values require repeated C1, C2 and the post-C3 mark. */
static int webtv_restart_3200(const vfc_ans_t *v)
{
    if (!v->rn_left || !v->webtv_on || !v->cf_n[0] || v->cf[0] != VFC_C0_WEBTV || v->cf_n[3] < 2)
        return 0;
    if (v->cf[3] == 0x01a01e13u || v->cf[3] == 0x01000ec3u) return 1;
    return webtv_frames(v) && v->cf[2] == 0x01c5ce02u;
}

static int16_t tick_state(vfc_ans_t *v, int16_t rx)
{
    int16_t y = 0;
    if (v->s_heard) rx_sample(v, rx);
    switch (v->state) {
    case VFCA_ANS:
        ansam_run(&v->ans, &y, 1);
        y = add_sat(y, vfc_ans_id(v));
        /* (0.8.13) a block with the tone on: the reversal's level (rev_tick) */
        if (tone_tick(&v->t800, rx) && v->t800.run > 0) v->rev_ref = v->t800.m2;
        if (v->rev_st != VFC_REV_WATCH) ;   /* our tone's end set by the reversal */
        else if (v->t800.on) v->t_end = -1;
        else if (v->t_end < 0) v->t_end = v->t + ANS_TAIL;
        /* (0.8.13) the caller's reversal heard (this sample is rev_n - 1):
         * our tone's last sample REV_ANS_END - 1 after it, or this one */
        if (v->webtv_t1 && v->rev_st != VFC_REV_PLACED && rev_tick(v, rx) && v->rev_st == VFC_REV_HEARD) {
            int32_t left = v->rev_fast + REV_ANS_END - v->rev_n;
            v->t_end = v->t + (left > 0 ? left : 0);
        }
        if (v->t_end >= 0 && v->t >= v->t_end) {
            enter(v, VFCA_S800);
            vfc_a8_init(&v->a8);
            vfc_f8rx_init(&v->f8, 1025, V34_GPC);
            tone_init(&v->t1425, 1425, 160, 2, 1);
        } else if (v->t > MS8(VFCA_800_MAX_MS) && v->t800.on) fail(v, VFCA_ERR_800);
        break;
    case VFCA_S800:
        if (v->t1_at < 0 || v->a8.n < v->t1_at) {
            y = scaled(v, vfc_a8_tx(&v->a8));
            s800_rx(v, rx);
            /* (0.8.13) the reversal placed in our silence: the marker's
             * first sample REV_MARKER after it (rev_n is the next sample's) */
            if (v->rev_st == VFC_REV_HEARD && rev_tick(v, rx))
                (void)vfc_a8_marker_in(&v->a8, v->rev_at + REV_MARKER - v->rev_n);
            break;
        }
        /* our training 1, A0 + 703.5 ms (5.3): from this sample */
        if (v->onset_at < 0 && !v->rn_left) { fail(v, VFCA_ERR_ONSET); break; }
        v->zeros = 0;
        /* the switch and the WebTV adaptations, fixed for the start-up:
         * the frames have ended */
        v->webtv_on = (uint8_t)(v->webtv && v->webtv_t1);
        if (webtv_restart_3200(v)) {
            vfc_rx_3200(&v->rx);
        } else if (v->rn_left) {
            ec_init(&v->ec);
            vfc_ans_line(v, v->echo_delay, v->max_bps);
        }
        tx_begin(v, VFC_S1_LEN);
        v->t1_sw = v->webtv_on ? T1_SWITCH_WEBTV : T1_SWITCH;
        v->t1_n = 0;
        enter(v, VFCA_T1);
        /* fall through */
    case VFCA_T1:
        while (vfc_mod_want(&v->mod)) {
            vfc_mod_push_q(&v->mod, vfc_trn_next(&v->trn, v->sym < v->t1_sw ? 3u : 0u));
            if (v->sym >= v->t1_sw) v->zeros++;
            v->sym++;
        }
        y = vfc_mod_out(&v->mod);
        if (!v->s_heard) s_watch(v, rx);
        if ((!v->rx.b3200 && v->s_heard && v->t >= v->t_end) || v->zeros >= ZEROS_CUT) enter(v, VFCA_WAIT);
        break;
    case VFCA_WAIT:
        /* our training's last symbols ring out; the caller trains (a
         * WebTV's from now: its waits, S_WAIT_WEBTV and SBAR_MAX from its S) */
        y = vfc_mod_out(&v->mod);
        if (!v->s_heard) {
            s_watch(v, rx);
            if (v->t > (waits_late(v) ? S_WAIT_WEBTV : (ZEROS_MAX - ZEROS_CUT) * 7 / 3)) fail(v, VFCA_ERR_NO_S);
        } else if (!v->synced && (waits_late(v) ? v->t1_n - v->s_at : v->t) > SBAR_MAX) fail(v, VFCA_ERR_NO_SBAR);
        break;
    case VFCA_SEQ2:
        while (vfc_mod_want(&v->mod)) {
            uint32_t i = 2u * (v->sym >= vfc_trn_pre(VFC_S2_LEN) ? v->sym - vfc_trn_pre(VFC_S2_LEN) : 0u);
            int b1, b2;
            i -= 2u * v->r_repeat;
            /* our R on, a block at a time, until the caller's E is heard
             * (its rate then ours: rx_symbol); E_AFTER_SW bounds it */
            if (!v->e_far && v->seq2.r_reps < UINT16_MAX
                && i == (uint32_t)v->seq2.ones1 + VFC_MSG_BITS + v->seq2.ones2 + 8u + 16u * v->seq2.r_reps) {
                /* A WebTV may still be sending only ones after the fresh
                 * delimiter. Once more, include the complete message and
                 * its lead-in. Keep the scrambler, rates and E deadline.
                 * Any zero sets bit 15 and disqualifies both attempts. */
                unsigned wait = v->r_repeat ? 2 * R_WAIT_ONES : R_WAIT_ONES;
                if (!v->msg_repeated && !v->r_far && v->post_ones >= wait &&
                    !(v->post_ones & 0x8000u) && v->cf_n[0] && v->cf[0] == VFC_C0_WEBTV) {
                    uint32_t from = v->r_repeat ? 0 : (uint32_t)v->seq2.ones1 + VFC_MSG_BITS;
                    v->msg_repeated = v->r_repeat != 0;
                    v->r_repeat += (uint16_t)((i - from) / 2u);
                    i = from;
                    v->seq2.r_reps = R_REPS;
                } else v->seq2.r_reps++;
            }
            b1 = vfc_seq2_bit(&v->seq2, i); b2 = vfc_seq2_bit(&v->seq2, i + 1);
            if (b1 < 0 || b2 < 0) {
                /* data from the symbol after our E (14400: our symbol
                 * 2267), at j^m, m = qE - 2 (7.6) */
                vfc_enc_init(&v->enc, &v->shell, v->rate, V34_GPA, v->get, v->user);
                v->sym = 0;
                v->rn_left = 0;
                enter(v, VFCA_DATA);
                break;
            }
            vfc_mod_push_q(&v->mod, vfc_trn_next(&v->trn, (unsigned)b1 | (unsigned)b2 << 1));
            v->sym++;
        }
        if (v->state == VFCA_DATA) {
            while (vfc_mod_want(&v->mod)) { vfc_mod_push_pt(&v->mod, v->rate, vfc_enc_symbol(&v->enc), (v->trn.q + 2u) & 3u); v->sym++; }
        }
        y = vfc_mod_out(&v->mod);
        break;
    case VFCA_RN:
        if (rn_restart(v, rx)) return 0;
        while (vfc_mod_want(&v->mod) && v->state == VFCA_RN) (void)rn_push(v);
        /* fall through */
    case VFCA_DATA:
        if (v->state == VFCA_DATA)
            while (vfc_mod_want(&v->mod)) {
                if (v->clr) cd_push(v);
                else vfc_mod_push_pt(&v->mod, v->rate, vfc_enc_symbol(&v->enc), (v->trn.q + 2u) & 3u);
                v->sym++;
            }
        y = vfc_mod_out(&v->mod);
        /* (the caller's data began before ours: its E heard, SEQ2) */
        lost_watch(v, rx);
        /* the far's cleardown heard: our carrier until its has gone and
         * VFC_HOLD_TAIL_MS more, VFC_HOLD_MS from the hearing at most (vfc.h) */
        if (v->far_cd && v->state != VFCA_FAILED) {
            if (v->gone < 0 && v->quiet) v->gone = MS8(VFC_HOLD_TAIL_MS);
            else if (v->gone > 0) v->gone--;
            if (v->gone == 0 || ++v->hold >= MS8(VFC_HOLD_MS)) fail(v, VFCA_ERR_CLEARDOWN);
        }
        if (v->state == VFCA_RN && v->t >= MS8(RN_WAIT_MS)) fail(v, VFCA_ERR_RETRAIN);
        break;
    default:
        break;
    }
    return y;
}

int vfc_ans_snr_db10(const vfc_ans_t *v)
{
    return v->rx_data_at >= 0 ? vfc_rx_data_snr_db10(&v->rx) : vfc_rx_snr_db10(&v->rx);
}
