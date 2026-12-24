/* v90d/vfc - V.FC's caller (spec 10; 2-7 for what it shares with the
 * answerer): from the answerer's tone to data mode both ways at 14400 to
 * 28800 bit/s.
 *
 *   VFCC_WATCH the answer tone: its onset to the sample, and the "ROCK" ID
 *              under it (spec 2: the PN at 2000 Hz, the tone cancelled,
 *              GPA-descrambled ones, then the octets 52 4F 43 4B). Silent
 *   VFCC_800   with ID or forced plain ANS: 800 Hz from onset + 11,540
 *              samples, to the sample (spec 10 row 2: the hard rule; at
 *              1.4481 s the answerer's records go non-zero and the call
 *              fails), 300 ms
 *   VFCC_S800  16 ms of silence, the 4-tone marker (96 ms), the probe until
 *              17 samples before our channel, which starts about 26 ms
 *              after the answerer's alternation is heard (row 3b); the
 *              1025 Hz channel: alternation, the pre-frame message, C0 until
 *              the answerer's A0 is heard, C1 at A0 + 92 ms (on a C0
 *              boundary), C1-C3 x 4, C4 until two of its A6 are heard, then
 *              a header and 6 bits more (rows 3-5); its A frames decoded for
 *              the log
 *   VFCC_QUIET silent: the answerer's training 1 (GPA, known symbol by
 *              symbol) trains our receiver
 *   VFCC_T1    our training 1 (GPC) from its ones -> zeros switch heard +
 *              25 ms: ones, then zeros until its sequence 2's S is heard +
 *              25.5 ms (rows 6-7); our echo learned on our ones
 *   VFCC_SEQ2  our sequence 2 (row 8): 34 ones, the message, ones until the
 *              answerer's R is heard + 10.6 ms, 01010101, R x 8 (and on
 *              until its R is heard), E x 4 (row 9). Our R offers the rates
 *              the line carries (vfc_rates_for: the start-up's estimate,
 *              vfc_line_db10); our E names the fastest in its R and ours
 *              (one rate both ways, DG898). Its sequence 2 read meanwhile:
 *              the message, whose six records must be zero (spec 12.7:
 *              else the call is refused as unsupported), its R, its E (the
 *              rate of ours)
 *   VFCC_DATA  that rate both ways (row 10): ours from the symbol after
 *              our E, its from the symbol after its E
 *
 * The echo canceller spans 12 ms (ec.h) from our echo's delay, measured on
 * our training 1 (ecdly.h; the answerer silent) unless given
 * (vfc_call_line), as vfc_ans.h's. What we sent, for that, is kept in the
 * owner's memory (vfc_call_ecd): the caller's engine sits beside the
 * others while its watch runs, and the history (8.7 KB) can share theirs
 * once V.FC has the line. Without it the echo is taken as 0 samples back.
 *
 * Integer only, no allocation. One sample in, one out. */
#ifndef V90D_VFC_CALL_H
#define V90D_VFC_CALL_H
#include <stdint.h>
#include "vfc.h"
#include "vfc_s800.h"
#include "../modem/tonedet.h"
#include "../modem/ec.h"
#include "../modem/ecdly.h"
#include "../modem/supnote.h"

enum { VFCC_WATCH, VFCC_800, VFCC_S800, VFCC_QUIET, VFCC_T1, VFCC_SEQ2, VFCC_DATA,
       VFCC_NONE,                       /* no eligible V.FC tone, or V.8 preferred */
       VFCC_FAILED };
enum { VFCC_OK = 0,
       VFCC_ERR_NO_ALT,                 /* no answerer alternation 2 s into our probe */
       VFCC_ERR_NO_A0,                  /* no A0 3 s into our channel (spec 9) */
       VFCC_ERR_NO_S,                   /* no answerer training 1 2 s after our channel */
       VFCC_ERR_NO_SEQ2,                /* no answerer sequence 2 over our zeros (0.96 s) */
       VFCC_ERR_NO_SBAR,                /* its sequence 2's S heard but not its S-bar */
       VFCC_ERR_RECORDS,                /* its message's records not zero: unsupported (spec 12.7) */
       VFCC_ERR_NO_R,                   /* no R in its sequence 2 */
       VFCC_ERR_RATE,                   /* its R offers none of our rates */
       VFCC_ERR_NO_E,                   /* its E not found */
       VFCC_ERR_BAD_E,                  /* its E names a rate other than ours */
       VFCC_ERR_LOST,                   /* data mode: its carrier gone for 1 s */
       VFCC_ERR_CLEARDOWN };            /* data mode: it cleared down (vfc_rx_data) */

/* our 800 Hz's first sample after the answer tone's onset (spec 10 row 2) */
#define VFC_C_ONSET_TO_800 11540
/* the caller's frames C0-C4 (spec 10 row 5): A0, A1, A3, A4, A6's bits */
#define VFC_C8_FRAMES 5
extern const uint32_t vfc_c8_fixed[VFC_C8_FRAMES];

