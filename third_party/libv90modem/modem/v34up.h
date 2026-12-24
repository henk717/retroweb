/* The V.34 upstream receiver the digital-side modems share (p34d, v34dx,
 * x2d, k56d): the far transmitter's PP and TRN as a known
 * reference, 4- and 16-point decisions for its sequences, and V.34 data
 * mode with its watches on the line. What to do about what it reports
 * (retrain, a lower rate, cleardown, the S of a renegotiation) is the
 * modem's own.
 *
 * Per symbol: v34up_tick on each sample, then on a symbol one of
 * v34up_known, v34up_dec4, v34up_dec16, v34up_data (or qamrx_update with
 * no flags, to keep the grid running). k56d's data mode, which keeps the
 * points of B1 and may decode them again (v34up_retry, v34up_replay_sym),
 * makes its own steps of v34up_data and ends each symbol with
 * v34up_watch. */
#ifndef V90D_MODEM_V34UP_H
#define V90D_MODEM_V34UP_H
#include <stdint.h>
#include "qamrx.h"
#include "probe.h"
#include "ec.h"
#include "ecdly.h"
#include "v34train.h"
#include "fixdiv.h"
#include "../v34/v34.h"

/* is the line still good enough for the rate? (rx.mse in data mode is the
 * error power over the mean signal power, Q16) */
#define V34UP_SNR0_DB10  90     /* the rule of TRN: 9 dB + 3 dB per bit per symbol ... */
#define V34UP_SLACK_DB10 45     /* ... is missed by this much. The rule keeps about 3 dB in
                                   hand, and in data mode the error is some dB above what
                                   TRN promised (our own louder signal's echo through the
                                   codec): a rate that works must not be given up. */
#define V34UP_BAD_SYMS   3200   /* for about a second, net of the symbols under the limit (q_slow) */
#define V34UP_MEAN_SYMS  1024   /* the error's mean for rate_down (mse_m): a first-order average
                                   of this many symbols, about 0.6 s of them weighed (0.8.0 F20) */
#define V34UP_DEAD_MSE   (65536 / 8)    /* -9 dB: nothing is being received */
#define V34UP_LOSS_MS    2500   /* so long without signal ends it. 1600 symbols (467 ms at
                                   3429) until 0.9.9: a bearer's stall is longer now and then,
                                   and calls ended on audio that came back */
#define V34UP_SURE_QBAD  64    /* QRX_SURE off after this many symbols in a row over the limit */
#define V34UP_NO_HOLE    0x3fffffff     /* since_hole: none seen */
#define V34UP_RUN_GOOD   16     /* symbols in a row under the limit that end a run (v34up_t.run):
                                   a receiver out of step decides one right now and then, a line
                                   whose burst has passed decides them all */

/* what the receiver's error says of the line, in dB x 10 */
static inline int32_t v34up_snr_db10(int32_t mse)
{
    return probe_db10(65536, mse > 0 ? mse : 1);
}

/* the rate a 4-point signal at snr_db10 supports, in 2400 bit/s units:
 * V34UP_SNR0_DB10 is the zero, and each 3 dB above it one more bit per
 * symbol. One rule for Phase 4, rate_down and the renegotiation ceilings
 * (ANS-R1); the integer order is the former copies' */
static inline int v34up_rate_n(int32_t snr_db10, int sym_rate)
{
    int32_t b10 = (snr_db10 - V34UP_SNR0_DB10) * 10 / 30;     /* bits per symbol x 10 */
    return (int)(((int64_t)sym_rate * b10) / 10) / 2400;
}

