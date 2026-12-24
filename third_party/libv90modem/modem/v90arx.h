/* V.90 analogue modem: the receiver of the PCM downstream (V.90 5, 8.4).
 *
 *   A/D samples, 8 kHz on our own clock, with the echo of what we send
 *   -> echo canceller (ec_t; our transmit samples are its reference)
 *   -> fractional interpolator on to the network's 8 kHz clock (the clock of
 *      the far codec, which is the digital modem's symbol clock)
 *   -> AGC (set once, from Sd)
 *   -> decision feedback equaliser: V90ARX_NF forward taps on the
 *      network-rate samples, V90ARX_NB feedback taps on the decided levels
 *   -> slicer: the nearest point of the constellation of the symbol's data
 *      frame interval (8.4.4: the first symbol of Sd is interval 0), giving
 *      the Ucode, its sign and the error.
 *
 * Training. The receiver watches for Sd (period 6, x(n) = -x(n-3)) and its
 * reversal into Sd-bar (8.4.4, 9.3.2.4); TRN1d follows Sd-bar's 48 symbols.
 * TRN1d is the codeword of Ucode UINFO with the signs of a GPC scrambler fed
 * with ones from the zero state (8.4.5), a known binary signal. From its
 * start an LMS estimate of the channel (V90ARX_NCH taps) runs for
 * V90ARX_EST0 symbols; the equaliser is then computed from it directly (the
 * MMSE decision feedback equaliser, by a fixed-point Cholesky solution)
 * rather than trained from scratch: LMS alone, on a line that passes little
 * below 200 Hz and above 3.7 kHz, needs seconds for what TRN1d gives in
 * 0.25 s. It refines on the rest of the known symbols (cfg.ntrain), then
 * decides by itself, on the two points of UINFO until it is given another
 * constellation. A caller that knows other symbols (DIL, TRN2d) can hand
 * them over through cfg.known.
 *
 * Tracking. The channel estimate goes on after training, decision directed
 * (its input is the symbol stream, white, so it follows every part of the
 * band equally fast), and the equaliser is computed from it again every
 * V90ARX_RECALC symbols (half or a quarter of that above 30 or 61 ppm), LMS
 * refining it in between. This matters at the band edge: our A/D samples
 * the line's 3.8 to 4.4 kHz content with a phase that drifts with the clock
 * offset, so what aliases there changes slowly, and the forward taps' LMS,
 * which sees little power there, does not keep up (about -48 dB instead of
 * -61 at 30 to 100 ppm, measured; an ideal 512-tap interpolator does no
 * better, so it is the aliasing and not the interpolator).
 *
 * Symbols whose error exceeds 4 sigma of what has been adapted on, and all
 * symbols of a slot whose error stands 9 dB above the best slot's, are left
 * out of the adaptation: a robbed bit or a pad moves points by a step, which
 * no linear equaliser can learn. The levels such impairments leave are for
 * the caller to measure (DIL) and give back in the constellation's levels.
 *
 * Timing. Sd repeats every 6 symbols of the network clock, so on our clock
 * its 1333 Hz line turns by -2 pi (offset) from one period to the next: the
 * clock offset is measured over Sd (each period against the one 16 before)
 * and set before TRN1d begins. From the equaliser's start a second order
 * loop steers the interpolator's step and a slow phase slew from how far
 * the channel estimate has moved since then (the phase of its DFT at 1 and
 * 2 kHz).
 *
 * Nothing here is specified by the Recommendation; it only fixes the
 * signals. Integer only, no allocation, no static state. The equaliser's
 * computation runs a step a symbol (v90arx_dsn_t) and takes little stack.
 */
#ifndef V90D_MODEM_V90ARX_H
#define V90D_MODEM_V90ARX_H
#include <stdint.h>
#include "ec.h"
#include "../v90/v90_scr.h"
#include "../v92/v92_rx.h"         /* v92_p6_t: the period-6 detector, for Sd */

#define V90ARX_NF    48         /* forward taps (6 ms) */
#define V90ARX_DFF   32         /* ... of which this many look ahead of the cursor */
#define V90ARX_NB    128        /* feedback taps (16 ms: the line's low frequency tail) */
#define V90ARX_NCH   128        /* channel estimate (16 ms) */
#define V90ARX_LEAD  16         /* tap of the estimate where a symbol sent "now" sits */
#define V90ARX_EST0  1700       /* estimator steps when the equaliser is first computed */
#define V90ARX_SDLAG 16         /* periods of Sd between the two ends of a phase step */
#define V90ARX_RECALC 2048      /* symbols between computations of the equaliser */
#define V90ARX_YF    4          /* fraction bits of the equaliser output (Table 1 units) */
#define V90ARX_NTRAIN 2000      /* default: TRN1d symbols taken as known (TRN1d is >= 2040) */

