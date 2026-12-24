/* V.92 Phases 3 and 4 and data mode with PCM upstream, digital modem side
 * (V.92 9.5.1, 9.6.1, 9.7.1, 9.8.1, 9.11).
 *
 *   silent: Ru, Ru-bar, TRN1u, Ja from the caller (channel estimate, training
 *   equaliser, DIL descriptor and upstream rates) -> Sd, Sd-bar, TRN1d (the
 *   caller is silent; we learn our echo and the noise floor), Jd until Su and
 *   its reversal, Jp (the timing phase the caller shall move to) until the
 *   next reversal, Jp', the DIL or SCR while the caller sends TRN1u again
 *   (estimate and equaliser from scratch; data frame count from its first
 *   symbol) -> Ri on CPt, Ri-bar on E1u (DIL) or Ri when trained, Ri-bar on
 *   CPt (no DIL) -> TRN2d; on TRN2u the design of CPd; SUVd until SUVu, one
 *   CPd, SUVd; acknowledge once CPu is in; Ed, B1d, data; upstream E2u, B1u,
 *   data through v92_dec.
 *
 * One received linear sample in, one PCM octet out, at 8 kHz, exactly as
 * ../modem/p34d does for V.90: the owner runs Phase 2 (p2d with
 * p2d_offer_v92), and when its mode is P2D_MODE_V92 starts this instead of
 * p34d. A retrain ends this module in V92D_RETRAIN, silent: the owner sends
 * the 70 ms of silence, runs Phase 2 again and then a fresh v92d (or p34d,
 * if that Phase 2 decides for V.34 upstream).
 *
 * In data mode: rate renegotiation (9.8) started by either side, with the
 * silence the caller may ask for (V92D_SIL_*; we never ask), and cleardown
 * (9.11) by either side. An upstream signal
 * that stays away for 2.5 s ends the module (V92D_ERR_CARRIER), as
 * in ../modem/p34d: the Recommendation has no procedure for a caller that
 * is gone. The signal is looked for in the line as well as after the echo
 * canceller, and a line that brings only the idle code has no Ru in it,
 * whatever the canceller gives out (it gives out its estimate of our echo).
 * Not here: quick connect, modem-on-hold, fast parameter exchange (9.9).
 */
#ifndef V90D_V92_P34D_H
#define V90D_V92_P34D_H
#include <stdint.h>
#include "../modem/seqhunt.h"
#include "../modem/callev.h"
#include "../modem/supnote.h"
#include "../modem/ec.h"
#include "../modem/ecdly.h"
#include "../modem/tonedet.h"
#include "../v90/v90_tx.h"
#include "v92_rx.h"
#include "v92_design.h"
#include "v92_dec.h"
#include "v92_seq.h"

typedef int  (*v92d_getbit_fn)(void *user);
typedef void (*v92d_putbit_fn)(void *user, int bit);

typedef struct {
    int alaw;               /* law of our codec */
    int uinfo;              /* INFO1a (Table 18) bits 25:31 */
    int md_len;             /* INFO1a bits 18:24, units of 276 symbols */
    int sections;           /* INFO1a bits 12:13 (not used: z1 and p2 are never asked for) */
    int ltot, lmax;         /* INFO1a: 192 + 64 * code, 128 + 64 * code */
    int rtd;                /* round-trip delay from Phase 2, samples */
    int echo_delay;         /* samples from handing an octet to the line until its echo
                               starts to come back (driver buffering), 0..V92D_MAX_ECHO_DELAY;
                               the canceller covers the 12 ms after that. -1 = not
                               known: measured during TRN1d (../modem/ecdly.h) */
    uint32_t down_rates;    /* Jd: downstream rates allowed, as p34d_cfg; 0 = all */
    int max_up_rate;        /* upstream ceiling in bit/s; 0 = what the line gives */
    int down_rms;           /* the most our downstream data signal can have, linear RMS
                               (what INFO0d bits 33:37 told the caller); 0 = -9 dBm0.
                               The echo the upstream has to live with follows from it */
    int kappa_q4;           /* constellation spacing, see v92_design.h; 0 = default */
    uint8_t rx_linear;      /* the received samples did not pass a G.711 encoder (a codec
                               run in linear mode): no quantiser in the noise model */
    uint8_t rate_up;        /* (0.9.0, #31) V90M_OPT_V92_RATE_UP: the upstream rate raised
                               again after a drop of ours, once data mode measures the
                               line good for it (modem/sup92d.c). (With rx_linear, the
                               int that was rx_linear: v92d_t keeps its size) */
    uint8_t up_lc_cap;      /* (0.8.12, #88) V90M_OPT_V92_UP_LC: no modulus above LC, even
                               where Ja allows no rate on LC (v92_dsn_cfg.lc_cap; in the
                               octet that was rx_linear's high half) */
    uint8_t up_slip;        /* (0.9.0, #68) V90M_OPT_UP_SLIP_REPAIR: the data mode's slip
                               watch (v92_p34d.c, slip_*; in the octet that was rate_up's
                               high half) */
    int dsn_pace;           /* the CPd design takes one of its steps every so many
                               samples; 0 or 1 = every sample. A step costs two to
                               four times what a sample of data mode costs (reading
                               56): a slow processor needs 4 */
    v92d_getbit_fn getbit;  /* data to send */
    v92d_putbit_fn putbit;  /* data received */
    void *user;
} v92d_cfg;