typedef struct {
    /* (in an order that leaves no padding) */
    qamrx_t      rx;
    v34_tdem_t   tdem;          /* the sequences' descrambler and differential decoder */
    v34trn_t     ref;           /* TRN reference (the owner picks its scrambler) */
    int32_t      quiet;         /* symbols without signal in data mode */
    int64_t      zpw;           /* smoothed |z|^2 */
    int64_t      mse_m;         /* watch_slow: rx.mse's mean over V34UP_MEAN_SYMS, 8 more
                                   fractional bits; 0: none yet. Kept from one data mode to the
                                   next of the same start-up: a renegotiation's B1 that fails
                                   is judged by the line before it */
    int32_t      q_slow;        /* watch_slow: symbols above mse_limit less those under it, not
                                   below 0 (0.8.0 F20: the watch once began again on any one
                                   symbol under the limit, and a line a dB short of the rate,
                                   whose error swings by more, was never given up) */
    int32_t      q_dead, q_bad; /* symbols in a row above -9 dB; above mse_limit */
    int32_t      run;           /* watch_slow: a run of symbols above mse_limit that
                                   V34UP_RUN_GOOD in a row under it end (0.8.0 follow-up: a
                                   slip's run goes on until a resync, a burst's ends by itself) */
    int32_t      run_good;      /* ... the symbols in a row under it, while run */
    int32_t      since_hole;    /* data mode: symbols since the signal was last gone (zpw 9 dB
                                   under the reference: a bearer's fill, a late or lost packet
                                   played as silence or comfort noise; 0.8.0 follow-up) */
    int32_t      hole_len;      /* ... the symbols that hole lasted (as zpw saw it) */
    int32_t      mse_limit;     /* receiver error above which the rate is too high */
    int32_t      gain;          /* data mode: v34_gain_q14 of the constellation */
    v34_params_t par;
    int          rx_ready;      /* B1 passed: what is decoded is data */
    v34_rx_t     vrx;
} v34up_t;

/* what v34up_data saw */
enum {
    V34UP_NONE,
    V34UP_B1_BAD,   /* B1 complete and not passed (v34up_b1_ok): more than one bit in 8 wrong */
    V34UP_DEAD,     /* nothing received for V34UP_BAD_SYMS (watch_dead) */
    V34UP_SLOW,     /* the error above mse_limit for V34UP_BAD_SYMS more symbols than under
                       it (watch_slow) */
    V34UP_LOST,     /* no signal for V34UP_LOSS_MS */
    V34UP_FRAMES    /* the decoder out of step with the far encoder's frames
                       (v34_rx_frames_lost: the stream moved by whole symbols);
                       with watch_dead, once B1 has passed, after the others */
};

static inline int16_t clip16(int32_t v) { return (int16_t)(v > 32767 ? 32767 : v < -32768 ? -32768 : v); }

/* 16 bits, the first the least significant (J, J') */
static inline uint16_t word16(const uint8_t *b)
{
    uint16_t w = 0; int i;
    for (i = 0; i < 16; i++) w |= (uint16_t)(b[i] << i);
    return w;
}

/* One received sample (after the echo canceller): 1 when a symbol is ready
 * in rx.zr / rx.zi. In data mode (data != 0) a click is blanked
 * (qamrx_blank); the S and tone detectors are given x as it is. */
static inline int v34up_tick(v34up_t *u, int16_t x, int data)
{
    qamrx_t *r = &u->rx;
    if (!qamrx_tick(r, data ? qamrx_blank(r, x) : x)) return 0;
    u->zpw += (((int64_t)r->zr * r->zr + (int64_t)r->zi * r->zi) - u->zpw) / 16;
    return 1;
}

/* rate_down's measure of the line (0.8.0 F20): the error's mean over the
 * last V34UP_MEAN_SYMS or so (mse_m), not one 64-symbol reading of it
 * (rx.mse, +-1.5 dB, which made the rate after a drop a coin toss between
 * two bands); rx.mse until data mode has a mean */
static inline int32_t v34up_mse_mean(const v34up_t *u)
{
    return u->mse_m <= 0 ? u->rx.mse : (int32_t)(u->mse_m >> 8);
}

/* B1 is complete in the decoder and not yet decided */
static inline int v34up_b1_in(const v34up_t *u)
{
    return !u->rx_ready && u->vrx.b1_bits >= u->par.map.N;
}

/* B1, once in (v34up_b1_in), passes: the whole data frame at most one bit
 * in eight wrong (as up to 0.8.15); or the frames before some mapping-frame
 * boundary from half the frame on (v34_rx_t.b1_ok), with the error at B1's
 * end within the rate's limit (mse_limit, the error watch's): the line
 * clean, so the bits after that boundary are the sender's data, not the
 * line's errors. A B1 the sender cut short, then data (a D-Modem build of
 * 2026-11: 10 of 15 frames, 144 of 1092 bits wrong, error 11 against a
 * limit of 46), failed up to 0.8.15, though V.34 asks no receiver to check
 * B1. Without the error's test a renegotiation's B1 garbled in its second
 * half by noise or a slip passed (error 92 to 398 against limits of 48 to
 * 227, simulation), and its data went bad */
