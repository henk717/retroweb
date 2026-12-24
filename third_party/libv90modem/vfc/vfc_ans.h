/* v90d/vfc - V.FC's answerer (spec 1-7): from the caller's 800 Hz, heard
 * under our answer tone, to data mode both ways at 14400 to 28800 bit/s.
 *
 *   VFCA_ANS   our answer tone (V.8's, carried on) and the PN with the
 *              "ROCK" ID under it (begun with the tone: vfc_ans_id), while
 *              the caller's 800 Hz lasts and 116 ms after (spec 2, 3.1)
 *   VFCA_S800  the 800-baud start-up (vfc_s800.h): silence, marker, probe,
 *              the 2400 Hz channel with the message, idle and the frames
 *              A0-A6 (fixed); the caller's 1025 Hz onset places A0
 *              (+298.25 ms), and its frames C0-C4 are decoded for the log
 *              (spec 3, 4)
 *   VFCA_T1    our training 1 (GPA), ones then zeros, cut 20.7 ms after the
 *              caller's S is heard (spec 5); to a caller with a WebTV's
 *              mark in its frames (vfc_ans_webtv), its ones end at its
 *              receiver's symbol 7936 as a WebTV's own do (a Courier's:
 *              8191)
 *   VFCA_WAIT  silent while the caller trains; our receiver trains on its
 *              training 1 (GPC): known symbol by symbol through its absolute
 *              segment, then on 4-point decisions, the descrambled bits
 *              watched for its ones -> zeros switch (16 zeros after 1000
 *              ones): a Courier's comes at our receiver's symbol 8191, a
 *              WebTV's (a Rockwell chipset: its absolute segment 1024
 *              symbols, the Courier's 1023) at 7936. A WebTV trains after
 *              our training 1, not over it (0.8.12): to a caller with its
 *              mark, its S is watched for 3 s here, against our echo's
 *              residue, and its E for 8.75 s after its switch
 *   VFCA_SEQ2  our sequence 2, R and E (spec 6), from the caller's ones ->
 *              zeros switch heard + 24.0 ms (as vfc_p10); the receiver follows the caller's
 *              sequence 2 on 4-point decisions and finds its R and E. Our R
 *              offers the rates the line carries (vfc_rates_for: the
 *              start-up's estimate, vfc_line_db10), at least 36 times and
 *              on until the caller's E is heard; then our E names its rate
 *              (one both ways, DG898), as a Courier answering does
 *   VFCA_DATA  that rate both ways (spec 7): ours from the symbol after our
 *              E, the caller's from the symbol after its E
 *   VFCA_RN    (0.9.0) the caller's retrain request answered: its carrier
 *              alone in data mode, VFC_RT_DET symbols on one point (vfc.h;
 *              vfc/README.md, "A retrain of the Courier's"), or a short
 *              WebTV hold, reversal and repeated rate offer. Our answer is
 *              the exchange a Courier sent back to ours on the bench: our
 *              pattern, its reversal, our R (r_ours, the start-up's) on
 *              until the caller's E is heard, then our E naming its rate
 *              four times and data again, as at the end of sequence 2; its
 *              reversal, R and E read on 4-point decisions through its
 *              start-up descrambler, its data from the symbol after its E.
 *              No training: the receiver's equaliser is the data mode's
 *              (the carrier loop follows, and the clock from its reversal).
 *              Its R or E with no rate (VFC_CD_REPS alike) is its
 *              cleardown (VFCA_ERR_CLEARDOWN); no E within RN_WAIT_MS,
 *              VFCA_ERR_RETRAIN. Bench-unverified: no capture holds an
 *              answered request (the README says what is inferred)
 *
 * The echo canceller spans 12 ms (ec.h) from our echo's delay, measured on
 * our training 1 (ecdly.h; the caller silent) unless given (vfc_ans_line):
 * an echo comes back as late as 34 ms on the bench's line, and one left
 * standing holds the data mode near 26 dB, too little for 28800.
 *
 * Integer only, no allocation. One sample in, one out. */
#ifndef V90D_VFC_ANS_H
#define V90D_VFC_ANS_H
#include <stdint.h>
#include "vfc.h"
#include "vfc_s800.h"
#include "../modem/ansam.h"
#include "../modem/tonedet.h"
#include "../modem/ec.h"
#include "../modem/ecdly.h"
#include "../modem/supnote.h"