typedef enum {
    V92D_WAIT_RU,   /* silent, waiting for Ru and Ru-bar */
    V92D_MD,        /* waiting out the caller's MD */
    V92D_TRN1U,     /* TRN1u: channel estimate, equaliser; then Ja */
    V92D_SD,        /* Sd, Sd-bar, TRN1d: echo canceller training, noise floor */
    V92D_JD,        /* Jd until Su and Su-bar */
    V92D_JP,        /* Jp until the second Su-bar */
    V92D_TRAIN,     /* Jp', DIL or SCR; second TRN1u, CPt; Ri; until E1u */
    V92D_PH4,       /* Ri-bar, TRN2d, SUVd / CPd */
    V92D_ED,        /* Ed, B1d; waiting for both directions */
    V92D_DATA,
    V92D_RENEG,     /* rate renegotiation: Rd / waiting for Ru-bar; then V92D_PH4 */
    V92D_RETRAIN,   /* over: a retrain is due (the caller's Tone A, or our own wish) */
    V92D_FAILED
} v92d_state;

enum {
    V92D_OK = 0,
    V92D_ERR_NO_RU,     /* the caller's Ru never came */
    V92D_ERR_JA,        /* no channel, or no valid DIL descriptor */
    V92D_ERR_UINFO,     /* UINFO outside what Sd can carry */
    V92D_ERR_NO_SU,     /* no Su after Jd (9.5.1.2.2) */
    V92D_ERR_CPT,       /* no usable CPt */
    V92D_ERR_DESIGN,    /* the channel does not carry the lowest upstream rate */
    V92D_ERR_CPU,       /* no usable CPu */
    V92D_ERR_B1,        /* B1u not received in time, or wrong */
    V92D_ERR_CLEARDOWN, /* the caller asked to clear down */
    V92D_ERR_HANGUP,    /* we cleared down (v92d_cleardown) */
    V92D_ERR_CARRIER,   /* upstream signal lost in data mode; or our renegotiation's Rd
                           answered by no Ru in its time: the caller gone */
    V92D_ERR_B1_FIT     /* a start-up's B1u off the points (V92D_B1U_MIN): no PCM upstream */
};

/* v92d_t.rd_unanswered (0.8.0), as p34d's P34_RD_* (modem/p34d.h): an Rd
 * of ours that no Ru answered retrains once (V92D_RD_RETRAIN, WHY_RX_LOST)
 * before the caller is taken for gone; the answerer sets V92D_RD_SPENT in
 * a later engine of the same call, whose unanswered Rd then ends it */
#define V92D_RD_RETRAIN 1
#define V92D_RD_SPENT   2

/* v92d_t.reneg_ours, a renegotiation of ours that the supervisor's rules
 * (../modem/sup92d.c) began */
#define V92D_OURS_DROP 2        /* to drop the upstream rate (its design one step, 4000 bit/s, below up_rate) */
#define V92D_OURS_UP   3        /* to raise it again (0.9.0, #31) */

/* v92d_t.sil: in a rate renegotiation the caller's SUVu may ask for silence
 * (bit 32; 9.8.1.1.3, 9.8.1.1.4, Figure 18). It then sends no CPu and wants
 * no CPd until it has had it: SUVd' from us, its acknowledge (or E2u), our
 * Ed and Ucode 0 while it sends TRN2u (up to 8004 T), its SUVu with the bit
 * clear, our Rt, Rt-bar and SUVd; then 9.6.1.1.2 as without it. Once in a
 * renegotiation, and not in our cleardown. The design runs on meanwhile. */
