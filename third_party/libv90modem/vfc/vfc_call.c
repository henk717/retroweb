/* v90d/vfc - V.FC's caller (vfc_call.h; spec 10). */
#include "vfc_call.h"
#include "vfc_priv.h"
#include "../modem/sintab.h"
#include "../modem/callev.h"
#include <string.h>

/* ---- timings (samples at 8 kHz from our 800 Hz's first: t) ------------ */

#define MS8(ms) ((int32_t)(ms) * 8)
#define T_800_END   2400        /* the 800 Hz, 300 ms (spec 10 row 2) */
#define T_MARKER    2528        /* after 16 ms of silence (row 3a) */
#define T_PROBE     3296        /* the marker is 96 ms */
#define CH_GAP      17          /* the probe's end to our channel (row 3b) */
#define CH_ALT      85          /* the channel's alternation symbols (row 4) */
#define CH_PREMSG   203
/* our channel after the answerer's alternation is heard: c12 sent it
 * 201-228 samples after the alternation's first heard sample (row 3b: about
 * 25 ms; the Courier's own 32-46 ms). The detector crosses 70-74 samples
 * after that sample (c12-1..5), so + 135: about 26 ms */
#define ALT_TO_CH   135
#define ALT_MAX     MS8(2000)   /* no alternation 2 s into our probe: none */
#define ALT_ARM     400         /* the alternation watched from 50 ms into its marker */
#define ALT_P_MIN   640000      /* its marker: a line over amplitude 100 (-47 dBm0) */
/* C1 on the first C0 copy's end at least A0_TO_C1 samples after the frame
 * receiver has A0 (its last bit's symbol and some 10 samples): c12 began
 * it 387-398 samples after, its 8th copy (7 of C0, as the Courier sent,
 * row 5); so does this, half a copy either way */
#define A0_TO_C1    290
#define C4_COPIES   10          /* C4 x 10, then a header and 6 bits (the Courier's, c12's) */
#define A0_MAX      MS8(3000)   /* C0 for 3 s at most (spec 9: the Courier's 2.99 s) */
#define S_MAX       MS8(2000)   /* the answerer's training 1 after our channel's end */
#define C4_TAIL     21          /* a header and 6 bits of C4 more (row 5) */
#define CH_TAIL     30          /* the last symbol's pulse after its centre */
/* training 1 and sequence 2 (spec 5.2, 6) */
#define T1_SWITCH   8628        /* ones -> zeros, symbol */
#define RX_PRE      (VFC_S1_LEN + VFC_SBAR_LEN)
#define RX_SWITCH   (T1_SWITCH - RX_PRE)    /* the receiver's symbol of the answerer's switch */
/* our training 1 at its S heard + 2.5414 s (row 6). The Courier's S is
 * some 48 symbols over 420 (c12: its S began 111 samples before 420 symbols
 * ahead of its S-bar), so that is its switch heard + 12 ms (not 25), where
 * c12 sent it: the receiver has a symbol 70-75 samples after its centre,
 * and c12 began 34-36 samples after the switch's symbol was out */
#define RX_T1       (RX_SWITCH + 10)
/* its training 1's S-bar taken from this far after its A0 (a0_at) and no
 * sooner: the reversal comes 6,425 samples after A0 from our answerer at
 * any delay, 6,551 to 6,560 from the Courier (c12-1..5); its A frames'
 * channel, still arriving when we fall quiet, looks like S and a reversal
 * to the detector with a one-way delay of 32 to 40 ms (test_call: at
 * +5,032, the whole training then missed) */
#define RX_S_FROM   5800
#define RX_T1_KNOWN (RX_SWITCH + 150)       /* its zeros known this far (they run until our S
                                               reaches it + 20.7 ms, spec 5.3) */
#define SEQ2_CUT    195         /* our zeros cut 25.5 ms after its sequence 2's S (row 7) */
#define E_BLOCK     40          /* 5 ms blocks: its sequence 2's S over our echo */
#define E_SETTLE    MS8(1000)   /* our echo's level, cancelled, from 1 s into training 1 */
#define E_FLOOR     (78000LL * E_BLOCK)     /* a block at -35 dBm0 */
#define EC_FROM     MS8(200)    /* the answerer silent (its zeros cut 20.7 ms after our S
                                   arrives, spec 5.3) */
#define SBAR_MAX    MS8(400)
#define RX2_KNOWN   (VFC_TWO_LEN + VFC_ABS_LEN)     /* its sequence 2's known symbols after S-bar */
/* our 01010101 at its R heard + 10.6 ms (row 9), R timed from its
 * 01010101's first bit, the first 0 after its message's ones: R 4 symbols
 * later, our receiver's delay 70-75 samples. Z_TO_RE samples after that 0
 * is out here. The Courier times its 01010101 from the caller's signal: it
 * came 4412-4414 samples after the caller's sequence 2's S in all ten
 * bench calls (c12-1..5, v90d calling; vfc3/vfc75/vfcbye-we-call, ours),
 * while in c12, where v90d's training 1 began 74-81 samples after the
 * Courier's switch heard (v90d sent on a 10 ms grid), it spread over 10
 * samples from that switch (#70). v90d sent 410 ones in each; 7 gives 410
 * from 4412 to 4414 (5 gave 408 at 4412-4413: our 01010101 a symbol early
 * in four of our five calls). Replayed, our training 1 starts where the
 * switch puts it, not where v90d's did, so c12 gives 412 410 404 406 410
 * (test_replay checks each 01010101 within a symbol of v90d's) */
#define Z_TO_RE     7
#define SEQ2_SYMS_MAX 27000    /* our ones waiting for its R, 7.9 s (the Courier's, spec 9) */
#define ZEROS_MAX   (VFC_T1_ZEROS_MAX / 2)  /* our zeros: 0.96 s (the Courier's, 5.2) */
#define E_WAIT      1200        /* our data symbols without its E: none */
#define R_REPS      8           /* our R at least this often (row 9) */
/* the start-up's estimate of the line (vfc_ans.c's): our echo's residue
 * from this far past the canceller's start to our switch; the answerer's
 * training 1 from this symbol of the receiver's to our training 1 */
#define RES_FROM    (EC_FAST_N + 4000)
#define FAR_FROM    600

/* ---- tables and helpers ---- */

static const uint8_t step_of[4] = { 3, 0, 2, 1 };       /* spec 3.4: first | second << 1 -> step */
#define FRAME_HDR 0x121Bu       /* 001001000011011, frame bit 0 in bit 14 */
static const char premsg[CH_PREMSG + 1] =
    "10101010101010101010010111101010101010101001101100101010101001101010100110101001101100100110110001101010"
    "10101010100101110010101010100101101100011010100101110010110011010011011101101111110111110010000011"
    "1";
/* "ROCK", the ID frame's first 32 bits (spec 2: octets LSB first), as the
 * frame receiver's window holds them: the first bit in bit 31 */
#define ID_ROCK 0x4AF2C2D2u

const uint32_t vfc_c8_fixed[VFC_C8_FRAMES] = {
    /* C0 0000111101111100100000111  C1 1010101001111010010001111
     * C2 0100100001111110100000101  C3 1100000001110000000000111
     * C4 1110111101111110000001001  (test_call checks them against the strings) */
    0x1C13EF0u, 0x1E25E55u, 0x1417E12u, 0x1C00E03u, 0x1207EF7u
};