/* ---- the answerer ---------------------------------------------------- */
enum { VFCA_ANS, VFCA_S800, VFCA_T1, VFCA_WAIT, VFCA_SEQ2, VFCA_DATA, VFCA_FAILED,
       VFCA_RN };                       /* (0.9.0, appended) */
enum { VFCA_OK = 0, VFCA_ERR_800,       /* the 800 Hz did not end within VFCA_800_MAX_MS */
       VFCA_ERR_ONSET,                  /* no 1025 Hz channel by our training 1 (spec 4.3) */
       VFCA_ERR_NO_S,                   /* no caller S over our zeros (0.96 s, spec 9; a
                                           WebTV's: 3 s after our training 1, 0.8.12) */
       VFCA_ERR_NO_SBAR,                /* the caller's S heard but not its S-bar */
       VFCA_ERR_NO_E,                   /* the caller's E not found in its sequence 2 */
       VFCA_ERR_BAD_E,                  /* its E names a rate not in our R or its own */
       VFCA_ERR_LOST,                   /* data mode: its carrier gone for 1 s */
       VFCA_ERR_CLEARDOWN,              /* data mode: it cleared down (vfc_rx_data) */
       VFCA_ERR_NO_SWITCH,              /* (0.8.10, appended) its training 1's ones -> zeros
                                           switch not heard (vfc_ans_t.rx_sw) */
       VFCA_ERR_RETRAIN };              /* (0.9.0, appended) its retrain request answered,
                                           no E from it within RN_WAIT_MS (VFCA_RN) */

#define VFCA_800_MAX_MS 2000
/* vfc_ans_t.rev_st: the caller's 800 Hz reversal (vfc_ans.c rev_tick) */
enum { VFC_REV_WATCH, VFC_REV_HEARD, VFC_REV_PLACED };

/* a block tone detector: the share of each block's power at one frequency */
typedef struct {
    uint32_t ph, dph;
    int32_t  re, im;
    int64_t  pw;
    int64_t  m2;                    /* the last block's |sum|^2 (0 before one) */
    uint16_t n, len;
    uint8_t  run, need, share4;     /* blocks on in a row; needed; on: share >= share4 / 4 */
    uint8_t  on;
} vfc_tone_t;