#define V92D_SIL_NONE  0
#define V92D_SIL_ASKED 1        /* SUVu with bit 32: SUVd' */
#define V92D_SIL_ACKED 2        /* ... and SUVu' or E2u: Ed after the SUVd' */
#define V92D_SIL_ON    3        /* Ed, then silence */
#define V92D_SIL_OVER  4        /* SUVu with the bit clear: Rt, Rt-bar, SUVd */
#define V92D_SIL_DONE  5

#define V92D_MAX_ECHO_DELAY 1919 /* the longest echo delay that can be given */
#define V92D_FBUF  2752     /* longest received sequence (Ja) plus a next frame sync */
#define V92D_B1U_LEAD 2     /* data frames of Ki = 0 passed over before B1u at most (reading 57) */
#define V92D_B1U_HEAD 3     /* data frames at the start of B1u in which a burst of errors is
                               tolerated (see put_data) */
#define V92D_UP_EST 144    /* B1u symbols the caller's gain is measured on (within the
                               255 samples the training receiver keeps) */
/* (0.9.4) The B1u gate, start-ups alone (not a renegotiation's B1u). Of
 * B1u's first V92D_UP_EST symbols, the most within a quarter of the spacing
 * of their point at any scale the gain measurement tries (v92d_up_scale's
 * fit). Under V92D_B1U_MIN the caller's PCM upstream is not on the
 * network's sampling instants (an unlocked clock, a rate converter on the
 * way: ticket 196) and data mode would carry nothing: the start-up fails
 * there, 18 ms into B1u, with V92D_ERR_B1_FIT, and the answerer's retrain
 * offers no PCM upstream for the rest of the call (modem/ans_v90.c), so the
 * caller gets V.90. Measured (2026-12-16): D-Modem over SIP 143 and 144 (8
 * calls, 44000 and 28000); the recorded hardware calls that connect 113
 * (cxe, 26666) to 143; every recorded B1u at or under 90 (21 calls) also
 * fails its bits; simulated callers off the clock (1 to 20 ppm for the
 * whole call, 100 to 5000 ppm from B1u on) 71 to 90; noise, at one scale,
 * 66 to 75 (on_watch's 46 to 52 %). The call's first start-up after
 * short Phase 1 keeps PCM upstream on offer once, as for any start-up
 * failure (ans_v90.c). The host reads the figure as v90m_phase2_t.b1u_fit.
 * V92D_B1U_REJECT 1, the bench's switch (a build of its own, e.g. v90d's
 * LIBV90M_DEFS=-DV92D_B1U_REJECT=1): every start-up's B1u fails the gate,
 * whatever its fit (still measured and reported). Never in a release. The
 * equalised start (24000 A-law after a lead frame, eq_fit) is not gated:
 * the equaliser is what puts its symbols on the points. */
#ifndef V92D_B1U_MIN
#define V92D_B1U_MIN 100
#endif
#ifndef V92D_B1U_REJECT
#define V92D_B1U_REJECT 0
#endif
#define V92D_EQ_TAPS 9
#define V92D_SBUF  (324 + 17 * (V92_DSN_LZ2 + V92_DSN_LP1 + V92_MAX_LC) + 72)  /* our CPd, bits */

/* (0.9.0, #68) The PCM upstream's slip watch, data mode (cfg.up_slip;
 * v92_p34d.c slip_*). A packet bearer's slip (a sample dropped or
 * repeated) puts every later symbol in the next or the last data frame
 * interval: the trellis frames and the moduli are decoded out of step, the
 * points hardly further off (the intervals' constellations are much
 * alike). At the end of each window of V92D_SL_WIN trellis frames, a rise
 * in the best path's mean gain a frame over its calm level, or a frame the
 * decoder flagged bad, starts a test: the last V92D_SL_TEST symbols fitted
 * to the code numbered as they were and (0.9.0) a symbol later or earlier,
 * (#150) every other numbering of the data frame (v92_dec_fit). The
 * numbering that fits under 7/8 of the others' error is the slip's: an
 * erasure put in for each sample dropped (v92_dec_erase), each one
 * repeated left out. A hole of many samples is the same slip as its
 * length modulo 12. */