#define V90ARX_NT    (V90ARX_NF * (V90ARX_NF + 1) / 2)    /* the equaliser's R, packed lower triangle */
#define V90ARX_SLIP_HIST 1024   /* decisions kept for v90arx_slip (a power of two) */

/* states */
#define V90ARX_WAIT  0          /* looking for Sd and its reversal */
#define V90ARX_EST   1          /* channel estimate on TRN1d */
#define V90ARX_TRAIN 2          /* equaliser on known symbols */
#define V90ARX_DD    3          /* decision directed */
#define V90ARX_FAIL  4          /* no channel found */

/* A constellation for each data frame interval: the points' Ucodes and the
 * level each is expected to arrive at, ascending, in Table 1 units with
 * V90ARX_YF fraction bits, on the scale on which UINFO arrives at its own
 * Table 1 level (that is what training sets). v90arx_cons_mask() fills a
 * slot from a CP-style mask with Table 1's levels; a caller that has
 * measured the levels (DIL analysis: pads, robbed bits) writes lv[][]
 * itself, keeping the order. */
typedef struct {
    uint8_t n[6];
    uint8_t u[6][128];
    int32_t lv[6][128];
} v90arx_cons_t;

void v90arx_cons_mask(v90arx_cons_t *c, int alaw, int slot, const uint8_t mask[16]);

/* A known symbol: return 1 and the Ucode and sign (1 = positive) of symbol
 * m, or 0 if m is not known. Its level is taken from Table 1. */
typedef int (*v90arx_known_fn)(void *ctx, int32_t m, int *ucode, int *positive);
/* The same with the level it arrives at (Table 1 units, V90ARX_YF fraction
 * bits, signed): for known symbols whose level has been measured (a DIL
 * through a pad or a robbed bit). Asked before `known`. */
typedef int (*v90arx_known_lv_fn)(void *ctx, int32_t m, int *ucode, int *positive, int32_t *level);

typedef struct {
    int alaw;
    int uinfo;                  /* Ucode of TRN1d, from INFO1a */
    int ntrain;                 /* TRN1d symbols taken as known; 0: V90ARX_NTRAIN */
    v90arx_known_fn known;      /* optional: further known symbols */
    void *known_ctx;
    v90arx_known_lv_fn known_lv;    /* optional: ... with their levels (same ctx) */
} v90arx_cfg_t;

/* one decision */
typedef struct {
    int32_t m;                  /* symbol number, 0 = the first symbol of TRN1d */
    uint8_t slot;               /* data frame interval, m mod 6 */
    uint8_t ucode;              /* decided (or known) Ucode */
    uint8_t sign;               /* 1 = positive */
    uint8_t known;              /* 1: a training symbol, ucode and sign are the reference */
    int32_t y;                  /* equaliser output, Table 1 units, V90ARX_YF fraction bits */
    int32_t e;                  /* y less the level of the decision, the same units */
} v90arx_dec_t;

/* The equaliser's design under way (v90arx.c, dsn_start): one step a symbol */
typedef struct {
    int      step;              /* 0: none under way */
    int      a, hs, rs, col;    /* cursor in the window, scales, next Cholesky column */
    int32_t  hh[V90ARX_NCH];    /* the estimate it is designed from, >> hs */
    int32_t  G[V90ARX_NT];      /* R, then its Cholesky factor in place */
    int32_t  z[V90ARX_NF], fs[V90ARX_NF], fn[V90ARX_NF];   /* solutions; fn: the forward taps */
    uint64_t rc[V90ARX_NF];     /* reciprocals of G's diagonal */
    int64_t  c0[V90ARX_NF], ev[V90ARX_NF];  /* R's first column; what is added along each diagonal */
    int64_t  bias; uint64_t rb; /* the solution's gain on the symbol, its reciprocal */
} v90arx_dsn_t;

/* What the receiver has learnt, as it stood (v90arx_slip, a report that
 * came late: decisions out of step were adapted on since) */
typedef struct {
    int32_t  f[V90ARX_NF], b[V90ARX_NB], h[V90ARX_NCH];
    uint64_t mse_slot[6], mse;
    int64_t  gmse;
    int      valid;
} v90arx_snap_t;

