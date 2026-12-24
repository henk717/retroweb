/* V.32bis / V.32 duplex modem, 2400 symbols/s on an 1800 Hz carrier, echo
 * cancelled: 14400, 12000, 9600 and 7200 bit/s trellis coded, 4800 bit/s
 * uncoded. V.32 also supports nonredundant 9600. See V.32bis (02/91)
 * and V.32 (03/93). Answer mode (v32_init)
 * and call mode (v32_init_call). Fixed-point, sample-driven (8000 Hz, 16-bit
 * linear), no allocation: all state lives in the caller's v32_t. See
 * README.md. */
#ifndef V90D_V32_H
#define V90D_V32_H
#include <stdint.h>
#include "../modem/supnote.h"
#include "../modem/linegone.h"

/* data signalling rates: index 0..6, 2 + index bits per symbol. 0..4 are
 * V.32bis's. 5 and 6 are V.32terbo's (16800 and 19200 bit/s, issue #42,
 * docs/v32terbo-spec.md): their rate-signal bits are B13 and B14, their
 * 256- and 512-point maps v32_tabs_terbo.c's (v32_point_q). Off unless
 * cfg.rates asks for them (V32_RTERBO); V32_RALL is V.32bis's five */
#define V32_NRATES      7
#define V32_NRATES_BIS  5       /* V.32bis's rates: 0 .. 4 */
#define V32_R4800    (1u << 0)
#define V32_R7200    (1u << 1)
#define V32_R9600    (1u << 2)
#define V32_R12000   (1u << 3)
#define V32_R14400   (1u << 4)
#define V32_R16800   (1u << 5)
#define V32_R19200   (1u << 6)
#define V32_RTERBO   (V32_R16800 | V32_R19200)
#define V32_RALL     0x1Fu      /* V.32bis's rates, every caller's "all" */
#define V32_BITRATE(idx) (2400 * (2 + (idx)))

/* v32_t.rt_why, who began the last retrain: the values of modem/callev.h's
 * WHY_* (api/v90modem.c checks that they are) */
#define V32_WHY_FAR       0     /* the far end: its 1800 Hz or AC */
#define V32_WHY_OURS      1     /* ours: v32_retrain, or a renegotiation step unanswered */
#define V32_WHY_RX_ERRORS 2     /* ours: the receiver's error */

typedef int  (*v32_getbit_fn)(void *user);
typedef void (*v32_putbit_fn)(void *user, int bit);

/* ---------------- coding (2.3, 4, 5.2, 5.3) ---------------- */
typedef struct { uint32_t reg; } v32_scr_t;
/* answer = 1: GPA (1 + x^-5 + x^-23), 0: GPC (1 + x^-18 + x^-23) */
int v32_scramble(v32_scr_t *s, int answer, int di);
int v32_descramble(v32_scr_t *s, int answer, int ds);

/* differential + trellis encoder state */
typedef struct { int y; int st; } v32_enc_t;      /* y = Y1<<1|Y2 of the last symbol; st = delay elements */
/* q = the symbol's data bits, Q1 (first in time) in the most significant
 * position; rate = index 0..6 (2 + rate bits). Writes the signal point
 * (V32_PQ units of Figure 2-1's scale, v32_point_q) and returns its label
 * (Y0 Y1 Y2 Q3 .. Qn; Y1 Y2 at 4800). V.32terbo's 16800 and 19200 use
 * this encoder unchanged with the longer label (docs/v32terbo-spec.md, 3). */
int  v32_encode(v32_enc_t *e, int rate, int q, int *x, int *y);
/* the convolutional encoder alone (Figure 1): next state for state st
 * (a<<2 | b<<1 | c, c = Y0) and input y12 = Y1<<1|Y2 */
int  v32_trellis_next(int st, int y12);
/* the signal point for a label, in the scale of Figure 2-1 (integers): rates
 * 0..4 only, V.32terbo's points are not on that grid (0, 0 for them) */
void v32_point(int rate, int label, int *x, int *y);
/* the signal point for a label at any rate 0..6, V32_PQ units per unit of
 * Figure 2-1's scale; 0, 0 for a rate or label out of range */
#define V32_PQ 64
void v32_point_q(int rate, int label, int *x, int *y);
/* synchronising states: 0 = A, 1 = B, 2 = C, 3 = D (each +90 degrees) */
void v32_state_point(int abcd, int *x, int *y);

/* rate signal (Table 5): B0 is the most significant bit of the 16-bit word */
#define V32_RW_BASE  0x0991u      /* B4 B7 B8 B11 B15 */
#define V32_RW_SYNC  0xF111u      /* B0-B3 B7 B11 B15 */
#define V32_RW_E     0xF000u
/* V32_R* mask -> 16-bit sequence; and back. V.32terbo's 16800 and 19200 are
 * B13 and B14, which V.32bis reserves ("set to zero when transmitting and
 * ignored during the reception", Table 5 Note 2): a V.32bis-only modem
 * keeps them out by its own rates (cfg.rates), never by these two */