#define V92D_SL_WIN   64        /* trellis frames a window (256 symbols) */
#define V92D_SL_TEST  192       /* symbols tested (trn.rb holds the last 256) */
#define V92D_SL_TRIES 4         /* rises in a row that no numbering explains before the level is the calm one */
/* (#150) The test sets every numbering of the data frame's 12 against the
 * one in use (V92D_SL_MIN to V92D_SL_MAX symbols away), each of those the
 * fit cannot tell apart (4 or 8 symbols apart, the intervals they swap
 * on the same constellations) fitted once. The best is a slip only when
 * it fits under 7/8 of every numbering it can be told from; of those it
 * cannot be told from, the one nearest the numbering in use is taken (a
 * sample, not five). What the fit cannot tell (a move of 4 or 8 where
 * every interval of the same parity uses one constellation) the bits
 * watch tries (sup92d.c) */
#define V92D_SL_MIN   (-5)
#define V92D_SL_MAX   6
typedef struct {
    uint32_t err_prev;          /* dec.err_avg after the last symbol */
    uint32_t sum;               /* the window's gains so far */
    uint32_t calm;              /* the calm level of a window's mean gain a frame, Q4; 0: none yet */
    uint32_t bad_seen;          /* dec.bad_frames at the last window's end */
    uint16_t n;                 /* trellis frames in the window so far */
    uint16_t hold;              /* symbols before the next test (after the start or a repair) */
    uint8_t  tries;             /* rises in a row that no numbering explained */
    uint8_t  pad[3];
} v92slip_t;

/* (#150) The PCM upstream's bits watch, data mode, always on (v92_p34d.c
 * hd_*; the rule is the supervisor's, modem/sup92d.c). A slip can leave
 * the decoder out of step with the data frames (12 symbols) while it stays
 * in step with the trellis frames (4): a hole of 160 samples (a lost packet
 * of 20 ms, no fill) moves the numbering by 4 (mod 12), and where every
 * interval uses one constellation (44000 bit/s: LC 56, M0 54) the decoder's
 * points and its error stay as they were, its moduli nearly always in
 * range (a frame flagged a second); only the bits are wrong. So the
 * delivered bits are watched for what HDLC (V.42's LAPM) cannot send: a
 * run of 7 to 14 ones (bit stuffing leaves at most 5 in a frame, 6 in a
 * flag; 7 and more ending an abort, 15 and more a marking idle). Random
 * bits bring one such run in some 256. Armed by a second with HDLC's fill
 * (V92D_HD_FILL flags or more in a row, a zero shared or two between) and
 * no such run. A start-stop link never arms: its stop and start bits put a
 * run of ones between any two runs of 6 (two such in a row at the most),
 * and its characters 0xFC to 0xFF bring runs of 7 to 9 that could pass for
 * garble at full load. That fill, or a marking idle (V92D_HD_MARK ones), is
 * a sign of life that random bits do not give. Per second (8192 samples):
 * garbled when armed, no sign of life, and one such run or more in every
 * V92D_HD_GARBLED bits. Started again at each data mode. It takes the
 * decoder's data frames whole (v92_dec_set_frame), 32 bits to a word: only
 * a word's first zero and the zeros with 6 ones before them in it are
 * looked at one by one (hd_word). Its cost (ARMv5, cost-check's qprof
 * count of cost-v92a, 34666 bit/s): 0.67 % of the call's (some 200k
 * instructions a second, about 6 a bit), where the first version, a bit
 * at a time in put_data, took 1.48 %. The decoder's descrambler working a
 * frame at a time (v90_descramble_gpa_bits), which came in with it, saved
 * 0.70 %: cost-v92a went from 29478774 to 29467736 with the two. */
#define V92D_HD_FILL      4     /* flags in a row, contiguous: fill */
#define V92D_HD_MARK      32    /* ones in a row: a marking idle */
#define V92D_HD_GARBLED   1024  /* bits per illegal run at most, in a garbled second */
#define V92D_HD_FAR       (-0x40000000)   /* hd.flag_z: no flag for a long time */
typedef struct {
    uint32_t s;                 /* bits delivered this second (high 16: 49152 at most, the
                                   check runs every 8192 samples), the ones in a row
                                   now (low 16; at most 1024 kept at a second's end) */
    int32_t  flag_z;            /* the zero that closed the last flag, counted as s's high
                                   half was then (this second's count; < 0 an earlier one) */
    uint16_t ill;               /* runs of 7 to 14 ones ended this second */
    uint8_t  fill;              /* flags in a row, contiguous (to 255) */
    uint8_t  life;              /* this second: fill or a marking idle */
    uint8_t  filled;            /* this second: fill */
    uint8_t  armed;
    uint8_t  q;                 /* seconds in a row garbled (to 255) */
    uint8_t  pad;
} v92hd_t;