typedef struct {
    v90arx_cfg_t cfg;
    int state;
    /* echo canceller, on our own clock */
    ec_t ec; int ec_mu;
    int16_t eout;               /* the last sample out of the canceller */
    /* interpolator: input ring, time to the next output (Q32 input samples) */
    int16_t ring[64]; int rpos;
    int64_t tnext;
    int64_t step;               /* input samples per output, Q32: the clock ratio */
    int64_t slew;               /* phase correction per output, Q32 */
    int32_t gain;               /* AGC, Q12 */
    uint32_t n;                 /* network-rate samples made (modem/clock.h) */
    /* Sd */
    v92_p6_t sd;
    int64_t sd_pow; int32_t sd_cnt;         /* (sd_cnt and sd_np saturate) */
    int32_t sd_br, sd_bi; int sd_i, sd_np;  /* Sd's 1333 Hz line in the period being summed */
    int32_t sd_x[V90ARX_SDLAG + 3][2];      /* ... in the last periods */
    int64_t sd_yr, sd_yi;       /* sum of the line times its conjugate SDLAG periods before */
    uint32_t n0;                /* network sample at which TRN1d's first symbol is expected */
    int32_t level;              /* RMS of Sd at the A/D, A/D units */
    /* training reference, channel estimate */
    v90_scr_t scr; int32_t mref; int16_t L;
    /* (0.9.0, #29) the hunt for Rd (v90arx_hunt; its storage the owner's,
     * hs; these three and hs in what was padding: on ARM every other field
     * where it was, the size the same) */
    int16_t hunt_on;            /* 1: it runs (and holds the adaptation) */
    int16_t hunt_got;           /* 1 or 2: found, Rd + + + - - - or - - - + + + (0: not yet) */
    int16_t tail_on;            /* the slip watch or the hunt: the equaliser's one test (sw_on | hunt_on) */
    uint64_t l_rcp;             /* floor((2^64 - 1) / L), for divisions by L */
    uint64_t ll_rcp;            /* ... / L^2: the estimate's step while the symbols are known */
    int16_t ls[6];              /* UINFO's level by interval on TRN1d (L, or what ls_set found) */
    int64_t ls_num[6], ls_den[6];
    int16_t sb[256];            /* symbol levels (Table 1 units) by m & 255: reference or decided */
    int16_t qb[256];            /* equaliser input by k & 255 (k = n - n0) */
    int32_t h[V90ARX_NCH];      /* channel estimate, Q16, input units per symbol of level L */
    int32_t href[V90ARX_NCH];   /* ... when the equaliser was first computed: the timing reference */
    int32_t nest;               /* estimator steps (saturates) */
    int64_t res;                /* smoothed squared residual of the estimate, input units^2 */
    int16_t cpk;                /* cursor: the estimate's largest tap */
    /* the host's slip (v90arx_slip; 0.9.0): what is still to do of it */
    int16_t slip_skip;          /* our samples still to leave out (an insertion) */
    int16_t slip_owed;          /* zero samples still to put in (a drop): v90arx_owed() */
    int16_t ec_move;            /* samples the owner moves its canceller's reference later by (the
                                   echo shifted with the stream: v90arx_slip), then zeroes */
    int16_t slip_cnt;           /* decisions counted in the confirmation window */
    int16_t slip_hold;          /* decisions left to hold the adaptation for; 0: none under way */
    int64_t hnext;              /* the estimate's next sum but its newest tap, formed by its last step ... */
    int32_t hnext_m0;           /* ... for the step on m0 = hnext_m0; -1: none (code that writes
                                   h or sb[] from outside sets it to -1) */
    /* equaliser */
    int16_t x[2 * V90ARX_NF]; int xpos;    /* forward line, newest first, doubled */
    int16_t d[2 * V90ARX_NB]; int dpos;    /* decided levels, newest first, doubled */
    /* the output each of the last V90ARX_SLIP_HIST decisions was made from
     * (y; newest at neq), V90ARX_HY_FILL where held as fill: v90arx_slip
     * decides them again under other symbol numbers (the level fed back is
     * the output's on its interval, so it is not kept) */
    int32_t hy[V90ARX_SLIP_HIST];
    int32_t f[V90ARX_NF];       /* Q20, to an output in Table 1 units Q YF */
    int32_t b[V90ARX_NB];       /* Q16 */
    int64_t fnext, bnext;       /* the next symbol's sums but their newest taps, formed by the last LMS step ... */
    int32_t eqnext_m;           /* ... for symbol eqnext_m; -1: none (code that writes f, b,
                                   x or d from outside sets it to -1) */
    uint32_t neq;               /* symbols equalised */
    int64_t pq, pd;             /* smoothed input and decision power, Q8 */
    int32_t kf, kb;             /* normalised steps, recomputed every 64 symbols */
    int     shf, shb;
    int     hold;               /* 1: no adaptation */
    struct v90arx_hunt_s *hs;   /* (#29) the hunt's storage (v90arx_hunt), the owner's */
    uint64_t mse;               /* smoothed e^2, Table 1 units^2 Q8 */
    uint64_t mse_slot[6];       /* ... by data frame interval */
    int64_t gmse;               /* ... of the symbols adapted on (the gate) */
    /* timing */
    int32_t tblk;               /* symbols into the timing block */
    int32_t delta;              /* last measured shift, Q16 samples */
    /* constellations: active, and one waiting for its first symbol */
    v90arx_cons_t cons, next; int32_t next_m; int have_next;
    int deaf;                   /* 1: Sd is not looked for (v90arx_deaf) */
    int clk_set;                /* 1: the clock was given (v90arx_clock) */
    int edge;                   /* 1: the band edge's image in the design (v90arx_edge) */
    int thold;                  /* 1: the timing loop stands (v90arx_timing_hold) */
    int redo;                   /* 1: compute the equaliser at the next symbol adapted on */
    v90arx_dsn_t dsn;           /* the equaliser's design under way */
    int dsn_ran;                /* 1: a step of it ran in the last v90arx_tick() */
    /* the decisions of the last tick */
    v90arx_dec_t out[2]; int nout;
    /* the fill watch (v90arx_fill_watch; 0.8.0): a packet bearer's fill in
     * a hole, zero or comfort noise, held as nothing to learn from */
    int64_t dlev;               /* the data's level: input power per sample, Q8 (as pq), a slow
                                   average over what was not fill */
    int64_t fpow;               /* the input's power over its last V90ARX_FILL_WIN samples */
    int16_t fill_on;            /* 1: the watch runs (data mode) */
    int16_t fill_left;          /* samples of hold left: the fill is in the equaliser's span or
                                   its decisions in the feedback line */
    int16_t fill_len;           /* samples the fill has lasted (saturates at V90ARX_FILL_MAX + 1) */
    int16_t fill_seen;          /* a symbol held for fill since v90arx_fill_take */
    int16_t fill_k;             /* a window is low under the data's level / fill_k: V90ARX_FILL_K,
                                   V90ARX_FILL_K_HOST in a host's gap, 0 none */
    int16_t fill_k_auto;        /* fill_k outside a host's gap (v90arx_fill_auto) */
    int16_t slip_net;           /* the slip's shift not yet confirmed, samples (+ left out, - put in) */
    int16_t slip_bad;           /* decisions far off their point in its confirmation window */
    int16_t slip_ndec;          /* decisions since the hold began (saturates at V90ARX_SLIP_HIST) */
    int16_t slip_tokens;        /* reports the budget still takes (V90ARX_SLIP_TOKENS) */
    uint32_t slip_t0;           /* network sample (n) the budget's refill counts from */
    v90arx_snap_t snap[2];      /* every V90ARX_SLIP_SNAP decisions adapted on: the last, the one
                                   before (v90arx_slip: a report that came late) */
    uint64_t fill_hist;         /* the low flag of the last 64 samples, newest in bit 0 */
    /* the slip watch (v90arx_slip_watch; 0.9.0, #61) */
    int16_t  sw_on;             /* 1: it runs */
    int16_t  sw_self;           /* 1: the hold under way is its own repair (its undo moves no canceller) */
    int16_t  sw_n, sw_far;      /* decisions since a run's first far one (0: no run), far ones of them */
    int16_t  sw_win;            /* the decisions its repair made again, before the hold (for an undo) */
    int16_t  sw_c;              /* a repair (or its undo) not yet taken by the owner: numbers moved by */
    int16_t  sw_cnt;            /* ... decisions made again under the new numbers, */
    int16_t  sw_at;             /* ... after this tick's first sw_at decisions (out[]) */
    int32_t  sw_m0;             /* ... the oldest of them, its number before */
    uint32_t sw_first;          /* neq of the run's first far decision */
    int64_t  sw_g;              /* the gate (gmse) as it stood then */
    int64_t  sw_g0;             /* gmse before this decision adapted it (sw_watch) */
    int64_t  sw_gref;           /* the gate's floor outside runs: down at once, up over some 8192
                                   decisions (0: none yet; sw_watch) */
    uint32_t sw_repairs, sw_undone;     /* this call (tests) */
    int32_t  kl[V90ARX_SLIP_HIST];      /* the level symbol number m was known at (Q YF) by m & (HIST
                                           - 1); V90ARX_KL_DECIDED, or V90ARX_KL_UNSEEN for a number
                                           not given to a symbol since the watch began */
} v90arx_t;