uint16_t v32_rate_word(unsigned rates);
unsigned v32_word_rates(uint16_t w);
/* V.32's own rate signal (Table 6/V.32), the same synchronising bits: B4
 * 2400 (for further study), B5 4800, B6 9600, B8 trellis coding at the
 * highest rate of B4-6, B9-14 0 0 1 0 0 0. B4 and B8 both one mark
 * V.32bis's (Note 1); either clear, the far end is a V.32 modem */
#define V32_RW_B4    (1u << 11)
#define V32_RW_B8    (1u << 7)
int      v32_word_bis(uint16_t w);
/* what a far end's rate signal offers: V.32bis's, all its rate bits; a V.32
 * modem's, 4800 (B5) and 9600 (B6). B8 selects the coding at 9600. */
unsigned v32_word_rates_far(uint16_t w);
/* a rate signal in V.32's format, for a V.32 far end: 4800 and 9600 of
 * `rates` (B5; B6 with B8), B4 clear; no rate: a cleardown (B4-6 0 0 0) */
uint16_t v32_rate_word_v32(unsigned rates);

/* ---------------- Viterbi decoder for the 8-state code ---------------- */
#define V32_VDEPTH 24
#define V32_UNIT   512            /* receiver units per signal space unit */
typedef struct {
    int      rate;
    int32_t  pm[8];
    uint16_t hist[32][8];         /* per step and state: label << 3 | previous state */
    int      pos; uint32_t n;
    uint8_t  next[8][4];
} v32_vit_t;
void v32_vit_init(v32_vit_t *v, int rate);
/* One received point (V32_UNIT per signal space unit). *hard = label of the
 * nearest point. Returns the label decided for the symbol V32_VDEPTH symbols
 * ago, or -1 while the decoder is still filling. */
int  v32_vit_step(v32_vit_t *v, int32_t zr, int32_t zi, int *hard);
/* The same by searching the points of each subset: the reference of the step
 * above, which takes it at 4800 and V.32terbo's rates */
int  v32_vit_search(v32_vit_t *v, int32_t zr, int32_t zi, int *hard);
/* Differential decoding of one decided label: returns the symbol's data bits
 * (Q1 in the most significant position); *yprev is the decoder's memory. */
int  v32_decode_bits(int rate, int label, int *yprev);

/* ---------------- transmitter ---------------- */
#define V32_TXL 12                /* pulse length, symbols */
#define V32_TXD 6                 /* symbols by which the line signal trails the canceller's reference */
/* the longest pulse v32tx_set_pulse takes: HST's forward pulse (modem/hst_tabs.h, HST_FL) */
#define V32_TXL_MAX 30
/* symbols of history the transmitter keeps: the longest pulse, V32_TXD back */
#define V32_TXH (V32_TXL_MAX + V32_TXD)
/* samples from the tick that generates a symbol to the centre of its pulse on the line */
#define V32_TX_DELAY ((V32_TXD + V32_TXL / 2) * 10 / 3)
typedef enum {
    V32_TX_SILENCE, V32_TX_AC, V32_TX_CA, V32_TX_AA, V32_TX_CC,
    V32_TX_S, V32_TX_SBAR, V32_TX_TRN, V32_TX_RATE, V32_TX_ONES, V32_TX_DATA,
    /* the synchronising state in `abcd`, which the caller sets before each
     * symbol (HST's training, modem/hst_fwd.c); V.32 never sends it */
    V32_TX_STATE
} v32_txmode;

typedef struct {
    int        answer;
    v32_txmode mode;
    /* symbols, carrier rotation applied, newest first: br[h + k], bi[h + k]
     * is the one k symbols back, k < V32_TXH. The line signal is built from
     * the ones V32_TXD back; the echo canceller's reference from the newest,
     * so that it leads the echo it has to model. V32_PQ units (V.32terbo's
     * points are not on Figure 2-1's grid). A symbol goes in at h - 1; at
     * h = 0 the history first moves up by V32_TXH, once in V32_TXH symbols
     * (a shift by one place every symbol cost HST's held forward channel
     * 1 % once the symbols were 16-bit) */
    int16_t    br[2 * V32_TXH], bi[2 * V32_TXH];
    int        h;                 /* the newest symbol's index in br, bi: 0 .. V32_TXH */
    const int16_t *pulse;         /* the line pulse: [10][pulse_len][2], v32_txh's layout */
    int        pulse_len;         /* symbols */
    int        acc;               /* pulse phase 0..9 (thirds of a sample) */
    int        newsym;            /* a symbol began with the sample just produced */
    int16_t    ref;               /* the echo canceller's reference for that sample */
    int        rot;               /* symbol count mod 4: carrier phase at the symbol */
    int32_t    gain;
    v32_scr_t  scr;
    v32_enc_t  enc;
    int        rate;              /* data rate index for ONES / DATA */
    uint16_t   rword; uint8_t uncoded; int rbit;   /* rate sequence being sent, next bit 0..15 */
    int        abcd;              /* last 4800 state sent */
    uint32_t   nsym;              /* symbols sent in this mode */
    v32_getbit_fn getbit; void *user;
} v32tx_t;