enum { RXS_OFF, RXS_T1_WAIT, RXS_T1, RXS_GAP, RXS_S2_WAIT, RXS_SEQ2 };
enum { MSG_SEEK, MSG_REC, MSG_HDR, MSG_DONE };

static void enter(vfc_call_t *v, int state) { v->state = (uint8_t)state; v->due = -1; }
static void fail(vfc_call_t *v, int err) { enter(v, VFCC_FAILED); v->err = (uint8_t)err; }
static int16_t clip_gain(int g) { return (int16_t)(g < 0 ? 0 : g > 32767 ? 32767 : g); }
static int16_t scaled(const vfc_call_t *v, int32_t x)
{
    int64_t y = ((int64_t)x * v->gain) >> 13;
    return (int16_t)(y > 32767 ? 32767 : y < -32768 ? -32768 : y);
}

void vfc_call_init(vfc_call_t *v, int gain_q12, v34_getbit_fn get, v34_putbit_fn put, void *user)
{
    unsigned i;
    v->state = VFCC_WATCH; v->err = VFCC_OK;
    v->vfc_only = 0; v->v8_too = 0; v->ansam = 0;
    v->id_ok = 0; v->rx_stage = RXS_OFF; v->clr = 0; v->clr_sym = 0;
    v->clr_ext = 0; v->far_cd = 0; v->quiet = 0; v->hold = -1; v->gone = -1;
    memset(&v->note, 0, sizeof v->note);
    v->gain = clip_gain(gain_q12);
    v->n = 0; v->t = 0;
    tonedet_init(&v->ans, TONEDET_2100);
    for (i = 0; i < VFCC_RING; i++) v->ring[i] = 0;
    v->onset = -1;
    memset(&v->id, 0, sizeof v->id); v->id_ph = 0; v->id_am = 0; v->id_df = 0;
    memset(v->id_x, 0, sizeof v->id_x); v->id_have = 0; v->id_pend = 0; v->rev_n = 0;
    memset(v->fork, 0, sizeof v->fork); v->fork_left = 0;
    vfc_f8rx_init(&v->f8, 2000, V34_GPA);
    v->id_ones = 0;
    v->alt_at = v->ch_at = v->a0_at = v->a6_at = v->quiet_at = v->mark_at = v->t1_at = -1;
    v->ans_off = 0; v->ch_done = 0; v->hsr = 0; v->rec_bad = 0;
    v->alt_z[0][0] = v->alt_z[0][1] = v->alt_z[1][0] = v->alt_z[1][1] = 0;
    v->alt_ph[0] = v->alt_ph[1] = 0;
    v->alt_blk = 0; v->alt_ref = 0; v->alt_n = 0;
    for (i = 0; i < 4; i++) v->alt_old[i] = 0;
    v->ch_n = -30; v->ch_k = 0;
    for (i = 0; i < 8; i++) v->ch_qs[i] = (uint8_t)VFC_M8_OFF;
    v->ch_ph = 0;
    v34_scr_init(&v->ch_scr, V34_GPC);
    v->ch_scr.sr = 0x555555u & 0x7FFFFF;    /* the alternation's bits, 0 1 a symbol: the newest a 1 */
    v->ch_bit = 0; v->c0_end = CH_PREMSG + 40;
    v->ch_q = 0; v->ch_frame = 0; v->ch_copy = 0; v->ch_last = 0;
    for (i = 0; i < VFC_C8_FRAMES; i++) v->c_sent[i] = 0;
    for (i = 0; i < VFC_A8_FRAMES; i++) { v->af[i] = 0; v->af_n[i] = 0; }
    v->af_other = 0; v->a6_n = 0;
    v->sym = v->zeros = 0; v->due = -1;
    /* our sequence 2 (row 8, 9): 34 ones, the message, ones (timed: ones2
     * grows until its R is heard), 01010101, R x 8 and on (our rates: set
     * when it begins), E x 4 (the rate: set when its R is heard) */
    v->seq2.ones1 = 34; v->seq2.ones2 = 0xFFFF; v->seq2.r = VFC_RATE_14400; v->seq2.e = VFC_E_14400;
    v->seq2.r_reps = R_REPS; v->seq2.e_reps = 4;
    v->e_acc = v->e_base = 0; v->e_n = v->e_blocks = 0; v->e_run = 0;
    ec_init(&v->ec); v->last_tx = 0;
    v->ecd = NULL; v->echo_delay = -1;
    v->res_acc = v->far_acc = 0; v->res_n = v->far_n = 0; v->t1_mse = 0;
    v->max_bps = 0; v->line_db10 = -1; v->r_ours = VFC_RATE_14400; v->rate = VFC_R14400;
    vfc_shell_init(&v->shell, v->rate);
    vfc_rx_init(&v->rx, &v->shell, V34_GPA, put, user);
    v->eq_freq = 0;
    for (i = 0; i < QRX_NTAP; i++) v->eq_cr[i] = v->eq_ci[i] = 0;
    v->s2_heard = -1;
    v->win = 0; v->nbits = 0;
    v->msg_state = MSG_SEEK; v->n_rec = 0; v->rec_bits = 0; v->rec_acc = 0;
    for (i = 0; i < VFC_MSG_BLOCKS; i++) v->rec[i] = 0;
    v->r_far = v->e_far = 0; v->ones = 0;
    v->rx_data_at = -1; v->known_bad = 0;
    v->get = get; v->put = put; v->user = user;
}

void vfc_call_line(vfc_call_t *v, int echo_delay, int max_bps)
{
    v->echo_delay = (int16_t)(echo_delay < 0 ? -1 : echo_delay > ECDLY_HIST - EC_NTAP ? ECDLY_HIST - EC_NTAP : echo_delay);
    if (v->ecd) ecdly_init(v->ecd, v->echo_delay < 0 ? 0 : v->echo_delay);
    v->max_bps = max_bps > 0 ? max_bps : 0;
}

void vfc_call_ecd(vfc_call_t *v, ecdly_t *mem)
{
    v->ecd = mem;
    if (mem) ecdly_init(mem, v->echo_delay < 0 ? 0 : v->echo_delay);
}

/* ---- the watch (spec 2, 10 rows 1-2) ---- */

/* the onset: once the 2100 Hz detector holds (60 ms and up to a block
 * more), back from now to the last 8 samples all under an eighth of the
 * tone's peak; the first sample after them that is not. -1: the tone began
 * before the ring */
static int32_t onset_back(const vfc_call_t *v)
{
    int32_t i, a = 0, thr, quiet = 0;
    for (i = v->n; i > v->n - 80; i--) {
        int32_t x = v->ring[i & (VFCC_RING - 1)];
        if (x < 0) x = -x;
        if (x > a) a = x;
    }
    thr = a / 8;
    for (i = v->n; i > v->n - VFCC_RING + 1 && i >= 0; i--) {
        int32_t x = v->ring[i & (VFCC_RING - 1)];
        if (x < 0) x = -x;
        if (x < thr) { if (++quiet == 8) break; }
        else quiet = 0;
    }
    if (quiet < 8) return -1;
    for (i += 8; i <= v->n; i++) {
        int32_t x = v->ring[i & (VFCC_RING - 1)];
        if ((x < 0 ? -x : x) >= thr) return i;
    }
    return -1;
}