static inline int v34up_b1_ok(const v34up_t *u)
{
    if (u->vrx.b1_ok == u->par.map.P) return 1;
    return u->vrx.b1_ok != 0 && u->rx.mse <= u->mse_limit;
}

/* Nothing the decoder makes from now on is data until a new B1 passes
 * (v34up_data_begin, then B1): rx_ready off, and the old B1's count gone
 * so that v34up_b1_in does not put it back on the next symbol (nor read
 * the old B1 as bad again). For a renegotiation that realigns a decoder
 * out of step (0.8.0 review I1); also no S flush (v34up_s_flush) */
static inline void v34up_hold(v34up_t *u)
{
    u->rx_ready = 0;
    u->vrx.b1_bits = 0; u->vrx.b1_errors = 0; u->vrx.b1_ok = 0;
    u->rx.c_hold = -1; u->rx.glide = 0;     /* QRX_GLIDE: the centroid taken again after it */
}

/* Data mode's scaling: the equaliser's output (QRX_REF units) to the
 * constellation's (v34_pt_t), and a decision back. The gain is above 0 and
 * below 2^19 (v34_gain_q14), so the divisions in are div_s64_u32's (C's
 * quotient, cheaper on a 32-bit target) */
static inline v34_pt_t v34up_scale_in(const v34up_t *u)
{
    v34_pt_t in;
    uint32_t g = (uint32_t)u->gain;
    in.re = clip16((int32_t)div_s64_u32((int64_t)u->rx.zr * 512, g)); in.im = clip16((int32_t)div_s64_u32((int64_t)u->rx.zi * 512, g));
    return in;
}
static inline void v34up_scale_out(const v34up_t *u, v34_pt_t pt, int32_t *dr, int32_t *di)
{
    int64_t g = u->gain;
    *dr = (int32_t)(((int64_t)pt.re * g) / 512); *di = (int32_t)(((int64_t)pt.im * g) / 512);
}

/* S / S-bar heard (sdet_tick): PP(0) is centred 16.5 symbols after the
 * boundary, and the event came SDET_DELAY samples after it */
void     v34up_sync_pp(v34up_t *u, const sdet_t *sd, int sym_rate);
/* PP, then TRN from u->ref, as the known reference; 1 on the last of the
 * n_trn symbols of TRN taken so */
int      v34up_known(v34up_t *u, int n_trn);
/* 4-point decision, the loops updated with upd_flags (QRX_*); returns the
 * two bits through u->tdem */
unsigned v34up_dec4(v34up_t *u, unsigned upd_flags);
/* 16-point decision; gate_eq: the equaliser learns only from decisions
 * within half a step of a point (a 4-point signal at 16-point power lands
 * between them). Returns the four bits through u->tdem */
unsigned v34up_dec16(v34up_t *u, int gate_eq);
/* gate_eq V34UP_GATE_LOCK: gated, and out of lock (a packet bearer's slip) the
 * carrier and timing loops pull in on the quadrants alone (v34up.c) */
#define V34UP_GATE_LOCK 2
/* A budget of `burst` events, one more back every `every` samples (0.8.0
 * follow-up: the resyncs a slip may take where the error watch's rules
 * would drop, and those a host's report brings). Takes one: 1, or 0 when
 * none is left. used: taken and not back yet; at: the clock the next one
 * comes back from. Zeroed, it is full */
static inline int v34up_budget(uint32_t now, uint32_t *at, uint8_t *used, uint32_t every, unsigned burst)
{
    uint32_t back = (now - *at) / every;
    if (back >= *used) { *used = 0; *at = now; }
    else { *used = (uint8_t)(*used - back); *at += back * every; }
    if (*used >= burst) return 0;
    (*used)++;
    return 1;
}
/* E has ended, B1 starts with the next symbol: data mode with c (and the
 * putbit given to v34_rx_init); mse_limit from c's rate. -1: c cannot be
 * done (v34_params_init) */
int      v34up_data_begin(v34up_t *u, const v34_cfg_t *c, v34_putbit_fn put, void *user);
/* One symbol of data mode. B1 is checked as it completes, rx_ready set
 * when it passes; once ready, watch_dead / watch_slow count V34UP_DEAD /
 * V34UP_SLOW. Returns V34UP_*: the first that happened */