void    v32tx_init(v32tx_t *t, int answer, int level, v32_getbit_fn getbit, void *user);
/* A new symbol is generated by the next v32tx_tick() when this is true: the
 * mode set before that tick is the mode of that symbol. */
int     v32tx_symbol_due(const v32tx_t *t);
/* The line pulse (v32tx_init: V.32's own, V32_TXL symbols): `len` symbols,
 * 1 .. V32_TXL_MAX, of 10 phases a third of a sample apart, each `len`
 * complex taps (the carrier folded in, phase counted from the symbol's
 * start), Q14, in v32_txh's layout [phase][symbol age][re, im]. The gain set
 * by v32tx_init assumes V.32's line RMS per unit symbol gain. Set it before
 * the first symbol. With another pulse than V.32's no echo canceller's
 * reference is made (`ref` stays as it was, 0 from v32tx_init: HST's
 * forward channel has no canceller). An out-of-range `len` leaves the pulse
 * as it was. */
void    v32tx_set_pulse(v32tx_t *t, const int16_t *taps, int len);
/* (0.9.0, #51) the transmit level from the next sample: as v32tx_init's
 * level (HST's level rule, modem/suphst.c) */
void    v32tx_set_level(v32tx_t *t, int level);
void    v32tx_set_mode(v32tx_t *t, v32_txmode mode);
int16_t v32tx_tick(v32tx_t *t);

/* ---------------- echo canceller ---------------- */
#define V32_EC_NEAR 96            /* samples: near echo path, 12 ms */
#define V32_EC_FAR  96            /* samples: far echo window, 12 ms */
#define V32_EC_HIST 16384         /* transmit history: longest far echo delay, 2 s */
typedef struct {
    int16_t hist[V32_EC_HIST]; int hpos;
    int16_t xn[2 * V32_EC_NEAR]; int npos;     /* doubled delay lines, newest first */
    int16_t xf[2 * V32_EC_FAR];  int fpos;
    int32_t hn[V32_EC_NEAR], hf[V32_EC_FAR];   /* Q24 */
    int64_t energy;               /* sum of x^2 over both delay lines */
    int     bulk;                 /* far window starts this many samples back */
    int     near_delay;           /* and the near one this many (I/O buffering) */
    int64_t pw_in, pw_out;        /* smoothed power before / after cancelling, x256 */
} v32ec_t;
void    v32ec_init(v32ec_t *e);
/* far echo window from `samples` back (not less than V32_EC_NEAR: a far echo
 * nearer than that is the near canceller's) */
void    v32ec_set_bulk(v32ec_t *e, int samples);
/* before any tick: samples from handing a sample to the line until its echo
 * can start to come back (a driver's buffering); 0 when tx and rx are in step */
void    v32ec_set_near_delay(v32ec_t *e, int samples);
/* tx: the reference for the sample being sent (v32tx_t.ref, see v32_ec.c);
 * rx: the sample received; mu_shift: step 2^-mu_shift, negative = frozen.
 * Returns rx minus the echo estimate. */
int32_t v32ec_tick(v32ec_t *e, int16_t tx, int32_t rx, int mu_shift);

/* ---------------- receiver ---------------- */
#define V32_HELD_SYMS  96        /* data symbols a receiver can hold back (v32rx_hold) */
#define V32_RXP 48                /* fractional delays in the filter bank */
#define V32_RXN 33
#define V32_EQN 32                /* T/2-spaced equaliser taps */
#define V32_SL_HIST 4             /* the slip watch's 10 ms windows of the integrator kept */

typedef enum {
    V32_RX_TONE,                  /* detectors only (AA / CC tone, S) */
    V32_RX_S,                     /* S present: gain, timing; waiting for S-bar */
    V32_RX_TRAIN,                 /* S-bar and TRN against the known sequence */
    V32_RX_DD4,                   /* 4-point decisions: end of TRN, rate signals */
    V32_RX_DATA
} v32_rxmode;