/* the ID's receiver. The ID is a 2000 Hz PN at 800 baud under the answer
 * tone, some 11 dB down; the tone is taken out, then the frame receiver
 * (2000 Hz, GPA) finds 32 ones and "ROCK" at bit 2240 (1.40 s).
 *
 * The tone: three references, 2100 Hz and the 2085 and 2115 Hz side tones
 * of ANSam's 15 Hz AM, each with a cos and a sin weight learned slowly
 * (2^-11 a sample): a narrow notch, so the ID round 2100 Hz is kept and
 * the weights stay the tone's. One weight pair at 1/4 a sample (before
 * issue #70) followed the AM but took the ID with it: the residual's
 * error was the ID's own size. A tone off 2100 Hz (the far's clock) is
 * followed by turning the references: the weights' drift, integrated,
 * to 5 Hz either way.
 *
 * The tone's phase reversals (V.25: every 450 +- 25 ms, ANSam's too) are
 * caught, not learned: the samples are cancelled VFCC_ID_LAG late, and
 * the next one is a reversal's first when, against the tone as estimated,
 * the received samples from it sum below zero over each of the first
 * three and under minus half the tone's power over all eight. The weights
 * turn over as it is cancelled. Where the ID hides the tone at that
 * sample the reversal is caught a sample off, so two more paths run for
 * VFCC_ID_FORK samples: the reversal a sample earlier, and a sample
 * later. Any path's "ROCK" is the ID. Learned instead, a reversal put the
 * residual at twice the tone for about two symbols: a third reversal late
 * in the ID (from 1.27 s after the onset) cost it (issue #70).
 *
 * The frame receiver's symbol phase is picked by how close each phase's
 * steps fall to the quadrants (the steps' margin over the boundaries, as
 * a share of their size), not by energy: past the notch the energy's peak
 * sits at the eye's edge, and at some sample alignments of the ID the
 * energy's pick lost it. */
#define ID_SH 11                    /* the weights' step: 2^-ID_SH */
#define ID_DF_SH 5                  /* the offset's step */
#define ID_DF_MAX 2684355           /* 5 Hz, Q32 of a turn a sample */
#define ID_AM 8053064u              /* 15 Hz, Q32 of a turn a sample */
#define ID_AHEAD 2                  /* the sample tested: id_x[2] */

/* a sample's references, cos and sin, Q15: 2100 Hz, 2085, 2115 */
static void id_ref(uint32_t ph, uint32_t am, int32_t cs[VFCC_ID_NT][2])
{
    unsigned k;
    for (k = 0; k < VFCC_ID_NT; k++) {
        uint32_t p = k == 0 ? ph : k == 1 ? ph - am : ph + am;
        cs[k][0] = sintab[((p >> 22) + SIN_N / 4) & SIN_MASK];
        cs[k][1] = sintab[(p >> 22) & SIN_MASK];
    }
}

static int32_t id_est(const int32_t w[VFCC_ID_NT][2], const int32_t cs[VFCC_ID_NT][2])
{
    int64_t a = 0;
    unsigned k;
    for (k = 0; k < VFCC_ID_NT; k++) a += (int64_t)w[k][0] * cs[k][0] + (int64_t)w[k][1] * cs[k][1];
    return (int32_t)(a >> 27);      /* Q12 x Q15 */
}

/* the frame receiver's sample: its symbol phase the one whose steps fall
 * closest to the quadrants over the last 64 symbols or so, moved for a
 * sixteenth more (a move costs one decision) */
static void id_f8(vfc_idp_t *p, vfc_f8rx_t *f8, int16_t e)
{
    unsigned ph = f8->p, i, b = 0;
    int32_t ar, ai;
    int64_t dr, di, adr, adi, m;
    vfc_f8rx_lp(f8, e, &ar, &ai);
    dr = (int64_t)ar * p->yr[ph] + (int64_t)ai * p->yi[ph];
    di = (int64_t)ai * p->yr[ph] - (int64_t)ar * p->yi[ph];
    adr = dr < 0 ? -dr : dr; adi = di < 0 ? -di : di;
    m = adr > adi ? adr - adi : adi - adr;
    if (adr + adi > 0) m = (m << 15) / (adr + adi);         /* Q15 */
    f8->e[ph] += m - (f8->e[ph] >> 6);
    p->yr[ph] = ar; p->yi[ph] = ai;
    if (ph == 9) {
        for (i = 1; i < 10; i++) if (f8->e[i] > f8->e[b]) b = i;
        if (f8->e[b] > f8->e[f8->best] + (f8->e[f8->best] >> 4)) f8->best = (uint8_t)b;
    }
    (void)vfc_f8rx_dec(f8, ar, ai, 0);
}

/* one path: its weights turned over or not, the sample cancelled and
 * learned from, the frame receiver; the ID checked. The residual back */
static int32_t id_path(vfc_call_t *v, vfc_idp_t *p, vfc_f8rx_t *f8, int16_t x, const int32_t cs[VFCC_ID_NT][2], int flip)
{
    int32_t e;
    uint32_t nb = f8->nbits;
    unsigned k;
    if (flip) for (k = 0; k < VFCC_ID_NT; k++) { p->w[k][0] = -p->w[k][0]; p->w[k][1] = -p->w[k][1]; }
    e = x - id_est((const int32_t (*)[2])p->w, cs);
    if (e > 32767) e = 32767; else if (e < -32768) e = -32768;
    for (k = 0; k < VFCC_ID_NT; k++) {
        p->w[k][0] += (e * cs[k][0]) >> ID_SH;
        p->w[k][1] += (e * cs[k][1]) >> ID_SH;
    }
    id_f8(p, f8, (int16_t)e);
    /* a bit pair in: the window's newest bits */
    if (f8->nbits != nb && (uint32_t)f8->win == ID_ROCK && (uint32_t)(f8->win >> 32) == 0xFFFFFFFFu) v->id_ok = 1;
    return e;
}

/* the tone's offset: the weights' drift against the 2100 Hz reference
 * (the residual against the tone a quarter turn on), integrated */
static void id_drift(vfc_call_t *v, int32_t e, const int32_t cs[VFCC_ID_NT][2])
{
    int32_t wc = v->id.w[0][0], ws = v->id.w[0][1];
    int64_t pw = ((int64_t)wc * wc + (int64_t)ws * ws) >> 12;
    int64_t q = ((int64_t)cs[0][0] * ws - (int64_t)cs[0][1] * wc) >> 15;
    if (pw <= ((int64_t)1 << 30)) return;          /* no tone learned yet */
    v->id_df += (int32_t)((((int64_t)e * q * 65536) / pw) >> ID_DF_SH);   /* * 65536, not << 16: e * q is often negative */
    if (v->id_df > ID_DF_MAX) v->id_df = ID_DF_MAX; else if (v->id_df < -ID_DF_MAX) v->id_df = -ID_DF_MAX;
}