typedef struct {
    v92d_cfg   cfg;
    v92d_state state;
    int        error;
    uint32_t   now, t;              /* sample clock; samples in this state (modem/clock.h) */
    uint32_t   t_trn1d;
    /* transmit */
    v90tx_t    tx;
    v90_jd_t   jd;
    v92_jp_t   jp;
    uint8_t    xjp[9], xsuvd[2][16], xcpd[2][(V92D_SBUF + 7) / 8];
    int        ncpd;                /* bits of our CPd */
    union {
        uint8_t   b[V92D_SBUF];     /* scratch for building sequences (no value kept between calls) */
        struct {                    /* data mode alone (no sequence is built then; started
                                       again at each data mode) */
            v92slip_t slip;         /* (0.9.0, #68) the slip watch (cfg.up_slip) */
            v92hd_t   hd;           /* (#150) the bits watch */
        } dm;
    } sbits;
    /* echo */
    ec_t       ec;
    int        ec_mu;
    int32_t    et_s[2], et_g[2];    /* slow echo tail: low-pass states, coefficients (Q16) */
    int64_t    et_pw;               /* ... and the smoothed power of its two inputs */
    ecdly_t    ecd;                 /* what we sent; ecd.delay is the echo delay in use, given or measured */
    int32_t    base_q4;             /* data mode: the baseline under the caller's symbols, Q4 */
    int16_t    up_eq_q14[V92D_EQ_TAPS];
    int16_t    b1u_fit;             /* (0.9.4) this start-up's B1u gate figure (v92d_up_scale's
                                       fit, of V92D_UP_EST); -1 not measured: before B1u, or the
                                       equalised start. In the hole the taps leave before the
                                       int below: v92d_t keeps its size (v90m_mem_size) */
    int        up_equalized;
    int32_t    up_scale;            /* data mode: what the received samples are multiplied by
                                       before the decoder, Q14: 1 / the caller's gain over
                                       the design, measured on B1u; 0 = not yet (1) */
    union {                         /* (one storage: Phase 3's are not read again once B1u begins) */
        struct { int64_t nz, nq, ne; } p3;      /* TRN1d: residual, quantiser, echo power (and nz_n) */
        struct { uint32_t se2, sq, n, e2, q, has; } dn; /* data mode's noise (v92_p34d.c, dn_watch; 0.8.0):
                                                   this window's sums of the decisions' error squared
                                                   and the quantiser's variance and its symbols; their
                                                   means over the last 0.5 s (Q4), and 1 once there are */
    } acc;
    int32_t    nz_n;
    uint32_t   noise, q_quiet, echo_rms;
    uint32_t   q_trn;               /* smoothed quantiser variance while the caller trains */
    /* receive */
    v92_p6_t   p6;
    int32_t    rev_at;              /* sample of the last reversal, 0 = none */
    int        revs;
    v92_trn_t  trn;
    uint32_t   trn_at;              /* sample at which the training receiver starts, 0 = not armed
                                       (one that falls on 0 at the clock's wrap, every 2^32 samples,
                                       is not armed: that start-up fails on its limit) */
    int        trn_on;              /* 1: v92_trn_tick, 2: data mode (v92_trn_store) */
    int32_t    peak1;               /* v92_trn_peak() of the first TRN1u */
    v92_sgn_t  sgn;                 /* two-level sequences */
    v92_ml_t   ml;                  /* TRN2u modulation */
    int        four;                /* the caller is sending 4-level symbols */
    int32_t    m_trn2u;             /* number of the first TRN2u symbol */
    uint8_t    fbuf[V92D_FBUF];
    int        fn, zeros; seqhunt_t sh;    /* bits collected (0 = hunting), runs */
    int        want;                /* which sequences: 0 Ja, 1 CPt, 2 SUVu / CPu */
    int        after_seq;           /* bits since a sequence was completed, -1 = none yet */
    v92_ja_t   ja;
    v92_cpu_t  cpx;                 /* CPt, later CPu */
    uint8_t    got_ja, got_cpt, got_e1u, got_suvu, got_cpu, got_ack, got_e2u;
    uint8_t    ri_sent, cpd_sent;   /* (cpd_sent 0, 1 or 2) */
    /* (0.9.0, #31) the rate-up after a drop of ours (cfg.rate_up; the rules
     * are the supervisor's, modem/sup92d.c, its constants modem/sup92.h).
     * In what were the ints of the flags above: v92d_t keeps its size */
    uint8_t    up_cause;            /* the cause of our last drop (SUP92_C_*) */
    uint8_t    up_fl;               /* SUP92_F_*: a raise in flight, one not yet judged */
    uint8_t    up_dbl[3];           /* per drop cause: the raise's grace doubled this often */
    uint16_t   up_from;             /* bit/s: the rate before our drops, to come back to; 0 none */
    uint16_t   up_was;              /* bit/s: the rate a raise in flight left */
    uint16_t   up_at, up_raise_at;  /* units of 8192 samples (1.024 s, 16 bits): since when data
                                       mode has measured room (our last move of the rate, or the
                                       last check without room), and the last raise's landing */
    supnote_t  note;                /* the supervisor's decisions for this engine (modem/sup92d.c;
                                       every one since the V.92 stage, #71) */
    uint8_t    sil;                 /* V92D_SIL_*: the silence a caller asked for in this rate
                                       renegotiation (in the hole before t_cpd: no growth) */
    uint32_t   t_cpd;
    uint32_t   t_clear;             /* sample our cleardown began */
    /* design */
    v92_dsn_t  dsn;
    int        dsn_state;           /* 0 idle, 1 running, 2 done; 3 failed: no rate Ja allows
                                       fits (V92_DSN_ERR_RATE; the answerer records it,
                                       modem/ans_v90.c) */
    /* data mode */
    v92_cpd_t  cpd;                 /* what we told the caller to use */
    v92_dec_t  dec;
    int32_t    data_k;              /* next sample (trn.k clock) for the decoder; valid when rx_on */
    int32_t    m_b1u;               /* symbol number of the first B1u symbol */
    int        rx_on;
    int32_t    b1_left;             /* bits of B1u still to come */
    int16_t    b1_bad, b1_bad_tail; /* at most 48 frames × 72 bits */
    int        b1_sym;              /* samples of the first data frame taken, -1: it has been judged */
    int        b1_zero, b1_leads;   /* ... those with Ki = 0; data frames passed over before B1u */
    int        tx_ready, rx_ready;
    int        down_rate, up_rate;  /* bit/s */
    int        in_reneg;
    int16_t    clearing;
    uint8_t    rd_unanswered;       /* V92D_RD_*: our Rd that no Ru answered (0.8.0; with clearing
                                       and on_mild_n, the int that was clearing: no growth) */
    uint8_t    on_mild_n;           /* windows under 13/16 among the last 16 (on_mild; 0.8.0, T21.10) */
    int        reneg_ours;          /* 0 the caller's, 1 ours, V92D_OURS_DROP, V92D_OURS_UP */
    int        renegs;              /* renegotiations completed */
    int        retrain_ours;        /* V92D_RETRAIN: ours, why (WHY_* of callev.h; 0 the caller's) */
    uint8_t    up_floor;            /* the retrain is ours because the upstream did not hold
                                       even the lowest PCM rate in data mode */
    uint8_t    bad_hold;            /* blocks of 10 ms that the frames watch's count still stands
                                       at bad_kept: a silence, and the decoder's memory of it
                                       (v92_p34d.c, quiet_begin) */
    uint8_t    bad_at[2];           /* dec.bad_frames, its low octet, at the last block's end and
                                       the one before's (in what was up_floor's int) */
    tonedet_t  tone_a;              /* Tone A (2400 Hz) watch */
    /* line quality in data mode */
    uint32_t   on_win;              /* the decisions' watch (v92_p34d.c, on_watch): in bits 0:9
                                       the symbols of this window within a quarter of the
                                       spacing of their point, 10:25 one bit per window of the
                                       last 16, 1 = off the points, 26 a window has begun,
                                       27:31 how many of those 16 are off (on_bad; 0.8.0) */
    int8_t     q_bad;               /* seconds in a row with 4 or more bad frames (0 to 2) */
    uint8_t    bad_kept;            /* this second's bad frames of before a silence (255: or more) */
    uint16_t   on_mild;             /* one bit per window of the last 16, 1 = under 13/16 near the
                                       points (on_watch; 0.8.0, T21.10: in what was q_bad's int) */
    uint32_t   bad_seen;
    int        rate_drops;          /* our rate drops so far (a count) */
    /* loss of the upstream signal in data mode, 10 ms blocks */
    uint32_t   sig_ms;              /* mean square of the samples that carried B1u */
    int64_t    cd_acc;              /* sum of squares after the canceller (B1u: its samples) */
    uint32_t   cd_line;             /* ... of the line itself, each square >> CD_LINE_SHIFT */
    int16_t    cd_n;                /* samples in cd_acc */
    uint8_t    cd_quiet;            /* blocks in a row without the caller's signal */
    uint8_t    cd_idle;             /* samples in a row (to 255) in which the line brought the
                                       idle code: no far end, whatever the canceller gives out */
} v92d_t;