typedef struct {
    int        answer;
    v32_rxmode mode;
    int16_t    ring[64]; int rpos;
    int32_t    tnext, t_integ;
    uint32_t   cph, dph;
    int        half;
    uint32_t   nsamp;             /* samples processed */
    /* band-edge timing */
    int32_t    lr, li, ur, ui;    /* resonators at 600 and 3000 Hz */
    int32_t    te;                /* last timing error (diagnostic) */
    /* (0.9.0, #58) the slip watch, in data mode (v32_set_slip_repair): see
     * v32_rx.c's slip_watch */
    int        sl_on;             /* 1: it watches and repairs */
    int32_t    sl_acc, sl_last;   /* te summed over this window; the last window's mean */
    int        sl_n, sl_hold;     /* symbols in this window; windows not judged yet */
    int32_t    sl_integ[V32_SL_HIST];   /* t_integ at the end of the last windows, newest first */
    uint32_t   slips;             /* repairs made: a sample dropped or repeated, read as one */
    /* raw T/2 history and detectors */
    int32_t    yr[8], yi[8]; int ypos;
    int64_t    pw_raw;            /* smoothed |y|^2 */
    int64_t    tone_p, tone_q;    /* smoothed Re(v v*[-4]) / 16 and |v|^2 / 16 */
    int        tone_run;          /* half symbols an 1800 Hz tone has been steady */
    int        pure_run;          /* ... and has been all there is on the line */
    int        rev_count; uint32_t rev_t; int rev_hold;   /* phase reversals seen, time of the last */
    int64_t    c4;                /* smoothed Re(y y*[-4]): S and S-bar */
    int64_t    sq;                /* smoothed power at 1800 Hz, for the same */
    int        s_run;             /* half symbols S has been present */
    int        ln_run;            /* ... an 1800 Hz tone with S's lines at 600 and 3000 Hz, however weak */
    /* gain, equaliser, carrier */
    int32_t    gain;              /* Q16 */
    int64_t    agc_acc; int agc_n;
    int32_t    xr[V32_EQN], xi[V32_EQN];
    int32_t    wr[V32_EQN], wi[V32_EQN];     /* Q24 */
    uint32_t   theta; int32_t freq;
    int32_t    o1r, o1i, o2r, o2i;           /* previous on-time samples (S-bar detector) */
    int        sbar_neg;
    int        s_lost;            /* calling modem, S mode: symbols with nothing on time in a row */
    uint32_t   nsym;              /* symbols in this mode */
    int32_t    mse;               /* smoothed |error|^2, 4096 = one signal space unit squared */
    int32_t    zr, zi;            /* last equalised point (diagnostic) */
    /* training reference and 4800 bit/s decoding */
    int        ref_idx;           /* reference symbol: < 0 S, 0..15 S-bar, then TRN */
    v32_scr_t  ref_scr;
    v32_scr_t  dscr_dir, dscr;    /* descramblers: TRN dibits taken directly; differential */
    int        abcd;              /* last 4800 state decided */
    uint32_t   trn_ones;          /* run of ONEs out of the direct descrambler */
    uint64_t   bits;              /* last 64 descrambled bits (differential path), newest in bit 0 */
    int        nbits;
    /* rate signals */
    uint16_t   rate_word;         /* last rate sequence accepted (0 = none) */
    int        rate_seen;         /* consecutive identical sequences */
    int        frame_bit;         /* bits since the last frame boundary, -1 = unsynchronised */
    uint16_t   e_word;            /* E sequence received (0 = not yet) */
    /* the rates (V32_R*) an E may name: the highest of these in E is the
     * one taken. v32rx_init: V32_RALL; v32_init / v32_init_call: cfg.rates,
     * so that B13 and B14 from a far end are ignored unless terbo is ours */
    uint8_t    e_rates, uncoded;
    /* data */
    int        rate;
    v32_vit_t  vit;
    int        yprev;             /* differential decoder memory */
    uint32_t   ndata;             /* data symbols received */
    uint32_t   clamp;             /* decoded symbols still to discard (circuit 104 clamped) */
    /* data symbols held back (v32rx_hold) while what arrives may be a far
     * preamble: delivered (v32rx_release), or cut where it began (v32rx_cut) */
    int        hold;
    int        held_s;            /* symbols held, oldest first */
    uint32_t   held_t[V32_HELD_SYMS];   /* when each was decided (nsamp) */
    uint8_t    held_q[V32_HELD_SYMS];   /* its bits, descrambled, the first in the top bit of 2 + rate */
    v32_putbit_fn putbit; void *user;
    /* calling modem only (answer = 0): the answerer's AC / CA, 600 and 3000
     * Hz (6.1, 7.1). Its alternating part, half the difference of samples a
     * symbol apart, in which any 1800 Hz (our own AA / CC echo) cancels */
    int64_t    ac_p, ac_m;        /* smoothed power of it, and its product with itself a symbol back */
    int        ac_run;            /* half symbols AC has been there */
    int        ac_pure;           /* ... and has been all there is on the line */
    int        ac_rev; uint32_t ac_rev_t; int ac_hold;   /* AC <-> CA reversals seen, time of the last */
    int32_t    ac_dr[32], ac_di[32]; unsigned ac_dp;     /* the alternating part, the last 32 half symbols */
    int        ac_co, ac_neg, ac_since;   /* its product with itself AC_LAG back: positive, negative for so long; half symbols since a reversal */
} v32rx_t;

/* samples from the pulse centre of the first reversed AC / CA symbol arriving
 * to ac_rev counting it (measured: test_acdet) */
#define V32_AC_LAT 20

void v32rx_init(v32rx_t *r, int answer, v32_putbit_fn putbit, void *user);
void v32rx_tick(v32rx_t *r, int32_t sample);
void v32rx_set_mode(v32rx_t *r, v32_rxmode mode);
/* data mode: from now on decided symbols are held, not delivered (a full
 * hold delivers its oldest symbol and goes on holding); release: the held ones
 * delivered, holding ends */
