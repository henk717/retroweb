/* V.92 digital modem: the design of what CPd carries (8.8.3, Table 30), from
 * the measured upstream channel: prefilter z2, precoder feedback p1, gain G,
 * constellation, moduli and data rate.
 *
 * The Recommendation fixes the format only. The method here:
 *
 *  1. Prefilter. With h the measured response from the analogue modem's
 *     symbols to our samples and g = h * w the response with a prefilter w
 *     of LZ2 taps: w minimises
 *         (g(D) - 1)^2 + sum of g(k)^2 over k < D and k > D + LP1
 *         + lambda sum of w(j)^2
 *     with the cursor D the prefilter's length less V92_DSN_POST after the
 *     peak of h, and w(V92_DSN_Z2_SKIP) held at zero (a prefilter of 64
 *     taps or fewer has no such coefficient; its cursor is half its length
 *     after the peak).
 *     The LP1 samples after the cursor are left free: the precoder takes
 *     them. lambda weighs transmit power against residual interference; it
 *     is the noise variance over the squared peak of h. The normal
 *     equations are solved by conjugate gradients, each product with the
 *     matrix being a convolution and a correlation with h.
 *  2. Precoder. g is computed as the analogue modem will produce it, with
 *     the coefficients as sent; with the cursor scaled to 1,
 *     p1(k) = -g(D + k): the feedback removes the interference of the LP1
 *     symbols after the cursor exactly, so that sample m + D holds u(m).
 *     What is left elsewhere is counted as noise. LZ1 = LP2 = 0.
 *  3. Gain. 4G is the smallest value that keeps every z2 coefficient inside
 *     Q0.15; z2 is then scaled so that G z2 is exact. The power limit of
 *     8.8.3 (mean square of G v(n) at most 1) is met by the size of the
 *     constellation.
 *  4. Constellation: one set. Points from the smallest up, each at kappa
 *     noise deviations from its neighbour, the noise at amplitude a being
 *     N0 + rho q(a + 1.5 echo)^2 / 12 + ISI: q the step of the G.711 law at
 *     that amplitude (the echo of our own signal lifts the operating point;
 *     1.5 times its RMS because the errors are made at its peaks);
 *     N0 what was measured with the analogue modem silent less the
 *     quantiser's share, plus an allowance for residual echo and estimation
 *     error in data mode (see ST_POINTS); rho the factor by which the noise seen during
 *     training exceeds the quantiser's share there (digital pads, the
 *     estimate's own error); ISI what the taps of g outside the cursor and
 *     the feedback leave.
 *     The interference term is first taken from the taps of g with x(n)
 *     white, then measured in a trial run of the analogue modem's
 *     transmitter (x(n) is not white), and the constellation built again.
 *     Every candidate up to the top of the codec's range is in the set: the
 *     outer ones are there for the precoder, which uses a point only when
 *     that makes its output small.
 *  5. Moduli and rate. With a base modulus M: Mi = M where k = 0, 1, 2 and
 *     M / 2 where k = 3; K is the highest rate allowed by Ja with
 *     2^K <= M0 .. M11; the moduli are then lowered while that holds. M is
 *     the largest for which the analogue modem's transmitter, run here on
 *     random data (v92_enc, the "minimum power" rule the NOTE of 8.8.3
 *     prescribes), stays within the power limit: bisection with trials of
 *     V92_DSN_MC symbols.
 *     M is at most LC, the number of points, unless Ja allows no rate that
 *     moduli of LC carry. Then (not with cfg.lc_cap) M goes up to 2 LC, as
 *     6.4.2 allows (2 LC indices: Mi <= 2 LC, M3 <= LC): some equivalence
 *     classes have a single member, the precoder loses its choice there and
 *     x(n) grows, its low frequencies most (twice to six times what a design
 *     on LC makes, in the simulated calls). The trial that measures the
 *     interference still runs on moduli of LC (at 2 LC the precoder runs
 *     away), at the highest rate they carry whether Ja allows it or not.
 *     A design on LC does not go above it when the power allows: in every
 *     simulated line that took one rate step (+1333 bit/s) for 50 to 60 %
 *     more transmit power, and lost the 9 dB of level mismatch test group 9
 *     of test_v92call holds a caller to.
 *  6. A final trial of V92_DSN_VERIFY symbols. The members of an
 *     equivalence class are not evenly spaced, so the precoder output is
 *     not bounded as with a true modulo. If the largest interference sample
 *     stands far out of the variance assumed, the constellation is built
 *     again for it (at most twice); if the power limit is broken or x(n)
 *     makes excursions beyond V92_DSN_XPEAK times its RMS, the modulus is
 *     lowered and the trial repeated. With the rate capped many M carry
 *     the last rate, and from a large one the Mi come out uneven (M0 over
 *     2 M3), which brings excursions: the next M is then the least that
 *     carries the rate, not one a twelfth lower (1000 simulated lines at
 *     33600 bit/s: 7 with the trial repeated twice or more, 28 before,
 *     the mean rate the same).
 *     Above LC, the allowance for the channel estimate's error (ST_POINTS)
 *     is checked against the signal as it is. The estimate is worst at low
 *     frequencies, below the codec's high-pass, where a channel of
 *     V92_CH_NTAP taps does not follow the line; its error in data mode
 *     grows with what x(n) puts there. The trial measures the mean square of
 *     G v(n) through a one-pole low-pass (2^-V92_DSN_LF_SH); the allowance,
 *     made for designs on LC (V92_DSN_LF_REF), is scaled by the ratio and
 *     the constellation built again (at most V92_DSN_LF_PASSES times). If
 *     the scaled allowance is then still exceeded, the modulus is lowered.
 *     Above LC the allowance is also counted (V92_DSN_WIDE_KAPPA / V92_DSN_KAPPA)^2
 *     times, so that the estimate's error stands 9 deviations from the
 *     points rather than 7: on LC the model's allowances leave the decoder's
 *     error at 4.5 to 6 deviations of the half spacing in the simulated
 *     calls, and no error; above LC, the allowance scaled, the model meets
 *     the decoder's error (a loud line, 44000 bit/s: 476 modelled, 475
 *     measured), and 3.5 deviations gave 1128 bad bits in 200000. The tail
 *     is the estimate's (its error follows x(n), large above LC); all the
 *     terms 9 deviations apart cost a quiet line more points than it had
 *     (BinModem's line: 45333 refused on power, where this carries 45333).
 *
 * The work is cut into steps of bounded cost, one per received sample.
 * Integer only, no allocation.
 */