static void id_rx(vfc_call_t *v, int16_t rx)
{
    static const int8_t fork_off[VFCC_ID_NFORK] = { -2, -1, 1, 2 };
    uint32_t dph = TONEDET_2100 + (uint32_t)v->id_df;
    int32_t cs[VFCC_ID_NT][2], ci[VFCC_ID_NT][2], e;
    int64_t sum = 0, pw = 0;
    int16_t x = v->id_x[0];
    unsigned i, k, now, flipped = v->id_pend & 1u, next = 1;
    if (v->id_have < VFCC_ID_LAG) { v->id_x[v->id_have++] = rx; return; }
    id_ref(v->id_ph, v->id_am, cs);
    /* id_x[ID_AHEAD] a reversal's first? Its window: it and the 7 after */
    for (i = 1; i <= VFCC_ID_LAG; i++) {
        int32_t est;
        flipped ^= (v->id_pend >> i) & 1u;      /* ours turned over by then */
        if (i < ID_AHEAD) continue;
        id_ref(v->id_ph + i * dph, v->id_am + i * ID_AM, ci);
        est = id_est((const int32_t (*)[2])v->id.w, (const int32_t (*)[2])ci);
        if (flipped) est = -est;
        sum += (int64_t)(i < VFCC_ID_LAG ? v->id_x[i] : rx) * est;
        pw += (int64_t)est * est;
        if (i < ID_AHEAD + 3 && sum >= 0) next = 0;
    }
    if (2 * sum > -pw) next = 0;
    if (next) {
        /* ours turns over at it; the forks, from ours as it stands, a
         * sample or two either side */
        v->id_pend |= 1u << ID_AHEAD;
        for (k = 0; k < VFCC_ID_NFORK; k++) {
            v->fork[k].p = v->id; v->fork[k].f8 = v->f8;
            v->fork[k].at = (int8_t)(ID_AHEAD + fork_off[k]);
        }
        v->fork_left = VFCC_ID_FORK;
    }
    for (i = 0; i + 1 < VFCC_ID_LAG; i++) v->id_x[i] = v->id_x[i + 1];
    v->id_x[VFCC_ID_LAG - 1] = rx;
    v->id_ph += dph;
    v->id_am += ID_AM;
    now = v->id_pend & 1u;
    v->id_pend >>= 1;
    if (now && v->rev_n < 255) v->rev_n++;
    if (v->fork_left) {
        v->fork_left--;
        for (k = 0; k < VFCC_ID_NFORK; k++) {
            (void)id_path(v, &v->fork[k].p, &v->fork[k].f8, x, (const int32_t (*)[2])cs, v->fork[k].at == 0);
            if (v->fork[k].at >= 0) v->fork[k].at--;
        }
    }
    e = id_path(v, &v->id, &v->f8, x, (const int32_t (*)[2])cs, (int)now);
    id_drift(v, e, (const int32_t (*)[2])cs);
}

/* ANSam (V.8 5.2.1: 2100 Hz under 15 Hz AM, 20 % deep: side tones each a
 * tenth of the tone) or plain ANS, from the canceller's weights: the side
 * tones' power over 1/200 of the tone's (V.8's 1/50 and the plain tone's
 * residue each 6 dB from it). The Courier's tone with the ID
 * at its defaults (es69): 1/49; forced to V.FC (S54=128 S56=64: c12 and
 * our 16 calls of 2026-12-09): plain, 1/770-1/830 (#70) */
static int id_ansam(const vfc_call_t *v)
{
    int64_t p[VFCC_ID_NT];
    unsigned k;
    for (k = 0; k < VFCC_ID_NT; k++)
        p[k] = ((int64_t)v->id.w[k][0] * v->id.w[k][0] + (int64_t)v->id.w[k][1] * v->id.w[k][1]) >> 8;
    return (p[1] + p[2]) * 200 > p[0];
}

static void watch(vfc_call_t *v, int16_t rx)
{
    v->ring[v->n & (VFCC_RING - 1)] = rx;
    if (v->onset < 0) {
        if (tonedet_tick(&v->ans, rx)) {
            v->onset = onset_back(v);
            if (v->onset < 0) { enter(v, VFCC_NONE); return; }
            /* the ID's receiver from the onset: the samples since, again */
            {
                int32_t i;
                v->id_ph = 0; v->id_am = 0; v->id_df = 0;
                for (i = v->onset; i <= v->n; i++) id_rx(v, v->ring[i & (VFCC_RING - 1)]);
            }
        }
        return;
    }
    id_rx(v, rx);
}

/* ---- our 800-baud part (rows 2-5) ---- */

/* the answerer's alternation (lines at 2000 and 2800 Hz, spec 3.2): each
 * line through a one-pole lowpass (20 Hz), their power p against the
 * largest of 5 ms blocks 20 ms and more older, counted from the answer
 * tone's end (its 2100 Hz would pass). Its marker (1200, 2000, 2800, 3600
 * Hz) crosses 2.5 times that first; from 50 ms into it the next crossing
 * is the alternation, 9 dB over the marker's lines (its probe's are
 * under them). c12: the crossing 70-74 samples after the alternation's
 * first sample heard */
static void alt_watch(vfc_call_t *v, int16_t rx)
{
    static const uint32_t dph[2] = { 0x40000000u, 0x5999999Au };    /* 2000, 2800 Hz */
    int64_t p = 0;
    int i;
    for (i = 0; i < 2; i++) {
        uint32_t ph = v->alt_ph[i];
        int32_t c = sintab[((ph >> 22) + SIN_N / 4) & SIN_MASK], s = sintab[(ph >> 22) & SIN_MASK];
        int32_t ur = (rx * c) >> 7, ui = -((rx * s) >> 7);  /* Q8 */
        v->alt_z[i][0] += (ur - v->alt_z[i][0]) >> 6;
        v->alt_z[i][1] += (ui - v->alt_z[i][1]) >> 6;
        v->alt_ph[i] = ph + dph[i];
        p += ((int64_t)v->alt_z[i][0] * v->alt_z[i][0] + (int64_t)v->alt_z[i][1] * v->alt_z[i][1]) >> 8;
    }
    if (p > v->alt_blk) v->alt_blk = p;
    /* On plain ANS without ID, the first marker and the alternation
     * can be equally strong. Look for the second burst around 332.5 ms
     * (100 ms marker, 220 ms probe, 12.5 ms silence) after the first. */
    if (!v->id_ok && v->mark_at >= 0 && v->t - v->mark_at >= MS8(310)
        && v->t - v->mark_at <= MS8(360) && p > ALT_P_MIN && 2 * p > v->alt_ref && p > 2 * v->alt_old[3]) {
        v->alt_at = v->t; v->ch_at = v->t + ALT_TO_CH;
    } else if (v->alt_ref > 0 && 2 * p > 5 * v->alt_ref) {
        if (v->mark_at < 0 && p > ALT_P_MIN) v->mark_at = v->t;
        else if (v->mark_at >= 0 && v->t >= v->mark_at + ALT_ARM) { v->alt_at = v->t; v->ch_at = v->t + ALT_TO_CH; }
    }
    if (++v->alt_n < 40) return;
    /* a block ends: the oldest of the last four joins the reference once
     * the answer tone has been gone 40 ms (a reversal in its last 10 ms
     * reads as gone a block early; at 30 ms its tail then set the
     * reference over the marker, issue #70) */
    if (v->ans_off >= 4) {
        if (v->alt_old[3] > v->alt_ref) v->alt_ref = v->alt_old[3];
        if (v->alt_ref == 0) v->alt_ref = 1;
    }
    for (i = 3; i > 0; i--) v->alt_old[i] = v->alt_old[i - 1];
    v->alt_old[0] = v->alt_blk;
    v->alt_blk = 0; v->alt_n = 0;
}