void v32rx_hold(v32rx_t *r);
void v32rx_release(v32rx_t *r);
/* the held symbols decided before t (nsamp) delivered, the rest dropped;
 * holding ends */
void v32rx_cut(v32rx_t *r, uint32_t t);
/* (0.9.0, #58) the slip watch on (1) or off, its state afresh (v32_set_slip_repair) */
void v32rx_slip_watch(v32rx_t *r, int on);
/* the held symbols dropped (a retrain); holding ends */
void v32rx_drop(v32rx_t *r);
/* samples from a data symbol's pulse centre at the receiver's input to the
 * moment its bits are decided, on a flat line: at 4800 the filter bank's
 * centre (16) and the equaliser's centre tap (16 T/2 taps, 26.67): 42.67;
 * at the trellis rates the Viterbi decoder's V32_VDEPTH less the one it
 * decides on, 23 symbols more (76.67): 119.33. test_caller's data straight
 * through renegotiations comes out with no bit lost or added over a window
 * of 3 samples at 4800 (42 .. 44) and 2 at the trellis rates (119 .. 120),
 * which agrees. A line that is not flat moves the equaliser's main tap
 * off its centre, and this with it (docs/limits.md) */
#define V32_RX_DLY     43
#define V32_RX_DLY_VIT 120

/* ---------------- the modem: start-up (6.1, 6.2), data, retrain (7) ---------------- */
typedef enum {
    V32S_AC1,        /* sending AC, waiting for the caller's 1800 Hz tone */
    V32S_CA,         /* sending CA, timing the round trip (unanswered: reversed again, AC, CA) */
    V32S_AC2,        /* reversed once more (AC; CA after one repeat) until the caller's tone drops */
    V32S_SILENCE,    /* 16 symbols */
    V32S_S1, V32S_SBAR1, V32S_TRN1,   /* first receiver conditioning signal: echo canceller training */
    V32S_R1,         /* rate signal R1 until the caller's S arrives */
    V32S_WAIT,       /* silent for MT */
    V32S_RXTRAIN,    /* training on the caller's S, S-bar, TRN; waiting for R2 */
    V32S_S2, V32S_SBAR2, V32S_TRN2,   /* second receiver conditioning signal */
    V32S_R3,         /* rate signal R3 until the caller's E arrives */
    V32S_E,          /* our E */
    V32S_B1,         /* 128 symbols of scrambled ones */
    V32S_DATA,
    V32S_CLEAR,      /* R3 calling for a cleardown, then V32S_FAILED */
    V32S_FAILED,
    /* call mode (v32_init_call); data mode is V32S_DATA, the end V32S_FAILED */
    V32S_C_AA,       /* sending AA, waiting for AC and its first phase reversal */
    V32S_C_AA64,     /* reversal seen: AA for 64 T more */
    V32S_C_CC,       /* sending CC, timing the round trip (NT) until the second reversal */
    V32S_C_LISTEN,   /* silent: the answerer's S, S-bar, TRN train the receiver; R1 */
    V32S_C_SNT,      /* S for NT */
    V32S_C_S, V32S_C_SBAR, V32S_C_TRN,   /* receiver conditioning signal: echo canceller training */
    V32S_C_R2,       /* rate signal R2 until R3 (the receiver trains on the second S, S-bar, TRN) */
    V32S_C_E,        /* our E */
    V32S_C_B1,       /* scrambled ones until 128 T after the answerer's E */
    /* rate renegotiation (8), either mode (v32_rn.c), from data mode back to
     * V32S_DATA. Responding (8.2): HEARD, PRE1, PRE2, R5, E, B1; initiating
     * (8.1): PRE1, PRE2, R4, E, B1 */
    V32S_RN_HEARD,   /* the far preamble heard (104 clamped): waiting for its R4 */
    V32S_RN_PRE1,    /* our preamble: AA (call mode) or AC (answer mode), 56 T */
    V32S_RN_PRE2,    /* ... then CC or CA, 8 T */
    V32S_RN_R4,      /* ours: R4 until the far rate signal is read and R4 has gone on 64 T */
    V32S_RN_R5,      /* the far end's: R5 for 64 T */
    V32S_RN_E,       /* E (repeated for 64 T and a cleardown when there is no rate in common) */
    V32S_RN_B1,      /* scrambled ones at the new rate for 24 T */
    V32S_NSTATES
} v32_state;

#define V32_ERR_NONE     0
#define V32_ERR_NO_TONE  1     /* the caller's AA (the answerer's AC) never came, or never reversed */
#define V32_ERR_TRAIN    2     /* no S / no rate signal / no E in time */
#define V32_ERR_NO_RATE  3     /* nothing in common, or the far end asked for a cleardown */
#define V32_ERR_CARRIER  4     /* signal lost in data mode, or reception too poor for any rate */