#define VFCC_RING 1024              /* the onset's search back (tonedet's 60 ms and more) */
/* the ID's receiver (vfc_call.c id_rx) */
#define VFCC_ID_LAG 9               /* samples held back: a reversal 2 ahead, tested on the 8 from it */
#define VFCC_ID_NT 3                /* the tone's references: 2100 Hz and ANSam's 15 Hz side tones */
#define VFCC_ID_FORK 640            /* samples the forks run after a reversal */
#define VFCC_ID_NFORK 4             /* the reversal 2 and 1 samples earlier than ours, 1 and 2 later */
typedef struct {                    /* one path: the tone cancelled, the frame receiver's phase */
    int32_t  w[VFCC_ID_NT][2];      /* the tone's weights: cos, sin; Q12 of amplitude */
    int32_t  yr[10], yi[10];        /* the frame receiver's samples a symbol back, by phase */
} vfc_idp_t;

typedef struct {
    uint8_t  state, err;
    uint8_t  vfc_only;              /* host explicitly offers V.FC alone */
    uint8_t  id_ok;                 /* the ID heard */
    uint8_t  v8_too;                /* set by the host after vfc_call_init: it has V.8 to
                                       offer, so an answerer that offers V.8 too (ANSam)
                                       is left to V.8 (#70) */
    uint8_t  ansam;                 /* the tone's 15 Hz AM (V.8's ANSam), told when the
                                       watch decides */
    uint8_t  rx_stage;              /* RXS_* (vfc_call.c) */
    uint8_t  clr;                   /* the host's cleardown (modem/orig.c): ours sent (vfc.h VFC_CD_*) */
    uint16_t clr_sym;               /* its symbols sent, VFC_CD_END at the end */
    uint8_t  clr_ext;               /* its R's symbols sent past VFC_CD_LEN (mod 8) while far_cd holds */
    uint8_t  far_cd;                /* the far's cleardown heard (vfc.h VFC_HOLD_MS): 1 before ours, 2 during */
    uint8_t  quiet;                 /* lost_watch's last 20 ms block under its floor */
    int32_t  hold;                  /* samples since far_cd (-1 none) */
    int32_t  gone;                  /* the far carrier gone: samples of VFC_HOLD_TAIL_MS left (-1 not yet) */
    supnote_t note;                /* the engine's last decision (the call ended: SUPR_VFC_LOST) */
    int16_t  gain;                  /* our transmit level, Q12 of the spec's */
    int32_t  n;                     /* samples since vfc_call_init: rx[n] in, tx[n] out */
    int32_t  t;                     /* samples since our 800 Hz began */
    /* the watch: 2100 Hz in 10 ms blocks, the onset searched back in the
     * ring; the tone cancelled before the ID's receiver (id_rx) */
    tonedet_t ans;
    uint8_t  ans_off;               /* its blocks off in a row (2100 Hz gone: 3) */
    int16_t  ring[VFCC_RING];
    int32_t  onset;                 /* the tone's first sample (n); -1 none yet */
    vfc_idp_t id;                   /* the ID's path (its frame receiver f8) */
    struct { vfc_idp_t p; vfc_f8rx_t f8; int8_t at; } fork[VFCC_ID_NFORK];  /* at: samples to its reversal (-1 past) */
    uint32_t id_ph, id_am;          /* the tone's phase, the AM's */
    int32_t  id_df;                 /* the tone's offset from 2100 Hz, a sample (Q32 of a turn) */
    int16_t  id_x[VFCC_ID_LAG];     /* the samples id_rx has yet to cancel, the oldest first */
    uint8_t  id_have;               /* id_x holds this many */
    uint16_t id_pend;               /* bit i: ours turns over at id_x[i] */
    uint16_t fork_left;             /* samples the forks run on (0: none) */
    uint8_t  rev_n;                 /* the tone's phase reversals caught (id_rx) */
    vfc_f8rx_t f8;                  /* the ID (2000 Hz, GPA), then the answerer's frames */
    uint32_t id_ones;               /* the ID's descrambled ones in a row */
    /* the 800-baud part, its events as t (-1 not yet) */
    int32_t  mark_at;               /* its marker heard (the detector's first crossing) */
    int32_t  alt_at;                /* its alternation heard (the detector's crossing) */
    int32_t  ch_at;                 /* our channel's first sample */
    int32_t  a0_at;                 /* the frame receiver's A0 (its end) */
    int32_t  a6_at;                 /* the second A6 */
    int32_t  quiet_at;              /* our channel's pulse tail has ended */
    int32_t  alt_z[2][2];           /* 2000 and 2800 Hz, one pole, Q8 */
    uint32_t alt_ph[2];
    int64_t  alt_blk, alt_old[4], alt_ref;  /* the detector's block maxima: the last four, older */
    uint16_t alt_n;
    int32_t  ch_n, ch_k;            /* the channel: samples from symbol 0's centre, symbols made */
    uint8_t  ch_done;               /* no more symbols */
    uint8_t  ch_qs[8];              /* symbol k's j^q at [k & 7] (VFC_M8_OFF: none) */
    uint32_t ch_ph;
    v34_scr_t ch_scr;
    uint32_t ch_bit;                /* data bits after the alternation */
    int32_t  c0_end;                /* the bit after the current C0 copy */
    uint8_t  ch_q, ch_frame, ch_copy, ch_last;
    /* the frames: ours (copies begun), the answerer's as decoded (A6 too:
     * the Courier's C4 x 10 ends before the A6 arrive) */
    uint8_t  c_sent[VFC_C8_FRAMES];
    uint32_t af[VFC_A8_FRAMES];
    uint8_t  af_n[VFC_A8_FRAMES];
    uint8_t  af_other, a6_n;
    /* training 1, sequence 2 and data mode */
    vfc_mod_t mod;
    vfc_trn_t trn;
    vfc_seq2_t seq2;
    vfc_enc_t enc;
    uint32_t sym;                   /* our symbols in this segment */
    uint32_t zeros;
    int32_t  due;                   /* this state's next event (t); -1 none */
    int32_t  t1_at;                 /* our training 1's first sample (t) */
    int64_t  e_acc, e_base;
    uint16_t e_n, e_blocks;
    uint8_t  e_run;
    ec_t     ec;
    ecdly_t *ecd;                   /* the canceller's delay (vfc_ans.h's; vfc_call_ecd); NULL: 0 */
    int16_t  last_tx;
    int16_t  echo_delay;            /* given (vfc_call_line); -1: measured */
    /* the rate (vfc_ans.h's): our echo's residue late in our training 1,
     * the answerer's training 1 heard (we silent) and the receiver's error
     * on it then (t1_mse); the rates under max_bps, our R; the fastest in
     * its R and ours, our E's and the data mode's */
    int64_t  res_acc, far_acc;
    int32_t  res_n, far_n;
    int32_t  t1_mse;
    int32_t  max_bps;               /* 0: none */
    int16_t  line_db10;             /* -1: not yet */
    uint16_t r_ours;
    const vfc_rate_t *rate;
    /* the receiver */
    v34_params_t shell;
    vfc_rx_t rx;
    vfc_trn_t known;
    vfc_tdem_t tdem;
    int32_t  eq_cr[QRX_NTAP], eq_ci[QRX_NTAP], eq_freq;     /* training 1's equaliser */
    int32_t  s2_heard;              /* its sequence 2's S (t); -1 not yet */
    uint64_t win;                   /* its sequence 2's bits, the newest in bit 63 */
    uint32_t nbits;
    uint32_t hsr;                   /* the same bits, the newest in bit 0 (the message) */
    uint8_t  msg_state, n_rec, rec_bits, rec_bad;
    uint32_t rec[VFC_MSG_BLOCKS];   /* its records: tag << 20 | value, the first bit high */
    uint32_t rec_acc;
    uint16_t r_far, e_far;
    uint16_t ones;                  /* its ones in a row after the message */
    int32_t  rx_data_at;            /* the receiver's first data symbol; -1 not yet */
    uint32_t known_bad;
    v34_getbit_fn get;
    v34_putbit_fn put;
    void    *user;
} vfc_call_t;