/* the answerer's frames (2400 Hz, GPA; spec 4.2), logged: A0-A6 by value
 * (spec 4.2's), else by step code (000 A0, 101 A1, 001 A2, 010 A3, 011 A4;
 * 111 A5, then A6 once a value other than A5's four comes; the Courier's
 * A2 in c12 is not 4.2's); others counted. A0 times our C1 */
static const int8_t a_of_step[8] = { 0, 2, 3, 4, -1, 1, -1, 5 };
static void a_frame(vfc_call_t *v, uint32_t bits)
{
    int a = -1, i;
    for (i = 0; i < VFC_A8_FRAMES; i++) if (bits == vfc_a8_fixed[i]) { a = i; break; }
    if (a < 0) {
        a = a_of_step[vfc_f8_step(bits)];
        if (a == 5 && v->af_n[5] >= 4 && bits != v->af[5]) a = 6;
    }
    if (a < 0) { if (v->af_other < 255) v->af_other++; return; }
    if (v->af_n[a] && v->af[a] == bits) { if (v->af_n[a] < 255) v->af_n[a]++; }
    else { v->af[a] = bits; v->af_n[a] = 1; }
    if (a == 0 && v->a0_at < 0) v->a0_at = v->t;
    if (a == 6 && ++v->a6_n == 2) v->a6_at = v->t;     /* logged: c12 ended C4 before A6 came */
}

/* the channel's next data bit after the alternation; -1: none (the end) */
static int ch_data(vfc_call_t *v)
{
    uint32_t i = v->ch_bit, w;
    if (v->ch_last && i >= (uint32_t)v->c0_end) return -1;
    v->ch_bit++;
    if (i < CH_PREMSG) return premsg[i] - '0';
    w = (i - CH_PREMSG) % 40u;
    if (w == 0 && !v->ch_last) {
        /* a copy begins: which (row 5) */
        if (v->ch_frame == 0) {
            if (v->a0_at >= 0 && v->t >= v->a0_at + A0_TO_C1) { v->ch_frame = 1; v->ch_copy = 0; }
        } else if (v->ch_frame < 4) {
            if (v->ch_copy == 4) { v->ch_frame++; v->ch_copy = 0; }
        } else if (v->ch_copy == C4_COPIES) {
            /* a header and 6 bits of one more C4, then the end */
            v->ch_last = 1;
            v->c0_end = (int32_t)i + C4_TAIL;
        }
        v->ch_copy++;
        if (v->c_sent[v->ch_frame] < 255) v->c_sent[v->ch_frame]++;
    }
    return w < 15 ? (int)((FRAME_HDR >> (14 - w)) & 1u) : (int)((vfc_c8_fixed[v->ch_frame] >> (w - 15)) & 1u);
}

/* the 1025 Hz channel (spec 3.4): Re{ exp(j w n) SUM_k j^q[k] g[n - 10 k] },
 * n from symbol 0's centre, the first sample 30 before it; Q1. A symbol is
 * made when its pulse reaches n (v->t at symbol k's centre: t + 10 k - n) */
static int32_t ch_tx(vfc_call_t *v)
{
    int32_t br = 0, bi = 0, k, lo, n = v->ch_n, cs, sn;
    while (!v->ch_done && 10 * v->ch_k <= n + 30) {
        unsigned q;
        if (v->ch_k == 0) q = v->ch_q = 0;
        else if (v->ch_k < CH_ALT) q = v->ch_q = (uint8_t)((v->ch_q + 2u) & 3u);
        else {
            int d1 = ch_data(v), d2, b1, b2;
            if (d1 < 0) {
                v->ch_done = 1;
                v->quiet_at = v->t + 10 * (v->ch_k - 1) - n + CH_TAIL + 1;
                break;
            }
            d2 = ch_data(v);
            b1 = vfc_scr_startup(&v->ch_scr, d1);
            b2 = vfc_scr_startup(&v->ch_scr, d2 < 0 ? 1 : d2);
            q = v->ch_q = (uint8_t)((v->ch_q + step_of[b1 | b2 << 1]) & 3u);
        }
        v->ch_qs[v->ch_k & 7] = (uint8_t)q;
        v->ch_k++;
    }
    lo = n - 30 <= 0 ? 0 : (n - 30 + 9) / 10;
    for (k = lo; k < v->ch_k && 10 * k <= n + 30; k++) {
        const int16_t *g = vfc_c8_g[n - 10 * k + 30];
        switch (v->ch_qs[k & 7]) {
        case 0: br += g[0]; bi += g[1]; break;
        case 1: br -= g[1]; bi += g[0]; break;
        case 2: br -= g[0]; bi -= g[1]; break;
        case 3: br += g[1]; bi -= g[0]; break;
        default: break;
        }
    }
    cs = sintab[((v->ch_ph >> 22) + SIN_N / 4) & SIN_MASK]; sn = sintab[(v->ch_ph >> 22) & SIN_MASK];
    v->ch_ph += (uint32_t)(((uint64_t)1025 << 32) / VFC_FS);
    v->ch_n++;
    return (br * cs - bi * sn) >> 15;
}

static int32_t s800_tx(vfc_call_t *v)
{
    int32_t t = v->t;
    if (t < T_800_END) return vfc_c8_tone[t % 10];
    if (t < T_MARKER) return 0;
    if (t < T_PROBE) return vfc_c8_marker[(t - T_MARKER) % 320];
    if (v->ch_at < 0 || t < v->ch_at - CH_GAP) return vfc_c8_probe[(t - T_PROBE) % 320];
    if (t < v->ch_at || (v->quiet_at >= 0 && t >= v->quiet_at)) return 0;
    return ch_tx(v);
}

/* the receive side of the 800-baud part */
static void s800_rx(vfc_call_t *v, int16_t rx)
{
    (void)tonedet_tick(&v->ans, rx);
    if (v->ans.n == 0) v->ans_off = v->ans.blocks ? 0 : (uint8_t)(v->ans_off < 255 ? v->ans_off + 1 : 255);
    if (v->alt_at < 0) {
        alt_watch(v, rx);
        if (v->alt_at >= 0) vfc_f8rx_init(&v->f8, 2400, V34_GPA);
        else if (v->t > T_PROBE + ALT_MAX) fail(v, VFCC_ERR_NO_ALT);
        return;
    }
    if (vfc_f8rx_tick(&v->f8, rx)) a_frame(v, v->f8.frame);
    if (v->a0_at < 0 && v->t > v->ch_at + A0_MAX) fail(v, VFCC_ERR_NO_A0);
}

/* ---- training 1, sequence 2, data: the receiver ---- */

static void tx_begin(vfc_call_t *v, unsigned n_s)
{
    vfc_mod_init(&v->mod, v->gain);
    vfc_trn_init(&v->trn, V34_GPC, n_s);
    v->sym = 0;
}