/* ---------------- data mode's decisions: the policy hook ----------------
 * Every 10 ms of data mode (connected, no retrain or renegotiation under
 * way, cfg.no_auto_retrain 0) the modem hands its policy what it measures
 * and carries out the action the policy returns. Every decision to change
 * the rate, retrain or give up is the policy's; the modem keeps the
 * mechanics (8.1, 7) and the far end's requests (8.2, 7), which are
 * followed whatever the policy. The link supervisor's rules (modem/sup32.c,
 * 0.9.0 #28: sup32_rules) unless v32_set_policy gave another. */
#define V32_PEV_NONE      0
#define V32_PEV_RENEG     1    /* a renegotiation ended, data moves again: ev_from the rate before, ev_far who began it */
#define V32_PEV_RETRAIN   2    /* data moves again after a retrain, either end's (ev_from the rate before) */
#define V32_PEV_RN_FAILED 3    /* data moves again after a retrain that a renegotiation of ours ended in
                                  (unanswered, never completed, or met by the far end's retrain;
                                  8 Note 3): ev_why its why, ev_from the rate before it */
#define V32_PEV_REFUSED   4    /* the last V32_ACT_RENEG could not be begun (no common rate below
                                  it, a V.32 peer, not in data mode): ev_why its why; nothing sent */
typedef struct {
    uint32_t ms;               /* data mode this call, ms (it stands still in retrains and renegotiations) */
    int      rate;             /* the rate in use (index) */
    unsigned rates;            /* the rates both ends are known to have: ours within the far end's
                                  own rate signal (calling: the answerer's R1; answering: the
                                  caller's R2), 4800 alone with a V.32 peer, the rate in use
                                  always. A drop to one of these cannot end in 8 Note 2's cleardown */
    unsigned rates_up;         /* the rates we may try for a raise: ours, calling within R1 (an
                                  answerer's R2 can hold back rates the caller has: the far R5 says) */
    int32_t  mse;              /* the receiver's error now (v32rx_t.mse, 4096 = one signal space unit squared) */
    int32_t  mse_avg;          /* the same followed over some 160 ms */
    int32_t  margin_db10;      /* 0.1 dB from mse up to where this rate is given up
                                  (v32_retrain_mse): below 0 the rate is failing */
    int      fit;              /* the highest of rates mse_avg allows (v32_rate_mse, as R3 is
                                  picked), else the lowest of rates */
    int      fit3;             /* the highest of rates_up that mse_avg allows with 3 dB to spare,
                                  else the lowest */
    int      can_reneg;        /* the far end may be asked (8.1): V.32bis, and no request of
                                  ours ended in a retrain since it last began one */
    int      ev, ev_from, ev_far, ev_why;   /* V32_PEV_* since the last call, once */
} v32_meas;

#define V32_ACT_NONE    0
#define V32_ACT_RENEG   1      /* renegotiate (8.1): R4 up to `rate` */
#define V32_ACT_RETRAIN 2      /* retrain (7.1, 7.2) */
#define V32_ACT_GIVE_UP 3      /* end the call (V32_ERR_CARRIER) */
typedef struct {
    int op;                    /* V32_ACT_* */
    int rate;                  /* V32_ACT_RENEG: the highest rate to ask for (index) */
    int why;                   /* V32_WHY_OURS or V32_WHY_RX_ERRORS: recorded as rn_why / rt_why */
} v32_act;
typedef v32_act (*v32_policy_fn)(void *ctx, const v32_meas *meas);

/* The supervisor's rules (modem/sup32.c, which says what they do): their
 * constants and their state in v32_t.pol */
#define V32POL_BAD_TICKS    200        /* 10 ms ticks: 2 s */
#define V32POL_UP_TICKS     1000       /* 10 s */
#define V32POL_FORGIVE      6000       /* a minute of good reception forgives one retrain */
#define V32POL_RT_MAX       3
#define V32POL_HOLD0_MS     60000u
#define V32POL_HOLD_MAX_MS  960000u
#define V32POL_JUDGE_MS     30000u
typedef struct {
    int32_t  bad;              /* ticks of poor reception, leaky */
    int32_t  up_run;           /* ticks in a row with room for a higher rate */
    int32_t  good;             /* ticks of good reception towards forgiving a retrain */
    int      auto_rt;          /* retrains of ours for poor reception, lately */
    uint32_t hold_ms;          /* the raise hold-off now */
    uint32_t hold_until;       /* no raise before this (v32_meas.ms) */
    uint32_t raised_at;        /* a raise of ours being judged: when it ended (0: none) */
    int      asked;            /* a raise of ours under way: the rate asked for (-1: none) */
} v32pol_t;

typedef struct {
    int           level;       /* transmit RMS, 16-bit sample units */
    unsigned      rates;       /* V32_R* enabled; V32_RTERBO (16800, 19200) only when named */
    v32_getbit_fn getbit;
    v32_putbit_fn putbit;
    void         *user;
    int           echo_delay;  /* samples of I/O buffering between our output and its echo's earliest return */
    int           no_auto_retrain;   /* 1: the policy is not asked: we never renegotiate or retrain
                                        for the line by ourselves (tests, measurements) */
} v32_cfg;

