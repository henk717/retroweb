/* QAM receiver core for the V.34 upstream channel (symbol rates 2400 to 3429):
 *
 *   8 kHz real samples -> timing-controlled interpolation to three samples per
 *   symbol -> AGC -> fractionally spaced (T/3) equaliser with complex taps on
 *   the real pass-band signal -> carrier derotation -> one point per symbol.
 *
 * The caller supplies the wanted point for every symbol (a known training
 * symbol or its own decision); the core adapts equaliser, carrier loop and
 * timing loop from the error. Fixed-point, no allocation. */
#ifndef V90D_MODEM_QAMRX_H
#define V90D_MODEM_QAMRX_H
#include <stdint.h>

#define QRX_NTAP 72             /* 24 symbols at T/3 */
#define QRX_CENTER 36
#define QRX_REF 4096            /* a 4-point training symbol is (+-QRX_REF, +-QRX_REF) */

#define QRX_EQ      1           /* adapt the equaliser */
#define QRX_CARRIER 2           /* adapt the carrier loop */
#define QRX_TIMING  4           /* adapt the timing loop */
#define QRX_TFAST   8           /* with QRX_TIMING: acquisition gain, phase only */
#define QRX_DENSE   16          /* the wanted points differ in size (data mode): scale the
                                   carrier and timing errors by the mean power, not by
                                   this point's own, which makes small points shout */
#define QRX_GLIDE   32          /* with QRX_TIMING: hold the taps' centroid where it was at the
                                   first such update, by a small move of the clock on every
                                   symbol, not a step every 1024: the timing loop pulls a step
                                   back, and each step costs a burst of error (V.34 data) */
#define QRX_SURE    64          /* with QRX_CARRIER: a point whose error passes sure_e2 does not
                                   steer the carrier: after a small phase hit the outer points
                                   fall in the wrong cells and would turn it further */