typedef struct {
    uint8_t  state, err;
    uint8_t  heard800, s_heard, synced;
    uint8_t  clr;                   /* the host's cleardown (modem/ans_vfc.c): ours sent (vfc.h VFC_CD_*) */
    uint16_t clr_sym;               /* its symbols sent, VFC_CD_END at the end */
    uint8_t  clr_ext;               /* its R's symbols sent past VFC_CD_LEN (mod 8) while far_cd holds */
    uint8_t  far_cd;                /* the far's cleardown heard (vfc.h VFC_HOLD_MS): 1 before ours, 2 during */
    uint8_t  quiet;                 /* lost_watch's last 20 ms block under its floor */
    int32_t  hold;                  /* samples since far_cd (-1 none) */
    int32_t  gone;                  /* the far carrier gone: samples of VFC_HOLD_TAIL_MS left (-1 not yet) */
    supnote_t note;                /* the engine's last decision (the call ended: SUPR_VFC_LOST) */
    int32_t  t;                     /* samples in this state */
    int32_t  t_end;                 /* the state's next event, samples into it (-1 none) */
    struct {
        int16_t base;           /* modulator gain before the trial */
        uint16_t fresh;         /* samples until the next report is overdue */
        int32_t started;        /* sample in this data interval */
        uint8_t ack, spent, active, confirmed;
    } trial;
    int16_t  gain;                  /* our transmit level, Q12 of the spec's */
    ansam_t  ans;
    vfc_tone_t t800, t1425;
    /* (0.8.13, with webtv_t1) the caller's 800 Hz phase reversal, to the
     * sample (vfc_ans.c rev_tick): what we hear shifted down 800 Hz (its
     * phase rev_ph, a period of 10 samples), the last 5 of it (rev_x, the
     * oldest at rev_xpos) and their sum (rev_ma); that sum's last 80
     * (rev_z, the oldest at rev_pos) and the sums either side of a split
     * 16 back (rev_w[0], [1]) and 40 back ([2], [3]); rev_n the samples in
     * so far, from VFCA_ANS's first. rev_fast: the reversal's first sample
     * (counted as rev_n) by 16 samples either side, the best so far while
     * VFC_REV_WATCH; heard soon enough to end our answer tone 24 samples
     * after it as a Courier does. rev_at: by 40 either side, which places
     * our marker 799 samples after it; -1 none yet. rev_best: the largest
     * difference of the halves (squared) so far; rev_ref: t800's last
     * block with the tone on, its |sum|^2 (0 none). rev_st: VFC_REV_WATCH
     * (none heard: our answer tone's end as ever), VFC_REV_HEARD
     * (rev_fast: our tone ends by it), VFC_REV_PLACED (rev_at: our marker
     * placed); none of it with webtv_t1 0 */
    int16_t  rev_x[5][2];
    int32_t  rev_ma[2];
    int32_t  rev_z[80][2];
    int32_t  rev_w[4][2];
    int64_t  rev_best, rev_ref;
    int32_t  rev_n, rev_fast, rev_at;
    uint8_t  rev_pos, rev_xpos, rev_ph, rev_st;
    /* the 800-baud start-up (vfc_s800.h): the ID under the answer tone,
     * our start-up after it (sample a8.n), the caller's frames */
    vfc_id_t id;
    vfc_a8_t a8;
    vfc_f8rx_t f8;
    int32_t  onset_at;              /* the 1025 Hz onset, a8's sample; -1 none */
    /* (0.8.13) with the reversal placed (rev_st VFC_REV_PLACED): what we
     * heard since, the last 512 samples (the newest at os_pos - 1), for
     * the onset to the sample (vfc_ans.c onset_fine); onset_blk the block
     * watch's onset, a8's sample (-1 none), for test_ans */
    int16_t  os_x[512];
    uint16_t os_pos;
    int32_t  onset_blk;
    int32_t  t1_at;                 /* our training 1's first sample, a8's; -1 not yet */
    /* the caller's frames as decoded, for the log (v90m_get_vfc): C0-C4's
     * bits 15-39 (bit i = frame bit 15 + i), the copies of that value heard
     * in a row (0: none), frames with another step code. Logged only: our
     * A frames are fixed (vfc_a8_fixed) */
    uint32_t cf[5];
    uint8_t  cf_n[5];
    uint8_t  cf_other;
    /* a WebTV box's mark (two field calls, 2026-12-09): after its C3 it
     * sends a frame with C0's step code, five copies, then C4; a Courier
     * never does. c3_heard: two copies of a C3 alike in a row; from then a
     * C0 step code is that frame (cx, cx_n as cf, cf_n), C0 kept. webtv:
     * two copies of it alike in a row (decided before our training 1:
     * the frames end there). webtv_t1 (vfc_ans_webtv; 1 at init): our
     * WebTV adaptations then (webtv_on, fixed as our training 1 begins):
     * our training 1 in its layout (the switch t1_sw), and (0.8.12) its
     * training 1 waited for after ours (the S watch against our echo's
     * residue, S_WAIT_WEBTV) and its E (E_AFTER_SW_WEBTV) */
    uint8_t  c3_heard;
    uint8_t  cx_n;
    uint8_t  webtv, webtv_t1;
    uint8_t  webtv_on;
    uint32_t cx;
    uint16_t t1_sw;                 /* our training 1's ones -> zeros switch, our symbol from S's
                                       first: T1_SWITCH (8628), a WebTV's 8373; 0 before it begins */
    /* (0.8.12) the S watch for the log (v90m_get_vfc_start): samples from
     * our training 1's first (-1 before it), that count at the caller's S
     * heard (-1 none), the loudest 5 ms block it measured after our switch
     * (0 none) */
    int32_t  t1_n, s_at;
    int64_t  s_peak;
    /* training 1, sequence 2 and data mode */
    vfc_mod_t mod;
    vfc_trn_t trn;
    vfc_seq2_t seq2;
    vfc_enc_t enc;
    uint32_t sym;                   /* our symbols in this segment */
    uint32_t zeros;                 /* our training 1's zero symbols */
    /* the caller's S over our training: 5 ms blocks against our echo;
     * in data mode the same fields watch its carrier (20 ms blocks) */
    int64_t  e_acc, e_base;
    uint16_t e_n, e_blocks;
    uint8_t  e_run;                 /* blocks over the threshold in a row */
    /* our echo (EC_NTAP samples, 12 ms, from ecd's delay), learned on our
     * training 1 while the caller is silent, then frozen; a far echo
     * (a longer round trip) is not cancelled */
    ec_t     ec;
    ecdly_t  ecd;
    int16_t  last_tx;
    int16_t  echo_delay;            /* given (vfc_ans_line); -1: measured */
    /* the rate: the start-up's estimate of the line (vfc_line_db10) from
     * what the canceller left of our echo late in our training 1 (res_*),
     * the caller's training 1 heard (far_*, we silent) and the receiver's
     * error on it; the rates it carries under max_bps, our R; the caller's
     * E's, the data mode's */
    int64_t  res_acc, far_acc;
    int32_t  res_n, far_n;
    int32_t  max_bps;               /* 0: none */
    int16_t  line_db10;             /* -1: not yet */
    uint16_t r_ours;                /* 0 until our sequence 2 begins */
    const vfc_rate_t *rate;
    vfc_rate_t short_tx, short_rx; /* per-direction WebTV data units */
    /* the receiver */
    v34_params_t shell;
    vfc_rx_t rx;
    /* On VFCA_ERR_NO_E and VFCA_ERR_NO_SWITCH, these are the diagnosis, as
     * they stood at the failure (nothing runs after it): rx_sw (its
     * switch heard; -1 none), r_far (its R heard; 0 none), known_bad, and
     * win (the last 64 bits decoded); with line_db10 above (-1: our
     * sequence 2 never began) */
    vfc_trn_t known;                /* the caller's training 1 through its absolute segment */
    vfc_tdem_t tdem;
    uint64_t win;                   /* its bits from its training 1's differential segment on,
                                       the newest in bit 63 */
    uint32_t nbits;                 /* ... how many */
    int32_t  rx_sw;                 /* its training 1's first zero symbol (the receiver's); -1
                                       not heard yet */
    uint16_t sw_ones;               /* ... one bits before it (counted to 1000) */
    uint8_t  sw_zeros;              /* ... zero bits in a row after them */
    uint16_t r_far, e_far;          /* its R and E (0 none yet) */
    int32_t  rx_data_at;            /* the receiver's first data symbol; -1 not yet */
    uint32_t known_bad;             /* known symbols from 600 on whose 4-point decision differed (lock) */
    /* (0.8.13) a caller trained after our training 1 (its S heard in our
     * silence, VFCA_WAIT: a WebTV's and D-Modem's way, never a Courier's)
     * gets a WebTV's waits with or without the mark; a lock that failed
     * (known_bad over KNOWN_BAD_MAX by the absolute segment's end) is
     * dropped and the S watch runs again (s_drops, drop_bad: the last
     * one's misses); and its message's records are read (logged; a WebTV
     * sends six non-zero, a Courier zeros). All with webtv_t1 */
    uint8_t  s_late;
    uint8_t  s_drops;
    uint16_t drop_bad;
    vfc_msgrx_t msg;
    uint16_t post_ones;             /* initial ones after record six, up to 8192; bit 15 ends the count */
    uint8_t  msg_repeated;          /* one final repeat including the six records */
    uint16_t r_repeat;              /* symbols skipped back in the R sequence, zero until retried */
    /* (0.9.0) the caller's clock (vfc/README.md, "A Rockwell caller's
     * clock"): its symbols against ours, ppm (positive: its longer), as our
     * receiver's timing loop holds them when our sequence 2 begins (0
     * before); rockwell 1 when that is a Rockwell modem's, 3422.22 baud
     * (VFC_RW_PPM_MIN to VFC_RW_PPM_MAX), with webtv_t1: our sequence 2
     * and data at its clock from then (vfc_mod_rockwell) */
    int16_t  clock_ppm;
    uint8_t  rockwell;
    /* (0.9.0) the caller's retrain requests (VFCA_RN). rn_n: answered this
     * call; rn_at: the receiver's symbol of the last (-1 none). Our
     * answer: rn_sym counts symbols sent including any retry (rn_retry),
     * rn_e_at indexes our first E in vfc_rn_q (-1 while waiting).
     * The receiver: rn_rx 0 on its pattern (rn_q its
     * point), 1 its reversal heard (rn_rev: its reversed symbols in a
     * row, to 2) and its R and E read (rn_win the bits, the newest in bit
     * 63, rn_bits how many), 2 its data again; rn_r, rn_e its R and E (0
     * none), kept for the log */
    int32_t  rn_left;               /* full restart only: samples left of the original retrain */
    int32_t  rn_c0_at;              /* last matching C0, samples into the retrain */
    uint8_t  rn_c0_run;             /* consecutive copies at 40-bit spacing */
    uint8_t  short_n;               /* symbols since a short WebTV hold reversed, zero when idle */
    uint8_t  short_r;               /* entered this exchange on the early R */
    uint16_t rn_n;
    int32_t  rn_at;
    uint32_t rn_sym;
    int32_t  rn_e_at;
    uint8_t  rn_rx, rn_q, rn_rev, rn_retry;
    uint16_t rn_r, rn_e;
    uint64_t rn_win;
    uint32_t rn_bits;
    v34_getbit_fn get;
    v34_putbit_fn put;
    void    *user;
} vfc_ans_t;