typedef struct {
    v32_cfg   cfg;
    int       call;            /* 1: call mode (v32_init_call) */
    int       retraining;      /* a retrain is running: connected stays 1, no data moves */
    v32tx_t   tx;
    v32ec_t   ec;
    v32rx_t   rx;
    v32_state state;
    int       error;
    uint32_t  nsamp;           /* samples since v32_init */
    uint32_t  seg;             /* transmit symbols in this state */
    uint32_t  t_state;         /* samples in this state */
    uint32_t  t_ca;            /* when the AC-CA reversal left (pulse centre); repeated: the latest */
    uint32_t  t_ac2;           /* when the CA-AC reversal should leave / left */
    int32_t   mt;              /* round trip as measured, samples (includes the caller's 64T) */
    int       ca_len;          /* symbols of CA to send (0 = not known yet), from the latest reversal */
    int       rerev;           /* AC-CA reversals repeated, unanswered (v32.c: REREV_MAX at most) */
    int64_t   tone_ref;        /* level of the caller's tone */
    int       drop_run;
    int       ec_mu;           /* echo canceller step now */
    int64_t   ec_best; uint32_t ec_block;
    uint32_t  trn1_min;           /* TRN1: 1280 symbols plus the round trip (the far echo of TRN is back only then) */
    int32_t   erle_db10;       /* echo attenuation reached in training, 0.1 dB (diagnostic) */
    unsigned  r2_rates;        /* what the caller offered, of our rates (cfg.rates) */
    int       rate;            /* rate index agreed (-1: none) */
    int       v32_only;        /* the far end's rate signal (R2 answering, R1 calling) had B4 or B8 clear,
                                  or we are V.32 (plain): V.32's rates and rate signals from then on */
    int       plain;           /* v32_set_v32: we are a V.32 modem */
    int       rx_e_seen;
    int       tx_ready, rx_ready;
    int       connected, bitrate;
    int       retrains;        /* retrains begun */
    int       carrier;         /* data mode: line signal present */
    int32_t   lost_run;        /* data mode: samples without it */
    /* call mode */
    uint32_t  t_rev1;          /* the answerer's AC-CA reversal at our input (pulse centre) */
    uint32_t  t_cc;            /* our AA-CC transition leaving (pulse centre) */
    uint32_t  t_rev2;          /* the CA-AC reversal at our input */
    int32_t   nt;              /* round trip as measured, samples (includes the answerer's 64 T) */
    int32_t   nt_max;          /* the longest of this call that led to data mode */
    int32_t   snt_len;         /* symbols of S for NT */
    linegone_t gone;           /* data mode: the line silent, whatever the canceller leaves */
    int64_t   pw_data;         /* data mode: received power (v32rx_t.pw_raw), slowly followed */
    uint16_t  r1_word, r2_word, r3_word;   /* rate signals received, sent, received */
    uint8_t   force_uncoded, failed_state;       /* wait in progress on entry to V32S_FAILED */
    uint8_t   rt_again, rt_asked;   /* retrains begun in the middle of this one: ours (a step of it
                                       failed), the far end's (its tone); 0 once data moves */
    uint8_t   rt_late;         /* calling: an AC that never stopped has been taken for a request */
    uint32_t  rt_time;         /* samples since the first of them began, data mode not back */
    /* rate renegotiation (8), either mode, either role (v32_rn.c) */
    int       rn;              /* one is under way (data mode until the far E's 24 T are over) */
    int       rn_init;         /* 1: we began it (8.1), 0: the far end did (8.2) */
    int       rn_why;          /* V32_WHY_FAR, or why we began it (V32_WHY_OURS, V32_WHY_RX_ERRORS) */
    int       rn_heard;        /* the far preamble has been heard: the receiver reads rate signals */
    int       rn_from;         /* the rate before it */
    uint32_t  rn_t0;           /* where it began (nsamp) */
    int       renegotiations;  /* begun by the far end */
    int       reneg_ours;      /* begun by us */
    int       reneg_deaf;      /* one of ours ended in a retrain (unanswered, never completed, or met
                                  by the far end's retrain): the policy is told can_reneg 0 (8 Note 3)
                                  until the far end begins one; v32_renegotiate is not refused */
    int       rn_failed;       /* the retrain under way is one a renegotiation of ours ended in
                                  (V32_PEV_RN_FAILED to tell; its why in rn_why) */
    uint16_t  r4_word, r5_word;   /* the initiator's rate signal, the responder's (both ends
                                     initiating: the far end's R4 is r5_word) */
    int       rn_rate;         /* the highest rate common to R4 and R5 (-1: none) */
    int32_t   mse_data;        /* the receiver's error in data mode before the preamble came */
    /* data mode's decisions (v32_rn.c), every 10 ms of data mode */
    v32_policy_fn policy;      /* v32_set_policy's; NULL: the supervisor's (sup32_rules on pol) */
    void     *policy_ctx;
    v32pol_t  pol;
    int       pol_div;         /* samples to the next 10 ms */
    uint32_t  data_ms;         /* data mode this call, ms (v32_meas.ms) */
    int32_t   mse_avg;         /* v32_meas.mse_avg (0: taken afresh at the next 10 ms) */
    int       pol_ev, pol_ev_from, pol_ev_far, pol_ev_why;   /* v32_meas.ev and the rest, still to be told */
    int       hold_quiet;      /* data mode: samples since the far preamble's tone (or AC) was last
                                  suspected, while the receiver holds its bits back */
    /* timing record for tests: symbols sent in each state the last time through */
    uint32_t  seg_len[V32S_NSTATES];
    int       rt_why;          /* the last retrain begun: V32_WHY_* below */
    supnote_t note;            /* the policy's last action (the supervisor's records) */
    uint32_t  slips_noted;     /* rx.slips when the last slip repair was noted */
} v32_t;