int      v34up_data(v34up_t *u, int watch_dead, int watch_slow);
/* The same, the receiver coasting (qamrx_coast): it decides and the
 * watches count, but nothing adapts and the symbol clock goes on at the
 * rate it had. For a receiver put back (qamrx_put_back) until its
 * carrier's phase is found (v34dx's echo search) */
int      v34up_data_coast(v34up_t *u, int watch_dead, int watch_slow);
/* The watches of one data-mode symbol, after its qamrx_update: once B1
 * has passed (rx_ready), watch_dead / watch_slow count V34UP_DEAD /
 * V34UP_SLOW; the loss of the signal is counted always. Returns V34UP_*:
 * the first that happened */
int      v34up_watch(v34up_t *u, int watch_dead, int watch_slow);
/* B1 failed under one configuration: data mode again from B1 under alt
 * (the same putbit; the gain alt's). The equaliser, the watches and
 * mse_limit are left as they are (the rate is the same). -1: alt cannot
 * be done (v34_params_init) */
int      v34up_retry(v34up_t *u, const v34_cfg_t *alt);
/* V.34 startup or asymmetric 33600 renegotiation, after eight B1 symbols.
 * Check for a level step and, if found, decode those symbols again. */
void     v34up_b1_gain(v34up_t *u);
/* One stored point (v34up_scale_in's) into the decoder, the loops not
 * updated: 1 when B1 is then complete and not yet decided (v34up_b1_in) */
int      v34up_replay_sym(v34up_t *u, int16_t re, int16_t im);
/* S in data mode (v34_rx_s_run): the frames the decoder holds from before
 * S are data and go on now, but for a frame of margin
 * (v34_rx_flush_before); rx_ready ends. 0: an S too new in the decoder is
 * waited for (SDET_RUN_WAIT samples): call again on the next sample */
int      v34up_s_flush(v34up_t *u, const sdet_t *sd);
/* The echo canceller's training on our own signal, the far end silent, n
 * samples into it. The first *from samples are left alone; when the echo
 * delay is not known (measure), the ECDLY_SAMPLES after them find it
 * (ecdly_measure with diff; ec is reset when found) and *from moves past
 * them. Returns the NLMS step: -1 (none) before *from, mu_fast for the
 * fast samples after it, then 3. */
int      v34up_ec_schedule(ec_t *ec, ecdly_t *ecd, int measure, int diff, int16_t rxs,
                           int32_t n, int32_t *from, int32_t fast, int mu_fast);

/* ---- (0.9.0, #68) the slip watch: data mode, and the 4-point sequences ----
 * A packet bearer whose clock runs apart from the far end's drops or
 * repeats a sample now and then (a jitter buffer's slip: every 1.25 s at
 * 100 ppm). Our symbol instants are then a sample (0.3 to 0.44 of a symbol)
 * off the far end's, and the carrier's phase turned by as much: every
 * decision is wrong within the equaliser's span (24 symbols), and the loops,
 * steered by wrong decisions, do not pull it back (the error watch's
 * renegotiation does, a second or more later, data stopped). The watch
 * reads the error's step (rx.mse over twice its calm mean and over the
 * rate's limit; in the sequences, over V34UP_SL_SEQ_MSE) as a possible
 * slip and tries both moves at once: two more receivers, from the
 * receiver as it was before the step (qamrx_keep) with their instants a
 * sample earlier (a sample dropped) and later (repeated), each deciding on
 * its own beside the one in use for V34UP_SL_FLUSH symbols (their
 * equaliser lines filled again) and V34UP_SL_WIN more. One whose
 * error over those is under a quarter of the receiver's (6 dB) and under the
 * limit takes the receiver's place, on the same symbol: nothing
 * renegotiated, the decoder never out of step. The 4-point sequences of
 * Phases 3 and 4 (V34UP_SL_SEQ: TRN, Ja, CPt, CP, E) are watched alike, so
 * that a slip there (one in each 1.25 s at 100 ppm: Phases 3 and 4 take
 * longer) does not fail the start-up: the bits of the symbols before the
 * repair are lost, which the descrambler and CP's repeats ride out.
 * Otherwise nothing changes (a burst of noise, a renegotiation of the far
 * end's): no trial again for V34UP_SL_HOLD symbols, twice that after each
 * such trial in a row.
 *
 * The owner's storage, used only while it watches (an answering V.90
 * call's union: answer_t.u.slip; V.34's own, v34dx_tick_slip:
 * answer_t.u.v34w.slip, orig_t.e.v34w.slip): v34slip_init on the first symbol of each
 * data mode (B1 passed, no renegotiation) or run of the sequences, then
 * v34slip_tick in place of v34up_tick on each sample and v34slip_data in
 * place of v34up_data (v34slip_dec4 of v34up_dec4) on each symbol, until
 * it ends (the owner's flag, p34d_t.slip_ok). A repair sets fixed, for
 * the owner's note (rule SUPR_V90D_SLIP; V.34's own, SUPR_V34_SLIP). */