#ifndef V90D_V92_DESIGN_H
#define V90D_V92_DESIGN_H
#include "v92.h"
#include "v92_seq.h"
#include "v92_enc.h"
#include "v92_rx.h"

typedef struct {
    int      alaw;
    int      rx_linear;         /* the codec hands us linear samples: q() below is 0, the
                                   echo no longer sets the spacing of the points, and
                                   q_quiet and q_trn are 0 */
    int32_t  h[V92_CH_NTAP];    /* channel: v92_trn_h() */
    uint32_t noise;             /* variance with the analogue modem silent, linear^2 */
    uint32_t q_quiet;           /* mean of v92_dsn_qvar() over the codec samples of that time */
    uint32_t echo_rms;          /* RMS of our echo at the codec, linear */
    uint32_t res;               /* variance of the estimator's residual (v92_trn_t.res) */
    uint32_t q_trn;             /* mean of v92_dsn_qvar() over the codec samples of that time */
    uint16_t ltot, lmax;        /* INFO1a: total and per-section tap limits */
    uint32_t rates;             /* Ja: bit r = (r + 18) * 8000 / 6 bit/s */
    int      max_rate;          /* bit/s, 0 = no limit of ours */
    int      kappa_q4;          /* point spacing in noise deviations, Q4; 0 = V92_DSN_KAPPA */
    int      lc_cap;            /* 1: no modulus above LC, even where Ja allows no rate
                                   that moduli of LC carry (0.8.11's ceiling) */
} v92_dsn_cfg;

#define V92_DSN_KAPPA   112     /* 7.0 */
#define V92_DSN_LZ2     128
#define V92_DSN_LP1     64
#define V92_DSN_Z2_SKIP 64      /* z2(64) is kept at zero: a real analogue modem takes it
                                   as zero whatever CPd says (reading 58) */
#define V92_DSN_POST    16      /* ... and the cursor sits this far from the end of z2,
                                   to have that coefficient among the small ones */
#define V92_DSN_ITER    160     /* conjugate gradient iterations at most */
#define V92_DSN_RESTART 20      /* ... with a fresh residual every so many */
#define V92_DSN_VERIFY  12000   /* symbols of the final trial */
#define V92_DSN_XPEAK   56      /* 3.5: largest |x(n)| over its RMS allowed in it, Q4 */
#define V92_DSN_LF_SH   5       /* above LC: the low-pass of the final trial, 2^-5 (some
                                   40 Hz at 8000 symbols/s) */