/* The fill watch (0.8.0). In data mode the downstream is never silent: the
 * lowest V.90 data level is some -20 dBm0 at the codec, and no sample run
 * of V90ARX_FILL_WIN of a live downstream (small Ucodes, shaping, a robbed
 * bit, a 6 dB pad) comes 18 dB under its average (test_v90arx_robust,
 * fill_never_on_data). What does is a packet bearer's fill in a hole: zero,
 * or comfort noise at about -50 dBm0. That is held as a hole of zeros
 * always was: no adaptation of the equaliser, the estimate or the timing
 * loop, no error counted, until the fill has left the equaliser's span and
 * its decisions the feedback line (V90ARX_FILL_TAIL). A fill longer than
 * V90ARX_FILL_MAX is no hole but a lost line: the watch lets go, and the
 * owner's watches act as before. A packet loss concealment that repeats
 * the last packet is not fill by its power: a real shift of the signal,
 * for the owner's watches and retrain. */
#define V90ARX_FILL_WIN  16     /* samples of the window (newest first: the cursor is V90ARX_DFF behind) */
#define V90ARX_FILL_TAIL (V90ARX_DFF + V90ARX_NB)  /* samples held after the last low one */
#define V90ARX_FILL_MAX  4000   /* 500 ms */
/* the decided symbol is fill when a window that ended V90ARX_FILL_LAG to
 * V90ARX_FILL_LAG + 16 samples before the newest was all low (measured:
 * the window of lags 15..31 holds a fill on the 2 km line in every case,
 * one sample later or earlier at the fill's start does not: a data
 * symbol taken for fill, or a fill symbol for data, starts the feedback
 * line running away, test_v90arx_robust fill_short) */