/* answer mode (6.2): AC first */
void    v32_init(v32_t *m, const v32_cfg *cfg);
/* call mode (6.1): AA first. Annex A: the owner may hold the output back
 * (send silence instead) while AA is sent; nothing else depends on it. */
void    v32_init_call(v32_t *m, const v32_cfg *cfg);
/* After v32_init or v32_init_call, before the first tick: be a V.32 modem,
 * not V.32bis: rates 4800 and 9600 of cfg.rates, V.32's rate signals
 * (v32_rate_word_v32) and no renegotiation. For tests: our other mode
 * against a V.32 far end, which no independent peer here plays */
void    v32_set_v32(v32_t *m);
/* Same setup window. Require only nonredundant V.32 at 9600. */
void    v32_set_uncoded(v32_t *m);
int16_t v32_tick(v32_t *m, int16_t rx);
/* data mode: start a retrain (7.2 answering, 7.1 calling). Returns 0, or -1
 * when not in data mode. */
int     v32_retrain(v32_t *m);
/* data mode (connected, no retrain or renegotiation under way): begin a
 * rate renegotiation (8.1) asking for `rate` (index) and the enabled rates
 * below it. The far end's R5 may hold the result lower (8 Note 1); no far
 * preamble within 1 s and the round trip, or no end to the exchange within
 * 3 s and the round trip, is a retrain (rt_why V32_WHY_OURS), after which
 * the policy is told can_reneg 0 until the far end begins one (this call is
 * not refused for that). Returns 0, or -1 when not in data mode, one is
 * already under way, the peer is V.32 (B4 or B8 clear in its rate signal),
 * or no enabled rate is at or below `rate`. */
int     v32_renegotiate(v32_t *m, int rate);
/* The receiver's error mse (v32rx_t.mse's units) as an SNR at the rate in
 * force, 0.1 dB, 0..600; and as a margin, 0.1 dB from mse up to where that
 * rate is given up (v32_meas.margin_db10's measure). Rate in force only:
 * -1 / 0 before one is */
int     v32_snr_db10(const v32_t *m, int32_t mse);
int     v32_margin_db10(const v32_t *m, int32_t mse);
/* the policy asked every 10 ms of data mode (see v32_meas); NULL: the
 * supervisor's again. Set at any time; the supervisor's state stays in
 * v32_t.pol */
void    v32_set_policy(v32_t *m, v32_policy_fn fn, void *ctx);
/* (0.9.0, #58) the receiver's slip watch on or off (v32_rx.c's slip_watch;
 * off from v32_init and v32_init_call): in data mode a sample dropped or
 * repeated on the way is repaired in place, each repair a decision note
 * (SUPR_V32_SLIP, SUPA_REPAIR). V90M_OPT_V32_SLIP_REPAIR */
void    v32_set_slip_repair(v32_t *m, int on);

/* ---------------- AA detector for the V.25 / V.8 answer sequence ----------------
 * A V.32 / V.32bis caller answers the 2100 Hz tone with AA, a steady 1800 Hz
 * tone (6.1; Annex A.2.2). Feed every received sample while the answer tone
 * is being sent (and only then: our own V.21 JM has a tone at 1850 Hz);
 * v32_aadet_tick returns 1 once 1800 Hz has been there at -43 dBm0 or more,
 * and 12 dB over what there is at 2400 Hz, for 100 ms (the 64 symbol
 * intervals of 6.2 are 27 ms; an answer tone leaves time to be surer). */
#define V32_AADET_RUN 800
typedef struct {
    uint32_t ph, ph2;
    int32_t  i1, q1, i2, q2;      /* 1800 Hz */
    int32_t  j1, r1, j2, r2;      /* 2400 Hz */
    int64_t  pw, pw2;
    int      run;
} v32_aadet_t;
void v32_aadet_init(v32_aadet_t *d);
int  v32_aadet_tick(v32_aadet_t *d, int16_t rx);

#endif