/* its message (spec 6.2): the header after ones, a 4-bit tag and a 20-bit
 * value, then the header again, six times. Records zero: the six read and
 * every value 0 (12.7) */
#define MSG_HDR16 0xD59Bu       /* 1101010110011011, the first bit high */
static void msg_bit(vfc_call_t *v, unsigned b)
{
    v->hsr = (v->hsr << 1) | b;
    switch (v->msg_state) {
    case MSG_SEEK:
        if ((v->hsr & 0xFFFFFFu) == (0xFF0000u | MSG_HDR16)) { v->msg_state = MSG_REC; v->rec_bits = 0; v->rec_acc = 0; }
        break;
    case MSG_REC:
        v->rec_acc = (v->rec_acc << 1) | b;
        if (++v->rec_bits == 24) {
            v->rec[v->n_rec++] = v->rec_acc;
            v->msg_state = v->n_rec == VFC_MSG_BLOCKS ? MSG_DONE : MSG_HDR;
            v->rec_bits = 0;
        }
        break;
    case MSG_HDR:
        if (++v->rec_bits == 16) {
            if ((v->hsr & 0xFFFFu) == MSG_HDR16) { v->msg_state = MSG_REC; v->rec_bits = 0; v->rec_acc = 0; }
            else { v->rec_bad = 1; v->msg_state = MSG_DONE; }
        }
        break;
    default:
        break;
    }
}

static int records_zero(const vfc_call_t *v)
{
    int i;
    if (v->n_rec != VFC_MSG_BLOCKS || v->rec_bad) return 0;
    for (i = 0; i < VFC_MSG_BLOCKS; i++) if (v->rec[i] & 0xFFFFFu) return 0;
    return 1;
}

/* one bit of its sequence 2's differential segment: the message, its R
 * (two copies alike) and E (four), checked on every bit: the segment's bit
 * pairs need not be R's. 1: its E has ended */
static int seq2_bit(vfc_call_t *v, unsigned bit)
{
    v->win = (v->win >> 1) | ((uint64_t)bit << 63);
    v->nbits++;
    if (v->nbits <= 23) return 0;       /* the descrambler's start */
    if (v->msg_state != MSG_DONE) msg_bit(v, bit);
    else if (v->due < 0 && v->r_far == 0) {
        /* its ones after the message, then 01010101: our reply's time */
        if (bit) { if (v->ones < 0xFFFF) v->ones++; }
        else if (v->ones >= 16) v->due = v->t + Z_TO_RE;
        else v->ones = 0;
    }
    if (v->r_far == 0 && v->nbits >= 32 + 23) {
        unsigned a = (unsigned)(v->win >> 32) & 0xFFFFu, c = (unsigned)(v->win >> 48);
        if (a == c && vfc_rate_ok(c)) {
            const vfc_rate_t *rt = vfc_rate_best(c & v->r_ours);
            if (!records_zero(v)) { fail(v, VFCC_ERR_RECORDS); return 0; }
            if (!rt) { fail(v, VFCC_ERR_RATE); return 0; }
            v->r_far = (uint16_t)c;
            /* the rate both ways: the fastest in its R and ours, named by
             * our E (seq2_push holds our R until now) */
            v->rate = rt;
            v->seq2.e = (uint16_t)vfc_e_of(rt);
            vfc_shell_init(&v->shell, rt);
            if (v->due < 0) v->due = v->t;      /* no 01010101 seen: at once */
        }
    }
    if (v->r_far && v->e_far == 0) {
        unsigned e = (unsigned)(v->win >> 48);
        if (((unsigned)(v->win >> 32) & 0xFFFFu) == e && ((unsigned)(v->win >> 16) & 0xFFFFu) == e
            && ((unsigned)v->win & 0xFFFFu) == e && vfc_rate_e_bps(e)) {
            v->e_far = (uint16_t)e;
            if (vfc_rate_e_bps(e) != v->rate->bps) { fail(v, VFCC_ERR_BAD_E); return 0; }
            return 1;
        }
    }
    return 0;
}

static void rx_symbol(vfc_call_t *v)
{
    int32_t k = v->rx.q.nsym - 1;
    if (v->rx_stage == RXS_T1) {
        /* its training 1, known: ones, then zeros (5.2), as long as they last */
        unsigned q = vfc_trn_next(&v->known, (unsigned)(k + RX_PRE) < T1_SWITCH ? 3u : 0u);
        if (k >= 600) {
            unsigned d = v->rx.q.zr >= 0 ? (v->rx.q.zi >= 0 ? 0u : 3u) : (v->rx.q.zi >= 0 ? 1u : 2u);
            v->known_bad += d != q;
        }
        vfc_rx_known(&v->rx, q, QRX_EQ | QRX_CARRIER | (k > 300 ? QRX_TIMING : 0), k < 600 ? 10 : 11);
        if (k == RX_T1 && v->state == VFCC_QUIET) {
            v->t1_mse = v->rx.q.mse;    /* its training heard, we silent: for our R */
            tx_begin(v, VFC_S1_LEN);
            if (!v->id_ok) {
                int ppm = vfc_clock_ppm(&v->rx.q);
                if (ppm >= VFC_RW_PPM_MIN && ppm <= VFC_RW_PPM_MAX) vfc_mod_rockwell(&v->mod);
            }
            v->zeros = 0; v->t1_at = v->t;
            enter(v, VFCC_T1);
        }
        if (k == RX_T1_KNOWN - 1) {
            qamrx_get_eq(&v->rx.q, v->eq_cr, v->eq_ci, &v->eq_freq);
            v->rx_stage = RXS_GAP;
        }
        return;
    }
    if (v->rx_stage != RXS_SEQ2) { qamrx_update(&v->rx.q, 0, 0, 0, 0); return; }
    /* its sequence 2, k from its first 2-point symbol: known through the
     * absolute segment (GPA seeds), then 4-point decisions */
    if (k < RX2_KNOWN) {
        unsigned q = vfc_trn_next(&v->known, 3);
        vfc_rx_known(&v->rx, q, QRX_EQ | QRX_CARRIER | QRX_TIMING, k < 300 ? 10 : 11);
        if (k == RX2_KNOWN - 1) vfc_tdem_init(&v->tdem, V34_GPA, q);
        return;
    }
    if (v->rx_data_at < 0) {
        unsigned q = vfc_rx_dec4(&v->rx, QRX_EQ | QRX_CARRIER | QRX_TIMING, 11), b = vfc_tdem_put(&v->tdem, q);
        int end = seq2_bit(v, b & 1u);
        if (!end && v->state != VFCC_FAILED) end = seq2_bit(v, b >> 1);
        if (end) {
            /* frame 0 is the symbol after its E's last (7.7) */
            v->rx_data_at = k + 1;
            v->e_acc = 0; v->e_n = 0; v->e_blocks = 0;
            vfc_rx_data_begin(&v->rx, v->rate);
        }
        return;
    }
    /* the far's cleardown heard: nothing more to decode; our carrier held
     * (tick_state, vfc.h VFC_HOLD_MS) */
    if (v->far_cd) return;
    if (vfc_rx_data(&v->rx, QRX_EQ | QRX_CARRIER | QRX_TIMING, 12)) {
        v->far_cd = v->clr ? 2 : 1;
        v->quiet = 0; v->hold = 0; v->gone = -1;
    }
}