#define V90ARX_FILL_LAG  15
#define V90ARX_FILL_MASK 0x1FFFFu
/* a window is low when its power per sample is under the data's level by
 * the factor fill_k: 64, 18 dB, alone; 32, 15 dB, where the host
 * says it played fill (v90m_line_gap). No window of a live downstream fell
 * more than 11 dB under the data's level (fill_never_on_data), so a host
 * that names live data as fill moves nothing; the window's timing (the
 * fill's start, V90ARX_FILL_LAG) stays the power's alone */
#define V90ARX_FILL_K      64
#define V90ARX_FILL_K_HOST 32
void v90arx_fill_watch(v90arx_t *r, int on);
/* the host's fill (1) from this sample on, or no more (0): the windows
 * taken as low from V90ARX_FILL_K_HOST's level */
void v90arx_fill_host(v90arx_t *r, int on);
/* tests: the watch's own finding on (1, the default) or off (0: only a
 * host's fill is held) */
void v90arx_fill_auto(v90arx_t *r, int on);
/* 1 while the symbols decided now are held for fill */
static inline int v90arx_fill(const v90arx_t *r)
{
    return r->fill_on && r->fill_left > 0 && r->fill_len <= V90ARX_FILL_MAX;
}
/* 1 if a symbol was held for fill since the last call; clears it */
static inline int v90arx_fill_take(v90arx_t *r) { int s = r->fill_seen; r->fill_seen = 0; return s; }