/* the engine, idle; gain_q12: 4096 sends the spec's -17.3 dBm0 */
void    vfc_ans_init(vfc_ans_t *v, int gain_q12, v34_getbit_fn get, v34_putbit_fn put, void *user);
/* After vfc_ans_init, the line as configured: echo_delay, samples from a
 * sample sent to its echo starting back (-1: measured on our training 1);
 * max_bps, the fastest rate to offer (0: any) */
void    vfc_ans_line(vfc_ans_t *v, int echo_delay, int max_bps);
/* After vfc_ans_init (on there): a WebTV's mark heard (vfc_ans_t.webtv),
 * our WebTV adaptations (1), or a Courier's start-up whatever the caller
 * (0): our training 1's switch at its receiver's symbol 7936 as its own
 * is (S, S-bar, the 2-point and absolute segments, the zeros and sequence
 * 2 stay), and (0.8.12) its training 1 and its E waited for after ours
 * (vfc_ans.c S_WAIT_WEBTV, E_AFTER_SW_WEBTV); (0.8.13) the same waits to
 * any caller that trains in our silence (s_late), a failed lock dropped
 * (s_drops) and the caller's records read (msg). 0: none of it */
void    vfc_ans_webtv(vfc_ans_t *v, int on);
/* the WebTV's C0 (frame bits 15-39, as vfc_ans_t.cf): frame bits 20 and
 * 36 not the Courier's. Also reported in v90m_get_vfc_start c0_webtv. */