/* from before the answer tone (its onset must be heard): gain_q12 4096
 * sends the spec's levels */
void    vfc_call_init(vfc_call_t *v, int gain_q12, v34_getbit_fn get, v34_putbit_fn put, void *user);
/* After vfc_call_init, the line as configured (vfc_ans_line's) */
void    vfc_call_line(vfc_call_t *v, int echo_delay, int max_bps);
/* What we send, kept for the echo canceller (ecdly_t, the owner's: modem/
 * orig.c's shares the engines' union), and our echo's delay measured on it
 * when not given. From before our 800 Hz's second sample (VFCC_800: orig.c
 * when the watch hands over) to the call's end; without it (NULL) the echo
 * is taken as 0 samples back and not measured */
void    vfc_call_ecd(vfc_call_t *v, ecdly_t *mem);
/* one sample: rx[n] in, tx[n] out. VFCC_WATCH and VFCC_NONE send nothing
 * (0): V.8 has the line until VFCC_800 */
int16_t vfc_call_tick(vfc_call_t *v, int16_t rx);
/* 1 once the call is V.FC's: our 800 Hz is going out */
static inline int vfc_call_on(const vfc_call_t *v) { return v->state != VFCC_WATCH && v->state != VFCC_NONE; }
static inline int vfc_call_data(const vfc_call_t *v) { return v->state == VFCC_DATA && v->rx_data_at >= 0; }
/* our cleardown, from data mode (vfc.h VFC_CD_*): 1 once it has all gone.
 * Once the far's has been heard (far_cd 1), none: the hold goes on and
 * the call ends as the far's (vfc.h VFC_HOLD_MS) */
static inline void vfc_call_cleardown(vfc_call_t *v) { if (!v->far_cd) v->clr = 1; }
static inline int vfc_call_cleared(const vfc_call_t *v) { return v->clr && v->clr_sym >= VFC_CD_END; }
int     vfc_call_snr_db10(const vfc_call_t *v);

#endif