/* The host's slip (0.9.0, line E11). In V.90 the downstream's symbol clock
 * is the sample clock: a sample inserted into or dropped from the stream
 * moves every symbol after it by one, and the data frame (6 symbols) and
 * the decoder with it. The host knows where and by how much (its jitter
 * buffer did it: v90m_line_slip), so the receiver moves back in step there.
 * Only a symbol's data frame interval (m mod 6) matters to the receiver and
 * the decoder (the constellation, the mapping frame).
 *
 * At the slip's place in our count (late 0, or up to V90ARX_SLIP_LATE
 * samples after it: no decision made out of step yet), the stream is put
 * back ahead of the interpolator, where it was moved:
 *   delta > 0 (delta samples inserted, the stream later): the next delta of
 *     our samples are left out, as if they had never come (the canceller
 *     still takes them, its reference moved by as many: below);
 *   delta < 0 (-delta samples dropped, the stream earlier): zero samples
 *     are put in where they were, -delta of them for a drop up to
 *     V90ARX_SLIP_HOLE, for a longer one only -delta mod 6 (the samples
 *     before it are out of the feedback line's reach either way), which the
 *     owner takes by v90arx_owed() before its next sample; the symbols of
 *     the zeros are decided on them (their bits lost).
 * The owner moves its canceller's reference by ec_move (the whole delta),
 * its own history with it (ec_reline): the echo reaches us through the
 * host's buffer as the rest does.
 * late: samples since the slip when the report comes after it. Past
 * V90ARX_SLIP_LATE some decisions were made out of step (each sliced on
 * another interval's constellation, and fed back) and adapted on: what was
 * learnt goes back to the older snapshot (snap[1], snap[0] too: before
 * the slip for a report up to V90ARX_SLIP_SNAP late), the symbol numbers
 * move instead of the stream (n0: by the shift with the same interval
 * nearest to none),
 * and the decisions since are made again under their true numbers from
 * the outputs they were decided from (hy[]: at most V90ARX_SLIP_HIST
 * - V90ARX_NB of them). An insertion still under way moves the numbers by
 * what has come of it and leaves the rest out at its place.
 *
 * From there, V90ARX_SLIP_SPAN decisions (and a drop's zeros): no
 * adaptation (the equaliser, the feedback filter, the estimate and the
 * timing loop have the hole or the seam in their spans, and the
 * confirmation's decisions may be wrong), no error counted (as for fill:
 * v90arx_fill_take), the timing loop's phase correction stopped. Over the
 * last V90ARX_SLIP_CHECK of them (the seam out of both lines by then),
 * those not held as fill, the decisions far off their point (over 4
 * sigma of the error adapted on before) are counted: more than one in
 * V90ARX_SLIP_BAD of at least half the window, and the shift was wrong (a report
 * of a slip that did not happen, or not of that size): it is undone by
 * the numbers, the decisions of the hold made again, held as long, not
 * checked again. A shift of a multiple of 6 moves no interval: it cannot
 * be checked, and stands. Our transmitter (V.92's PCM upstream, on this
 * receiver's clock: pcmtx) takes nothing of it: the network clock (step)
 * has not moved, and the loop's phase correction stands while it is held.
 * A slip reported while one is under way adds to it.
 *
 * A host whose reports are wrong cannot cost more than a few of them: a
 * budget of V90ARX_SLIP_TOKENS reports, one back every V90ARX_SLIP_REFILL
 * network samples and one back for each shift the confirmation could see
 * (not a multiple of 6) and kept. Returns 0, or -1 (nothing done) outside
 * decision directed operation, with the budget spent, or when the shift
 * not yet confirmed would pass V90ARX_SLIP_MAX samples. */
#define V90ARX_SLIP_MAX    960      /* samples: two of the host's largest (V90M_LINE_SLIP_MAX) */
#define V90ARX_SLIP_CHECK  192      /* decisions of the confirmation (32 data frames) */
#define V90ARX_SLIP_BAD    8        /* ... wrong when more than 1 / this of them are far off */
#define V90ARX_SLIP_SPAN   (V90ARX_SLIP_LATE + V90ARX_NF + V90ARX_NB + V90ARX_SLIP_CHECK)  /* decisions held: the
                                       seam to the decision point, out of both lines, then the check */
#define V90ARX_SLIP_LATE   64       /* samples from a slip to the first decision out of step (the
                                       interpolator's delay and the cursor's, V90ARX_DFF) */
#define V90ARX_SLIP_SNAP   512      /* decisions between snapshots (snap[]; a power of two) */
#define V90ARX_SLIP_HOLE   (V90ARX_NB + V90ARX_DFF)  /* a drop of up to this many: as many zeros; of more: mod 6 */
#define V90ARX_SLIP_TOKENS 4        /* the reports' budget */
#define V90ARX_SLIP_REFILL 40000    /* ... one back every 5 s */
#define V90ARX_HY_FILL     INT32_MIN    /* hy[]: a decision held as fill */
int  v90arx_slip(v90arx_t *r, int delta, int32_t late);