/* Returns 0, or -1 if the configuration cannot work (state is V92D_FAILED):
 * a UINFO that Sd cannot carry, or an echo delay beyond V92D_MAX_ECHO_DELAY. */
int     v92d_init(v92d_t *p, const v92d_cfg *cfg);
uint8_t v92d_tick(v92d_t *p, int16_t rx);
/* From data mode: start a rate renegotiation (9.8.1.1). The state leaves
 * V92D_DATA and comes back to it when both directions carry data again.
 * Returns 0, or -1 when not in data mode. */
int     v92d_renegotiate(v92d_t *p);
/* From data mode: clear down (9.11): a rate renegotiation (9.8.1.1) whose
 * CPd, sent on the caller's SUVu, carries drn = 0; over once the caller has
 * acknowledged it (where 9.6.1.1.4 would send Ed), else after 3.5 s; then
 * silence. Ends in V92D_FAILED with V92D_ERR_HANGUP whatever happens. Returns
 * 0, or -1 when not in data mode. */
int     v92d_cleardown(v92d_t *p);
/* From data mode or a rate renegotiation: retrain (9.7.1.1). The state goes
 * to V92D_RETRAIN. Returns 0, or -1 when the call is not that far. */
int     v92d_retrain(v92d_t *p);

/* The caller's gain in data mode (v92_p34d.c, "the caller's gain"): from
 * the V92D_UP_EST samples of t from k0 on (the first symbols of B1u, data
 * frame interval 0 at k0), sliced on m, with eu2 the mean square of u(n)
 * the design expects (linear^2), what the samples are to be multiplied by
 * before the decoder, Q14: 16384 when they are taken as they are. *fit
 * (fit may be NULL): the most of the samples within a quarter of the
 * spacing of their point, at scale 1 or the fine search's best (the B1u
 * gate's figure, V92D_B1U_MIN). Used by
 * v92d_tick; open for the tests. */