static void rx_sample(vfc_call_t *v, int16_t rx)
{
    if (v->rx_stage == RXS_OFF) return;
    if (v->rx_stage == RXS_T1_WAIT || v->rx_stage == RXS_S2_WAIT) {
        if (vfc_rx_sdet(&v->rx, rx) && (v->rx_stage != RXS_T1_WAIT || v->a0_at < 0 || v->t >= v->a0_at + RX_S_FROM)) {
            int i;
            if (v->rx_stage == RXS_T1_WAIT) {
                vfc_rx_sync(&v->rx, 2 * VFC_SBAR_LEN + 1);      /* the first symbol after S-bar */
                vfc_trn_init(&v->known, V34_GPA, VFC_S1_LEN);
                for (i = 0; i < RX_PRE; i++) (void)vfc_trn_next(&v->known, 3);
                v->rx_stage = RXS_T1;
            } else {
                /* its sequence 2 after a silence: the grid again, training 1's
                 * equaliser kept */
                int32_t d = (int32_t)(((int64_t)(2 * VFC_SBAR_LEN + 1) * 7 * 256) / 6) - (SDET_DELAY(&v->rx.sd) + 1) * 256;
                qamrx_sync_eq(&v->rx.q, d, v->eq_cr, v->eq_ci, v->eq_freq);
                vfc_trn_init(&v->known, V34_GPA, VFC_S2_LEN);
                for (i = 0; i < VFC_S2_LEN + VFC_SBAR_LEN; i++) (void)vfc_trn_next(&v->known, 3);
                v->rx_stage = RXS_SEQ2;
            }
        }
        (void)vfc_rx_tick(&v->rx, rx);      /* the input's power for the AGC */
        return;
    }
    /* the answerer's training 1, we silent: its power for our R */
    if (v->rx_stage == RXS_T1 && v->state == VFCC_QUIET && v->rx.q.nsym > FAR_FROM) {
        v->far_acc += (int32_t)rx * rx;
        v->far_n++;
    }
    if (vfc_rx_tick(&v->rx, rx)) rx_symbol(v);
}

/* the echo canceller's first step, samples into our training 1: past
 * EC_FROM and the delay's measurement (none, the delay given) */
#define EC_FAST_N   MS8(500)
static int measuring(const vfc_call_t *v) { return v->echo_delay < 0 && v->ecd; }
static int32_t ec_from(const vfc_call_t *v) { return EC_FROM + (measuring(v) ? ECDLY_SAMPLES : 0); }

/* its sequence 2's S over our cancelled echo (row 7; as the answerer's
 * 5.3): 5 ms blocks, two in a row 6 dB over our training's residue and
 * over -35 dBm0; heard at the first block's start */
static void s2_watch(vfc_call_t *v, int16_t rx)
{
    v->e_acc += (int32_t)rx * rx;
    if (++v->e_n < E_BLOCK) return;
    if (v->t - v->t1_at >= E_SETTLE && v->t - v->t1_at >= ec_from(v) && v->sym < T1_SWITCH) {
        v->e_base += v->e_acc; v->e_blocks++;
    } else if (v->sym >= T1_SWITCH && v->e_blocks > 0) {
        int64_t base = v->e_base / v->e_blocks;
        v->e_run = (v->e_acc > E_FLOOR && v->e_acc > 4 * base) ? (uint8_t)(v->e_run + 1) : 0;
        if (v->e_run >= 2) {
            v->s2_heard = v->t - 2 * E_BLOCK + 1;
            v->due = v->s2_heard + SEQ2_CUT;
            sdet_init(&v->rx.sd, 3429, 4, 7);
            v->rx_stage = RXS_S2_WAIT;
        }
    }
    v->e_acc = 0; v->e_n = 0;
}

/* the answerer's carrier gone in data mode (vfc_lost) */
static void lost_watch(vfc_call_t *v, int16_t rx)
{
    if (!vfc_lost(&v->e_acc, &v->e_n, &v->e_blocks, &v->quiet, rx)) return;
    supnote(&v->note, SUPR_VFC_LOST, SUPA_GIVE_UP, CEV_OF(WHY_RX_LOST), 0);
    fail(v, VFCC_ERR_LOST);
}

/* our echo (spec 5.2: the answerer is silent through our ones once our S
 * has reached it): from EC_FROM into our training 1 its delay measured
 * (unless given: vfc_call_line), then learned to its switch, 1/4 for
 * 0.5 s, then 1/32, then frozen */
static int ec_mu(const vfc_call_t *v)
{
    int32_t u;
    if (v->state != VFCC_T1 || v->sym >= T1_SWITCH) return -1;
    u = v->t - v->t1_at;
    return u < ec_from(v) ? -1 : u < ec_from(v) + EC_FAST_N ? 2 : 5;
}

/* our sequence 2's next symbol (rows 8-9); 0: its E has gone, data next */
static int seq2_push(vfc_call_t *v)
{
    uint32_t pre = vfc_trn_pre(VFC_S2_LEN), i;
    int b1, b2;
    if (v->sym < pre) { vfc_mod_push_q(&v->mod, vfc_trn_next(&v->trn, 3)); v->sym++; return 1; }
    i = 2u * (v->sym - pre);
    if (v->seq2.ones2 == 0xFFFFu && i >= (uint32_t)v->seq2.ones1 + VFC_MSG_BITS && v->due >= 0 && v->t >= v->due)
        v->seq2.ones2 = (uint16_t)(i - v->seq2.ones1 - VFC_MSG_BITS);     /* even: on a symbol */
    /* our R on, a block at a time, until its R gives the rate (seq2_bit;
     * SEQ2_SYMS_MAX bounds it) */
    if (!v->r_far && v->seq2.ones2 != 0xFFFFu && v->seq2.r_reps < UINT16_MAX
        && i == (uint32_t)v->seq2.ones1 + VFC_MSG_BITS + v->seq2.ones2 + 8u + 16u * v->seq2.r_reps)
        v->seq2.r_reps++;
    b1 = vfc_seq2_bit(&v->seq2, i); b2 = vfc_seq2_bit(&v->seq2, i + 1);
    if (b1 < 0 || b2 < 0) return 0;
    vfc_mod_push_q(&v->mod, vfc_trn_next(&v->trn, (unsigned)b1 | (unsigned)b2 << 1));
    v->sym++;
    return 1;
}

/* a data symbol once the host has cleared down (vfc_cd_push) */
static void cd_push(vfc_call_t *v)
{
    vfc_cd_push(&v->mod, &v->trn, &v->enc, v->rate, &v->clr_sym, &v->clr_ext, v->far_cd, 0);
}

/* data mode's symbols */
static void data_push(vfc_call_t *v)
{
    while (vfc_mod_want(&v->mod)) {
        if (v->clr) cd_push(v);
        else vfc_mod_push_pt(&v->mod, v->rate, vfc_enc_symbol(&v->enc), (v->trn.q + 2u) & 3u);
        v->sym++;
    }
}