/* The slip watch (0.9.0, #61; off unless the owner turns it on: the
 * caller's V90M_OPT_V90_SLIP_REPAIR). A sample dropped or repeated on the
 * way with no host to report it (a jitter buffer between clocks that run
 * apart: one every 1.25 s at 100 ppm, every 6.25 s at 20) moves every
 * symbol after it into the next or the last data frame interval: each is
 * sliced on another interval's constellation, or compared with another
 * symbol's known level (the DIL), and the decisions fed back run the
 * equaliser away within some 20 ms (measured: the error 10 dB up 10 ms
 * after, 40 dB up 20 ms after; the owner's watch retrains 250 ms later,
 * and in Phase 3 or 4 the start-up fails). The waveform itself is whole
 * (the codec's clock has not moved), so the timing loop sees nothing.
 *
 * In decision directed operation, outside a hold or a fill (one still in
 * the equaliser's span included): a decision far off its point (beyond
 * 4 sigma of the error adapted on) begins a run, unless that gate stands
 * 12 dB over its floor (the equaliser already going: a late packet's
 * hole, a burst; a slip's run starts within 7 dB of it, measured);
 * V90ARX_SW_LOOK decisions on, V90ARX_SW_MIN or more of them far off (the
 * gate as it stood at the run's start) bring a search. A run may begin
 * before the slip (a far decision of noise just ahead of it), so the
 * search tries each split of the run, at every far decision from the
 * newest back to the V90ARX_SW_MIN-th: the older part as numbered, the
 * newer part under a shift of the numbers with another interval, +1 and
 * -1 first, then +2, -2 and 3 only where neither of those fits (a
 * constellation alike in two intervals lets a wider shift fit as well).
 * Each shift decides its part again as the late report does (v90arx_slip:
 * each from its output, corrected by what the ones before it that change
 * fed back), a known symbol at the known level of its new number (kl[];
 * a number no symbol has had keeps it as it was). A split fits when its
 * decisions come out far off at most one in 8 and fewer than a quarter of
 * the run's, or, every decision of the newer part a known symbol (the
 * DIL's), when their squared error is under a sixteenth of the run's
 * as numbered (a known symbol is adapted on even far off, which lets the
 * gate grow, so a shifted run can stay beyond it while its error falls
 * by 20 dB; a decided run going away comes out nearer under almost any
 * numbering, the reason for known symbols only); the fit with the least
 * error is a slip found:
 * what was learnt goes back to the older snapshot, the numbers move from
 * the split on and the newer part is decided again, as for a host's report
 * of the same slip that late, and the hold and its confirmation follow
 * (undone, the numbers back, when the decisions after it are far off: for
 * a known symbol, off by more than an eighth of its level). None fits:
 * nothing is done (a noise burst, a hit, a level step: the owner's
 * watches as before). A run of far decisions that no shift explains
 * stands, it is not chased.
 *
 * Jd and Jd' have the same point in every interval, so a slip there shows
 * no error: the owner checks the DIL's first number, which falls on a
 * data frame boundary (m mod 6 = 0), and moves the numbers by what it is
 * off (v90arx_renumber) before the DIL's levels are counted.
 *
 * The canceller does not move with it: the slip was somewhere ahead of the
 * line (in the network's buffer: the echo of what we send, our own
 * line's, does not pass it), unlike a host's report of its own buffer.
 * The owner takes each repair (v90arx_slip_found) to put right what it
 * counted on the numbers (the DIL's levels) and to note the decision. */
#define V90ARX_SW_LOOK     24       /* decisions from a run's first far one to its judgement */
#define V90ARX_SW_MIN      6        /* ... far ones among them (the first too) for a search */
#define V90ARX_KL_DECIDED  INT32_MIN        /* kl[]: the symbol was decided, not known */
#define V90ARX_KL_UNSEEN   (INT32_MIN + 1)  /* ... no symbol had that number */
void v90arx_slip_watch(v90arx_t *r, int on);
/* A repair of the watch's (or its undo) since the last call: the shift
 * the numbers moved by (slip_mod6: -3 .. 2), with *m0 the oldest
 * decision made again under its number before, *n how many there were
 * (m0 .. m0 + n - 1, all of them given in out[] by now), *at how many of
 * this tick's out[] came before it (the owner puts its counts right
 * before it takes the next); 0 when none. Takes it. */
int  v90arx_slip_found(v90arx_t *r, int32_t *m0, int *n, int *at);
/* The owner found the numbers out of step by -c (a data frame boundary of
 * the digital modem's at a symbol number not a multiple of 6, where every
 * interval looked alike to the receiver: TRN1d's decision directed end and
 * Jd, before the DIL): they move by c (mod 6), the newest 256 decisions
 * with them, and the error kept by interval goes to its interval (0.9.0,
 * #61). Nothing learnt is undone: in such a stretch the decisions are the
 * same in every interval */
void v90arx_renumber(v90arx_t *r, int c);
/* A drop's zeros still owed, one a call, before the next sample: the
 * decisions made (0..2, in r->out[] as v90arx_tick's), or -1 when none is
 * owed. */
int  v90arx_owed(v90arx_t *r);

void v90arx_init(v90arx_t *r, const v90arx_cfg_t *cfg);

/* One A/D sample rx, and what we send at the same tick (the echo canceller's
 * reference). Returns the number of decisions made (0..2), in r->out[]. */
int  v90arx_tick(v90arx_t *r, int16_t rx, int16_t tx);

/* Echo canceller step: 2^-mu_shift (0 fastest, while the downstream is
 * silent), negative to freeze. Initially frozen. */
void v90arx_ec(v90arx_t *r, int mu_shift);

/* The constellation that applies from symbol m on (the active one until then). */
void v90arx_set_cons(v90arx_t *r, const v90arx_cons_t *c, int32_t m);