#define V92_DSN_LF_REF  512     /* ... its mean square, Q14, that the allowance for the
                                   channel estimate's error holds for: designs on LC
                                   make 234 to 514 in the simulated calls (white x(n)
                                   at the power limit: 260) */
#define V92_DSN_LF_PASSES 2     /* ... constellations built again on it, at most */
#define V92_DSN_WIDE_KAPPA 144 /* above LC: the estimate's error 9.0 deviations (Q4) from the
                                   points for V92_DSN_KAPPA's 7.0 (see 6 above) */
#define V92_DSN_NG      (V92_CH_NTAP + V92_DSN_LZ2)
#define V92_DSN_MC      1200    /* symbols of each transmit power trial */

enum {
    V92_DSN_ERR_CHANNEL = -1,   /* no usable channel response */
    V92_DSN_ERR_RATE = -2       /* not even the lowest rate allowed fits */
};

typedef struct {
    v92_dsn_cfg cfg;
    int      st, i;
    int32_t  hn[V92_CH_NTAP];   /* the channel, peak = 1, Q14 */
    int32_t  hpk; int pk;       /* the peak (as cfg.h) and its tap */
    int32_t  cw[V92_DSN_LZ2], cr[V92_DSN_LZ2], cp[V92_DSN_LZ2], cq[V92_DSN_LZ2];   /* conjugate gradient, Q24 */
    int64_t  rr; int iter, resid;
    int32_t  w[V92_DSN_LZ2];    /* the prefilter before scaling, Q30 */
    int32_t  g[V92_DSN_NG];     /* work space; then h * z2 before scaling, Q14 */
    int      lz2, lp1, s0;
    int      skip;              /* the z2 coefficient kept at zero, 0 = none */
    int32_t  g0;
    uint32_t lambda;
    uint32_t rho_q8;            /* noise seen in training over the model */
    uint32_t isi_q28;           /* residual ISI power per unit of precoder output power */
    uint32_t xrms_max;          /* precoder output RMS at the power limit, linear */
    /* (0.8.12, #88: 16 bits where 0.8.11 had ints, and its unused int sub
     * gone, so that v92_dsn_t, v92d_t and v90m_mem_size() keep their size
     * with the fields below) */
    int16_t  ncand, lo, hi, lc, base;
    int8_t   wide;              /* the moduli go above LC: Ja allows no rate on LC */
    int8_t   lfpass;            /* constellations built again on the allowance below */
    uint8_t  cut;               /* times the final trial failed (each lowers LC by one at least) */
    uint16_t est_lf;            /* the allowance for the channel estimate's error in data
                                   mode (ST_POINTS), cfg.res / 64 times est_lf / V92_DSN_LF_REF:
                                   V92_DSN_LF_REF, above LC once lfpass the mean square below */
    int32_t  lp;                /* above LC: the low-pass of G v(n) in the final trial, Q14 */
    uint32_t lfacc;             /* ... the sum of its squares, Q14 (saturated) */
    uint32_t xpk_q4;            /* largest |x(n)| over its RMS in the final trial, Q4 */
    uint32_t rng;
    uint32_t usum;              /* sum of u(n)^2 / 2^14 in the trial */
    int64_t  pacc, iacc, xacc, imax;
    int32_t  xh[256];           /* x(n) of a trial, linear * 2^V92_XQ */
    int      pass;              /* 0: first trial, measuring the interference; then
                                   the number of constellations built on a measurement */
    uint32_t isi_var;           /* ... its variance, linear^2 */
    v92_enc_t enc;
    /* results */
    v92_cpd_t cpd;              /* has_mod = has_filt = has_const = 1 */
    int      dly;               /* u(m) is in the sample taken V92_CH_LEAD + dly ... see below */
    uint32_t power_q14;         /* mean square of G v(n) in the last trial, 16384 = 1 */
    int      steps;             /* steps taken */
} v92_dsn_t;

void v92_dsn_start(v92_dsn_t *d, const v92_dsn_cfg *cfg);
/* 0: call again; 1: done, cpd and dly are valid; < 0: V92_DSN_ERR_x. */
int  v92_dsn_step(v92_dsn_t *d);

/* dly: with the sample clock of the v92_trn_t the channel estimate came from
 * (sample k carries symbol m = k through tap V92_CH_LEAD), u(m) is to be
 * read from sample k = m + dly. */

/* Variance of the G.711 quantiser at amplitude a (linear): step^2 / 12. */
uint32_t v92_dsn_qvar(int alaw, int32_t a);

#endif