int32_t v92d_up_scale(const v92_map_t *m, const v92_trn_t *t, int32_t k0, uint32_t eu2, int *fit);

/* (#150) The slip test's choice (v92_p34d.c slip_test): f[d - V92D_SL_MIN]
 * the fit of the numbering d symbols from the one in use (d = V92D_SL_MIN
 * .. V92D_SL_MAX; numberings the fit cannot tell apart on map m,
 * v92d_same_fit, have the same). Returns the d of the slip, 0 for none.
 * Used by the slip watch; open for the tests. */
int     v92d_slip_pick(const v92_map_t *m, const uint32_t *f);
/* 1 when the fit cannot tell numberings a and b apart on map m (b - a a
 * multiple of 4, and every interval's constellation that of the interval
 * b - a away) */
int     v92d_same_fit(const v92_map_t *m, int a, int b);

#ifdef P34D_TRACE
/* Debug hook for a replay tool (../live/replay.c), called once per sample:
 * the received sample and what the echo canceller left of it. Not compiled
 * into the product. */
void    v92d_trace(const v92d_t *p, int16_t rxs, int16_t x);
/* ... and once per decided training symbol (p->trn.dec_*), with the bit(s)
 * it gave after the descrambler */
void    v92d_trace_sym(const v92d_t *p, int bits);
/* ... and once per sample handed to the data mode decoder */
void    v92d_trace_data(const v92d_t *p, int16_t sample);
/* ... and what goes into the echo canceller's history for the octet just
 * sent: y, or what a recording says was sent (the data of a recorded call
 * is not the replay's) */
int16_t v92d_trace_tx(const v92d_t *p, int16_t y);
#endif

#endif