/* our training 1's next sample; from its sequence 2's S heard + 25.5 ms,
 * our sequence 2 with no gap (row 7) */
static int16_t t1_tx(vfc_call_t *v)
{
    if (v->due >= 0 && v->t >= v->due) {
        /* our R: the rates the line carries, from the receiver's error on
         * its training 1 and our echo's residue */
        v->line_db10 = (int16_t)vfc_line_db10(v->t1_mse, v->res_n ? v->res_acc / v->res_n : -1,
                                              v->far_n ? v->far_acc / v->far_n : 0);
        v->r_ours = (uint16_t)vfc_r_of(vfc_rates_for(v->line_db10, v->max_bps));
        v->seq2.r = v->r_ours;
        vfc_trn_init(&v->trn, V34_GPC, VFC_S2_LEN);
        v->sym = 0; v->due = -1;
        v->state = VFCC_SEQ2;
        while (vfc_mod_want(&v->mod)) (void)seq2_push(v);
        return vfc_mod_out(&v->mod);
    }
    while (vfc_mod_want(&v->mod)) {
        vfc_mod_push_q(&v->mod, vfc_trn_next(&v->trn, v->sym < T1_SWITCH ? 3u : 0u));
        if (v->sym >= T1_SWITCH) v->zeros++;
        v->sym++;
    }
    if (v->zeros >= ZEROS_MAX) { fail(v, VFCC_ERR_NO_SEQ2); return 0; }
    return vfc_mod_out(&v->mod);
}

static int16_t tick_state(vfc_call_t *v, int16_t rx)
{
    int16_t y = 0;
    switch (v->state) {
    case VFCC_WATCH:
        watch(v, rx);
        if (v->state != VFCC_WATCH || v->onset < 0 || v->n != v->onset + VFC_C_ONSET_TO_800) break;
        /* V.FC only for an answerer that offers nothing else: one that
         * offers V.8 too (ANSam: the Courier at its defaults) is left to
         * V.8 when the host has V.8 to offer (#70) */
        v->ansam = (uint8_t)id_ansam(v);
        /* Some V.FC-only answerers send plain ANS without the ID.
         * Probe only on explicit V.FC calls, never on ANSam or when
         * another modulation could use this answer tone. */
        if ((!v->id_ok && (!v->vfc_only || v->ansam || v->rev_n)) || (v->ansam && v->v8_too)) { enter(v, VFCC_NONE); break; }
        enter(v, VFCC_800);
        v->t = 0;
        /* fall through */
    case VFCC_800:
    case VFCC_S800:
        y = scaled(v, s800_tx(v));
        s800_rx(v, rx);
        if (v->state == VFCC_FAILED) { y = 0; break; }
        if (v->state == VFCC_800 && v->t + 1 >= T_800_END) enter(v, VFCC_S800);
        if (v->quiet_at >= 0 && v->t + 1 >= v->quiet_at) {
            /* its training 1 next (A0 + 703.5 ms, spec 5.3) */
            enter(v, VFCC_QUIET);
            v->due = v->t + S_MAX;
            v->rx_stage = RXS_T1_WAIT;
        }
        break;
    case VFCC_QUIET:
        rx_sample(v, rx);
        if (v->state == VFCC_QUIET) {
            if (v->rx_stage == RXS_T1_WAIT && v->t >= v->due) fail(v, VFCC_ERR_NO_S);
            break;
        }
        if (v->state == VFCC_T1) y = t1_tx(v);      /* its first sample now */
        break;
    case VFCC_T1:
        rx_sample(v, rx);
        if (v->rx_stage == RXS_T1 || v->rx_stage == RXS_GAP) s2_watch(v, rx);
        y = t1_tx(v);
        break;
    case VFCC_SEQ2:
        rx_sample(v, rx);
        if (v->state == VFCC_FAILED) break;
        while (vfc_mod_want(&v->mod)) {
            if (!seq2_push(v)) {
                /* our E has gone: data (7.6: at j^m, m = qE - 2) */
                vfc_enc_init(&v->enc, &v->shell, v->rate, V34_GPC, v->get, v->user);
                v->sym = 0;
                enter(v, VFCC_DATA);
                data_push(v);
                break;
            }
        }
        y = vfc_mod_out(&v->mod);
        if (v->state == VFCC_SEQ2) {
            if (v->rx_stage == RXS_S2_WAIT && v->t > v->s2_heard + SBAR_MAX) fail(v, VFCC_ERR_NO_SBAR);
            else if (v->r_far == 0 && v->sym > SEQ2_SYMS_MAX) fail(v, VFCC_ERR_NO_R);
        }
        break;
    case VFCC_DATA:
        rx_sample(v, rx);
        if (v->state == VFCC_FAILED) break;
        data_push(v);
        y = vfc_mod_out(&v->mod);
        if (v->rx_data_at < 0 && v->sym > E_WAIT) fail(v, VFCC_ERR_NO_E);
        else if (v->rx_data_at >= 0) {
            lost_watch(v, rx);
            /* the far's cleardown heard: our carrier until its has gone and
             * VFC_HOLD_TAIL_MS more, VFC_HOLD_MS from the hearing at most (vfc.h) */
            if (v->far_cd && v->state == VFCC_DATA) {
                if (v->gone < 0 && v->quiet) v->gone = MS8(VFC_HOLD_TAIL_MS);
                else if (v->gone > 0) v->gone--;
                if (v->gone == 0 || ++v->hold >= MS8(VFC_HOLD_MS)) fail(v, VFCC_ERR_CLEARDOWN);
            }
        }
        break;
    default:
        break;
    }
    return y;
}

int16_t vfc_call_tick(vfc_call_t *v, int16_t rx)
{
    int16_t y;
    if (v->state == VFCC_FAILED || v->state == VFCC_NONE) { v->n++; return 0; }
    /* our echo out (learned on our training 1): what we sent ecd->delay
     * samples before the last tick's sample is the newest it holds. Not
     * while the watch runs: we send nothing, the canceller holds nothing,
     * and the owner's history may be another engine's memory until then */
    if (v->state != VFCC_WATCH) {
        int16_t e, ref = v->last_tx;
        if (v->ecd) { ecdly_put(v->ecd, v->last_tx); ref = ecdly_ref(v->ecd, 0); ecdly_next(v->ecd); }
        e = ec_tick(&v->ec, ref, rx, ec_mu(v));
        if (v->state == VFCC_T1 && v->sym < T1_SWITCH) {
            int32_t u = v->t - v->t1_at - EC_FROM;
            if (measuring(v) && u >= 1 && u <= ECDLY_SAMPLES && ecdly_measure(v->ecd, u, rx, 1))
                ec_init(&v->ec);
            if (u + EC_FROM >= ec_from(v) + RES_FROM) { v->res_acc += (int32_t)e * e; v->res_n++; }
        }
        rx = e;
    }
    y = tick_state(v, rx);
    if (v->state == VFCC_FAILED) y = 0;
    v->last_tx = y;
    v->n++;
    if (v->state != VFCC_WATCH) v->t++;
    return y;
}

int vfc_call_snr_db10(const vfc_call_t *v)
{
    return v->rx_data_at >= 0 ? vfc_rx_data_snr_db10(&v->rx) : vfc_rx_snr_db10(&v->rx);
}