/* Symbol numbers (m, and the sample number k = n - n0 it is counted on) are
 * int32_t: a call of 2^31 symbols (74.6 hours) would take them past
 * INT32_MAX. Once k reaches CLK_REBASE_AT (modem/clock.h) in data mode, the
 * owner calls v90arx_rebase(): every symbol number from then on is
 * CLK_REBASE less, and m % 6 and m & 255 are what they were. The owner
 * moves its own symbol numbers back with clk_back(). */
void v90arx_rebase(v90arx_t *r);

/* Before Sd: the clock offset as known from elsewhere (1/256 ppm, as
 * v90arx_ppm_q8). A V.92 analogue modem's transmitter runs on this clock
 * from its first symbol. Sd's own measurement (a few hundred symbols, off by
 * up to 1.6 ppm on the test lines) then replaces it only when the two
 * differ by more than 5 ppm; the timing loop goes on from there. */
void v90arx_clock(v90arx_t *r, int32_t ppm_q8);

/* While waiting for Sd: stop looking for it (1), or look again from scratch
 * (0). For a V.92 analogue modem, whose own Ru (+ + + - - -) has Sd's
 * period: its echo, before the canceller has learnt, is no Sd. */
void v90arx_deaf(v90arx_t *r, int on);

/* From now on (the equaliser is computed again at once): the band edge (3.8 to 4
 * kHz), where what folds from above 4 kHz turns with the clock offset, is
 * taken as interference (1), not as channel (0, the default). A caller sets
 * it once what it measures with the plain equaliser (the DIL's levels) is
 * done: it trades a little SNR on most lines for an equaliser that does not
 * amplify a band that will not stay as it was estimated (v90arx.c). */
void v90arx_edge(v90arx_t *r, int on);

/* Hold (1) or release (0) the timing loop alone: the step stays, no phase
 * correction; the equaliser and the estimate go on. */
void v90arx_timing_hold(v90arx_t *r, int on);

/* Freeze (1) or release (0) all adaptation: equaliser, estimate, timing.
 * (A release waits while the hunt for Rd runs: v90arx_hunt.) */
void v90arx_hold(v90arx_t *r, int on);

/* The hunt's storage (v90arx_hunt): the owner's, kept out of v90arx_t
 * (whose fields the equaliser reaches every symbol) */
typedef struct v90arx_hunt_s {
    int16_t  f0;                /* m % 6 of a data frame's first symbol */
    int16_t  run;               /* symbols in a row that one polarity has fitted */
    int16_t  hd[2][2 * V90ARX_NB];  /* Rd's levels under each polarity, as d[] (doubled, at dpos) */
    int64_t  hen[2];            /* ... the squared error each leaves, smoothed (Q YF squared) */
    int64_t  e2;                /* ... the best one's, summed over the run */
} v90arx_hunt_t;

/* The hunt for Rd (0.9.0, #29; the owner's click renegotiation): a lost
 * receiver (one impulse on a line whose low frequency tail sits in the
 * decision feedback) keeps its taps but feeds back its own wrong decisions,
 * and decides the digital modem's Rd as wrongly as its data. Rd is known
 * but for its polarity: in every interval the largest point of the
 * constellation in use, + + + - - - from the data frame's first symbol
 * (f0 = its m % 6), or the inverse. On (1), all adaptation is held and two
 * more feedback lines carry those levels under each polarity beside d[];
 * the output under each (the forward taps' sum less its line's) is
 * compared with its own level. Once one leaves a squared error under 1/64
 * of the largest point's and a sixteenth of the other's, 12 symbols in a
 * row, its line becomes d[] (and the estimate's symbols): the decisions
 * are Rd's from then on, the error (mse, mse_slot) the mean of that run,
 * the hold ends (hunt_got 1 or 2). hs: the storage, the owner's, used
 * until the hunt ends. Off (0; hs not used): ends a hunt under way and
 * its hold. Not found, it runs until the owner ends it. */
void v90arx_hunt(v90arx_t *r, int on, int f0, v90arx_hunt_t *hs);

/* Clock offset of our A/D from the network, as measured, in 1/256 ppm. */
int32_t v90arx_ppm_q8(const v90arx_t *r);
/* Smoothed squared error, Table 1 units squared, Q8 (all slots, or one). */
static inline uint64_t v90arx_mse(const v90arx_t *r) { return r->mse; }
static inline uint64_t v90arx_mse_slot(const v90arx_t *r, int s) { return r->mse_slot[s]; }
/* the gate the slip watch judges by (gmse; in a run, as it stood at its
 * start: the decisions out of step drive gmse up), Q YF squared */
static inline int64_t v90arx_sw_gate(const v90arx_t *r) { return r->sw_n ? r->sw_g : r->gmse; }

#endif