#define VFC_C0_WEBTV 0x1E13ED0u
/* While V.8's answer tone runs (from before its first sample): the ID
 * under it (vfc_ans_id, one sample a sample of the tone, from its first;
 * add it to the tone) and the 800 Hz watch (spec 2, 3.1): 1 once the 800
 * Hz has been heard (then vfc_ans_init with the same gain, keeping id and
 * t800, and vfc_ans_start with the tone's state) */
void    vfc_ans_watch_init(vfc_ans_t *v, int gain_q12);
int16_t vfc_ans_id(vfc_ans_t *v);
int     vfc_ans_watch(vfc_ans_t *v, int16_t rx);
/* VFCA_ANS from now: the answer tone carried on from ans (its phase and
 * reversals), the 800 Hz heard */
void    vfc_ans_start(vfc_ans_t *v, const ansam_t *ans);
void vfc_ans_feedback(vfc_ans_t *v, int stalled, int blocked, unsigned ack);
int16_t vfc_ans_tick(vfc_ans_t *v, int16_t rx);
/* 1 in data mode both ways */
static inline int vfc_ans_data(const vfc_ans_t *v) { return v->state == VFCA_DATA && v->rx_data_at >= 0; }
/* our cleardown, from data mode (vfc.h VFC_CD_*): 1 once it has all gone.
 * Once the far's has been heard (far_cd 1), none: the hold goes on and
 * the call ends as the far's (vfc.h VFC_HOLD_MS) */
static inline void vfc_ans_cleardown(vfc_ans_t *v) { if (!v->far_cd) v->clr = 1; }
static inline int vfc_ans_cleared(const vfc_ans_t *v) { return v->clr && v->clr_sym >= VFC_CD_END; }
/* data mode's SNR (vfc_rx_data_snr_db10), dB x 10; the training's before */
int     vfc_ans_snr_db10(const vfc_ans_t *v);

#endif