#define V34UP_SL_KEEPS  8       /* keeps' clocks kept: timing's rate over them */
#define V34UP_SL_EVERY  32      /* symbols between keeps (calm ones) */
#define V34UP_SL_FLUSH  24      /* trial symbols before the error counts: the equaliser's span */
#define V34UP_SL_WIN    32      /* trial symbols whose error counts */
#define V34UP_SL_HOLD   256     /* symbols before a trial again, after one that changed nothing */
#define V34UP_SL_OLD    1024    /* a keep older than this is not put back (the trials start
                                   from the receiver as it is) */
typedef struct {
    qamrx_t      tr[2];         /* the trials: [0] a sample earlier, [1] a sample later */
    qamrx_keep_t keep[2];       /* the receiver at the last two keeps (keep_i & 1 the newest) */
    struct { uint32_t clock; int32_t nsym; } keep_at[V34UP_SL_KEEPS];
    int64_t      e[3];          /* the trial's error, |e|^2 summed: the receiver's, tr[0]'s, tr[1]'s */
    int64_t      favg;          /* the carrier's frequency, averaged while calm (qamrx_keep), Q12 */
    uint32_t     samples;       /* v34slip_tick calls: the clock's count (qamrx_clock) */
    int32_t      base;          /* rx.mse's mean while calm, Q16 (0: none yet) */
    int32_t      n[3];          /* symbols each since the trial began */
    int32_t      keep_n, keep_i, keeps;
    int32_t      hold;          /* symbols before a trial may begin */
    int32_t      hold_next;     /* ... after the next trial that changes nothing */
    uint32_t     repairs;       /* trials that took a receiver's place */
    int8_t       state;         /* V34UP_SL_CALM, _TRIAL, _ADOPT */
    int8_t       pick;          /* _ADOPT: the trial that takes the receiver's place */
    uint8_t      fixed;         /* 1: a repair, not yet noted by the owner */
    uint8_t      mode;          /* V34UP_SL_DATA or V34UP_SL_SEQ (v34slip_init) */
    uint8_t      flags;         /* _SEQ: the receiver's qamrx_update flags, the trials' too */
} v34slip_t;
enum { V34UP_SL_CALM, V34UP_SL_TRIAL, V34UP_SL_ADOPT };
enum { V34UP_SL_DATA = 1, V34UP_SL_SEQ = 2 };
/* _SEQ: rx.mse (|e|^2 / 2^9 of the 4-point training power) above which the
 * receiver is out of step: -18 dB, V34UP_LOCK_MSE's (a calm 4-point mse is
 * some 15, a slip's 5000 and more) */
#define V34UP_SL_SEQ_MSE 1024

/* mode: V34UP_SL_DATA, data mode (v34slip_data); V34UP_SL_SEQ, the 4-point
 * sequences of Phases 3 and 4 (v34slip_dec4) */
void v34slip_init(v34slip_t *s, int mode);
/* v34up_tick (in data mode with data 1, the click blanker; in the sequences
 * with data 0), and the trials' samples */
int  v34slip_tick(v34slip_t *s, v34up_t *u, int16_t x);
/* v34up_data, and the watch's symbol (the trials begun, judged, one taken) */
int  v34slip_data(v34slip_t *s, v34up_t *u, int watch_dead, int watch_slow);
/* v34up_dec4, and the watch's symbol */
unsigned v34slip_dec4(v34slip_t *s, v34up_t *u, unsigned upd_flags);

#endif