#define QRX_TWIDE   128         /* (0.9.0) with QRX_TIMING: the timing loop's integrator held
                                   within 1/128 of a sample a symbol, not 1/256 (3348 ppm at
                                   3429 baud, not 1674): V.FC, whose Rockwell callers' clock is
                                   1852 ppm off ours (vfc/README.md, "A Rockwell caller's
                                   clock"). In timing_on (2), so that qamrx_t keeps its size */

typedef struct {
    /* configuration */
    int32_t  step;              /* input samples per T/3 output, Q24 */
    uint32_t dcar;              /* carrier advance per symbol */
    /* input side */
    int16_t  ring[64]; int rpos;
    int64_t  pw;                /* smoothed input power */
    int32_t  gain;              /* Q8 */
    int      running;
    int32_t  tnext, t_integ;    /* Q24 samples */
    int32_t  m;                 /* T/3 output index; symbol n is on time at m = QRX_CENTER + 3n */
    /* equaliser */
    int16_t  x[2 * QRX_NTAP]; int xpos;
    int32_t  cr[QRX_NTAP], ci[QRX_NTAP];    /* Q20 */
    int32_t  yr, yi;            /* on-time output before derotation */
    int32_t  ymr, ymi;          /* output one T/3 early */
    int32_t  er, ei;            /* base-band error of the last symbol, for timing */
    int32_t  dnorm;             /* |d|^2 of the last update */
    int      timing_on, timing_fast;     /* timing_on 2: QRX_TWIDE's bound */
    /* carrier */
    uint32_t theta; int32_t freq;
    /* results */
    int32_t  zr, zi;            /* derotated point of the newest symbol */
    int32_t  nsym;              /* symbols out, modulo 2^31 */
    int32_t  mse;               /* smoothed |e|^2 / |d|^2, Q16 (65536 = 0 dB) */
    int32_t  cgrow;             /* the most any tap can have moved since the
                                   taps were last held (qamrx_update) */
    int64_t  mse_acc;           /* the same with 8 more fractional bits */
    /* QRX_GLIDE */
    int32_t  c_hold;            /* the centroid held, 1/256 tap; -1: none yet */
    int32_t  glide;             /* the clock's move on each symbol, Q24 samples */
    uint64_t sure_e2;           /* QRX_SURE: |e|^2 limit, set by the caller */
    int32_t  bpw;               /* qamrx_blank: the input's power in data mode */
} qamrx_t;

/* sym_rate 2400, 3000, 3200 or 3429 (24000 / 7 exactly, v34sr.h: 7 / 9 of a
 * sample a T/3 output); carrier as the ratio num/den of the symbol rate
 * (V.34 Table 2: e.g. 3/5 for 1920 Hz at 3200) */
void qamrx_init(qamrx_t *r, int sym_rate, int car_num, int car_den);
/* Start symbol timing: the centre of symbol 0 reaches the receiver input
 * `delay_q8` / 256 samples after the next sample fed to qamrx_tick(). Also
 * fixes the AGC from the power seen so far, clears the equaliser to a centre
 * spike and resets the loops. */
void qamrx_sync(qamrx_t *r, int32_t delay_q8);
/* Feed one sample. Returns 1 when a new point is in zr/zi; the caller must
 * then call qamrx_update() before the next tick. */
int  qamrx_tick(qamrx_t *r, int16_t x);
/* dr/di: the point that should have been received; mu_shift: equaliser step
 * (10 = fast training ... 14 = slow tracking) */
void qamrx_update(qamrx_t *r, int32_t dr, int32_t di, int flags, int mu_shift);
/* For a receiver that keeps its equaliser between trainings (HST): stop
 * producing points (the input ring and the power go on, as before the
 * first qamrx_sync); the taps and the carrier frequency now; and
 * qamrx_sync with taps and a frequency to start from in place of the
 * centre spike, each tap held to +-QRX_CMAX as it is loaded, so that the
 * taps' bound (qamrx.c, QRX_CHEAD) holds however often they are kept and
 * loaded again. */
void qamrx_stop(qamrx_t *r);
void qamrx_get_eq(const qamrx_t *r, int32_t *cr, int32_t *ci, int32_t *freq);
void qamrx_sync_eq(qamrx_t *r, int32_t delay_q8, const int32_t *cr, const int32_t *ci, int32_t freq);
/* centre of gravity of the equaliser taps, in T/3 taps x 256 */
int  qamrx_centroid(const qamrx_t *r);

/* The receiver at a moment, to be put back later as if it had been held
 * since (Will Sowerbutts's voip-fixes 690d636: an echo that moved has the
 * receiver adapt on wrong decisions; the far end's signal went on all the
 * while). Taken and put back right after a symbol (qamrx_tick returned 1).
 *
 * qamrx_clock: what timing has moved the symbol instants by so far, Q24
 * samples (plus a constant, modulo 2^32), from tnext and the counts: no
 * state of its own, so that qamrx_t keeps its size. samples is the
 * caller's count of qamrx_tick calls; differences hold within a start-up
 * (until qamrx_sync) and over less than 2^31 symbols.
 *
 * qamrx_keep: the taps, the carrier at favg (its frequency averaged by the
 * caller: favg += freq - favg / 4096 on each symbol that adapts it, Q12),
 * the clock and QRX_GLIDE's hold. qamrx_put_back: those back, the carrier's
 * phase and the symbol instants where they would be by now, the
 * instants moved at rate (Q12 of what the clock moves by in a symbol) since
 * the keep in place of what timing moved them by. */
typedef struct {
    int32_t  cr[QRX_NTAP], ci[QRX_NTAP];
    int64_t  freq;
    uint32_t theta, clock;
    int32_t  nsym, c_hold, glide;
} qamrx_keep_t;
uint32_t qamrx_clock(const qamrx_t *r, uint32_t samples);
void qamrx_keep(const qamrx_t *r, int64_t favg, uint32_t clock, qamrx_keep_t *k);
void qamrx_put_back(qamrx_t *r, const qamrx_keep_t *k, int64_t rate, uint32_t clock);
/* After a symbol's qamrx_update without QRX_TIMING: the symbol clock goes on
 * at the rate it has (t_integ). For a receiver put back that adapts nothing
 * until its carrier's phase is found (v34up_data_coast). (Until 0.9.0's #32
 * a flag of qamrx_update's, QRX_COAST, whose test every receiver paid on
 * every symbol) */
static inline void qamrx_coast(qamrx_t *r) { r->tnext += r->t_integ; }
/* For data mode: x, or 0 when it is an impulse: more than 18 dB above the
 * input's RMS (64 times its power, bpw), and above QRX_BLANK_MAX however loud
 * the line, up to a line whose RMS is more than QRX_BLANK_MAX / 4.5 (-7.8
 * dBm0): its own data peaks reach full scale, and nothing is blanked there.
 * A click let in passes along the whole equaliser line, and each update on
 * the way moves every tap by the error times the click; where the signal
 * has little energy (the band edges) the tracking step never takes that
 * back, and the receiver stays deaf for the rest of the call (Task 20,
 * docs/history/audit-0.6.md). Data's own peaks stay under this level; those
 * of some training sequences do not, hence data mode only.
 *
 * bpw starts at the level the AGC took at S (qamrx_sync) and follows data
 * mode's own (0.8.0 F4, 0.6.0 queue item 2): a first-order average over
 * QRX_BLANK_AVG samples (about a second) of the samples let through, so a
 * click does not raise it. Set once at S, a line that grew 5 to 8 dB louder
 * in data mode had its real peaks blanked; and one louder than about -12
 * dBm0 at S was not protected at all (18 dB over it is past full scale).
 * QRX_BLANK_MAX is under a full-scale G.711 sample (32124 mu-law, 32256
 * A-law) and 13 dB over the RMS of the loudest line it is used on (V.34
 * data's peaks are some 12 dB over its RMS). One multiply a sample, in 32
 * bits. */
#define QRX_BLANK_MAX 28672
#define QRX_BLANK_AVG 8192
static inline int16_t qamrx_blank(qamrx_t *r, int16_t x)
{
    int32_t x2 = (int32_t)x * x;
    if (r->bpw <= (int32_t)QRX_BLANK_MAX * QRX_BLANK_MAX / 20) {
        int32_t lim = r->bpw > (int32_t)QRX_BLANK_MAX * QRX_BLANK_MAX / 64 ? (int32_t)QRX_BLANK_MAX * QRX_BLANK_MAX : r->bpw * 64;
        if (x2 > lim) return 0;
    }
    r->bpw += (x2 - r->bpw) / QRX_BLANK_AVG;
    return x;
}

#endif
