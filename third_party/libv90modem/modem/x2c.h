/* x2 calling side: the analogue client of an x2 server (U.S. Robotics,
 * 1997), from the moment V.34's Phase 2 shows an x2 server to data mode,
 * with its rate change and retrains. Written from docs/history/x2-facts.md
 * and the clean-room spec (x2-k56-gap-spec.md X6, X1, X2, X4); sim/x2call
 * is our test peer of the same side and a check, never a source.
 *
 * Phase 1 is V.8 as a V.34 caller whose CM is an x2 client's (v8orig
 * cfg.x2_cm). Phase 2 is V.34's (p2call, INFO0c with bit 18, 3200 baud on
 * the high carrier) up to the server's L1. The server is x2 when its INFO0a
 * has bit 24 (CME; bit 23, x2's "symmetric", only together with it: we are
 * analogue; x2c_server_is_x2); on an A-law line only with
 * V90M_OPT_X2_ALAW and the server's bit 21. Then, in place of our L1, L2
 * and INFO1c:
 *
 *   X2CL_MARK_WAIT  silent until 170 ms after the server's L1 began
 *   X2CL_MARKER     the marker: one INFO frame of 7 bits, 0x4d (high carrier,
 *                  index 6, 3200 baud), 600 bit/s DPSK on 1200 Hz, built by
 *                  p2ans_x2_info_frame; 70 ms of silence after its last bit
 *   X2CL_P3         up: S, S-bar, PP, TRN (6400 symbols, 4 points), J (16
 *                  points asked: 0x89b0's bits) at 3200 baud on 1920 Hz,
 *                  GPA, until the server's preamble has been there 150 ms;
 *                  down: the server's script from its preamble (x2-facts.md
 *                  "Phase 3 script"): preamble, TRN (our measure of the
 *                  line: its constant level's spread), J words, ones,
 *                  alignment, each at its fixed place
 *   X2CL_QUIET      up: silent until the server's J words
 *   X2CL_P4         up: S, S-bar, TRN (512 symbols on 4 points, to 5120 on
 *                  16); down: the sync frames in levels A (the pad measured
 *                  on their first 64: the levels A are sent unchanged, so
 *                  they arrive padded)
 *   X2CL_MP         up: our MP (index 1 at the start-up as the Courier's, our
 *                  upstream mask, the pad measured, MD 5) on 16 points until
 *                  a good record with the acknowledge has come, then one MP'
 *                  and E (20 ones); down: the server's record, by its
 *                  fields (x2rec_w0_up_n: the upstream N it allows)
 *   X2CL_START      up: B1 and data at the highest rate of our mask the
 *                  record allows (64 states, non-linear, expanded shaping:
 *                  the record's bits 12-14); down: the first all-ones frame
 *                  after an acknowledged record is the switch (whether our
 *                  E has been heard or not: spec X6, the I-modem does not
 *                  wait), then 680 frames of ones in the data levels
 *   X2CL_DATA       both ways
 *   X2CL_RENEG      our rate change (x2-facts.md "Rate change"): up S, S-bar,
 *                  TRN 512 on 4 points, MP (the new index, mask our rates)
 *                  on 4 points until the records come, MP', E, B1, data;
 *                  down: the marker (each position at its largest level,
 *                  +++--- then ---+++), GPC from zero and the sign positive,
 *                  the records in levels B, a frame of ones, 681 frames of
 *                  ones at the new rate, data
 *   X2CL_RT         a retrain (spec X1, the client's side): ours, 70 ms of
 *                  silence first; the server's Tone B (1200 Hz) answered at
 *                  once. Tone A (2400 Hz with the 1800 Hz guard) until Tone
 *                  B has been there 50 ms and ours 50 ms, our reversal; the
 *                  server's reversal, ours 40 ms after it, 10 ms more,
 *                  silence; its L1; 75 ms after it our marker 0x69 on 2400
 *                  Hz; 70 ms; Phase 3 afresh (index 1, the start-up's)
 *   X2CL_ENDED      see error
 *
 * Our receiver takes the server's octets as the codec gives them: the
 * linear samples of a 4-wire (digital) path, re-coded to G.711 of the
 * line's law and sliced to the levels of the frame (modem/x2demap). It has
 * no echo canceller, no equaliser and no timing recovery: a client for a
 * digital line and our own answerer, the test peer of the plan's D-C2
 * (`[OURS]`, docs/limits.md "x2 (calling)").
 *
 * Our choices where the facts give the server's side only (`[OURS]`): the
 * start-up asks index 1; 2 s into data mode a rate change to the highest
 * index whose levels sit 4 sigma of the decision noise (measured since that
 * data mode began) apart (about 1 in 10^4 at worst) within the ceilings
 * (the record's, max_rx_bps), once a data mode; 31200 up only with X2C_OPT_UP31200 and the line's measure
 * (v34up_rate_n on the TRN's spread); more than 1 in 8 frames of the
 * downstream wrong over 250 ms in data mode, a downstream quiet (under RMS
 * 64) for 250 ms in data mode (at the top rates silence decodes as frames),
 * or more than 1 in 8 frames of a rate change's start segment wrong, is our
 * retrain; at most X2C_RT_MAX retrains a call, either
 * side's, one more ends it. Every wait is bounded (X2C_ERR_*).
 *
 * One linear sample in, one out, 8 kHz. Fixed point, no allocation. */
#ifndef V90D_MODEM_X2C_H
#define V90D_MODEM_X2C_H
#include <stdint.h>
#include "dpsk.h"
#include "info.h"
#include "tonedet.h"
#include "v34mod.h"
#include "x2demap.h"
#include "../v34/v34.h"
#include "../v90/v90_scr.h"

#define X2C_MARKER_BODY 0x4d    /* high carrier, first index 6 (PCM), second 4 (3200 baud) */
#define X2C_RT_BODY     0x69    /* a retrain's: high carrier, first index 4, second 6 (spec X1) */
#define X2C_MARK_MS     170     /* after the server's L1 began (D-Modem's client; x2-facts "Phase 2 marker") */
#define X2C_RT_MAX      2       /* retrains a call, either side's (spec X1) */

/* options (orig_cfg.opts, the V90M_OPT_* they come from) */
#define X2C_OPT_ALAW    0x1u    /* V90M_OPT_X2_ALAW: x2 on an A-law line (spec X4) */
#define X2C_OPT_UP31200 0x2u    /* V90M_OPT_X2_UP31200: 31200 upstream when the record and line allow */

typedef struct {
    int      level;             /* nominal transmit RMS, sample units */
    int      alaw;              /* the line is A-law */
    unsigned opts;              /* X2C_OPT_* */
    int      rtd;               /* Phase 2's round trip, samples */
    int32_t  mark_in;           /* samples from x2c_init until the marker's first sample */
    int      max_tx_bps, max_rx_bps;    /* ceilings, upstream and downstream; 0 none */
    int    (*getbit)(void *user);
    void   (*putbit)(void *user, int bit);
    void    *user;
} x2c_cfg;

typedef enum {
    X2CL_MARK_WAIT, X2CL_MARKER, X2CL_P3, X2CL_QUIET, X2CL_P4, X2CL_MP, X2CL_START, X2CL_DATA,
    X2CL_RENEG, X2CL_RT, X2CL_ENDED
} x2cl_state;

enum {
    X2C_OK = 0,
    X2C_ERR_NO_SCRIPT,          /* no preamble within 6 s of our J, or its J words wrong */
    X2C_ERR_NO_RECORD,          /* no good record within 6 s of our MP, or no acknowledged one
                                   (so no E of ours) within 12 s of it */
    X2C_ERR_RATE,               /* no upstream rate the record allows */
    X2C_ERR_NO_START,           /* no start segment within 3 s of our E */
    X2C_ERR_RENEG,              /* our rate change not back in data mode within 6 s */
    X2C_ERR_RETRAIN,            /* a retrain's exchange failed (no Tone B, reversal or L1 in time,
                                   or the whole exchange past 15 s) */
    X2C_ERR_RETRAINS            /* one retrain more than X2C_RT_MAX was due */
};

/* the client's side of a retrain's exchange (the analogue role of V.90
 * 9.2.2.1; spec X1) */
typedef enum {
    X2CL_RT_SIL, X2CL_RT_TONEA, X2CL_RT_WAIT_REV, X2CL_RT_REV2, X2CL_RT_TAIL, X2CL_RT_WAIT_L1, X2CL_RT_L1,
    X2CL_RT_GAP, X2CL_RT_MARK, X2CL_RT_END
} x2cl_rt_state;

typedef struct {
    x2c_cfg   cfg;
    x2cl_state state;
    int       error;
    int32_t   now, t;           /* samples since x2c_init; in this state */
    int32_t   mk_off;           /* the marker's carrier went off (-1 not yet) */
    dpsktx_t  mk;               /* the start-up marker (1200 Hz); a retrain's Tone A and marker (2400 Hz) */
    /* ---- upstream ---- */
    v34mod_t  mod;
    v34_tmod_t tmod;
    int       us; int32_t un;   /* upstream signal (x2c.c U_*), symbols in it */
    int       reneg_up;         /* our upstream is in a rate change's sequence (4 points) */
    uint8_t   mpbits[104]; int mpn, mp_ack, mps;    /* the MP being sent; MPs sent in this run */
    int32_t   g16;              /* 16-point gain */
    v34_params_t tpar; v34_tx_t vtx; int32_t tx_dg;
    int       up_n;             /* the upstream rate in use, 2400 bit/s units */
    uint16_t  up_mask;          /* the rates our MP offers, bit n - 1 for n x 2400 */
    int       tx_ready;         /* B1 is out: our data goes up */
    int       mp_ever;          /* an MP of ours has gone out in this call */
    /* ---- downstream ---- */
    int       ds;               /* downstream part (x2c.c D_*) */
    int32_t   k;                /* octets since the preamble's first */
    int32_t   j_at;             /* our J began (the preamble is looked for from then) */
    v90_scr_t dscr;
    unsigned  jw; int jw_good;  /* the J word being collected; good ones */
    int64_t   trn_a, trn_a2; int32_t trn_n;    /* the TRN's magnitude: sum, sum of squares, count */
    int       line_n;           /* the upstream N our measure of the line allows */
    int       pad;              /* the pad measured (0, 1, 2) */
    int64_t   pad_e2[3];        /* ... the levels A's slicing error for each pad */
    int32_t   pad_frames;
    x2demap_t dm;
    uint8_t   fr[X2MAP_N]; int fpos;
    uint8_t   rb[96]; int rn, rones;    /* a record being collected; ones in a row */
    int       recs, rec_ack;    /* good records in this run; one with the acknowledge came */
    int       rec_up_n, rec_ceiling;    /* the last good record's fields */
    uint16_t  rec_w0, rec_w1;   /* ... and its words 0 and 1 (v90m_get_x2) */
    int       index;            /* the downstream index in use (or asked) */
    int32_t   start_n, start_bad;       /* the start segment: frames, wrong ones */
    int       start_len;
    int       mark_n;           /* a rate change's marker frames (+++---) seen */
    int       rr;               /* a rate change down: 0 data, 1 marker, 2 records */
    int       rr_base;          /* records before this rate change */
    int       e_sent;           /* our E is out (this run) */
    int       e_due;            /* MP' then E once the MP under way ends */
    int32_t   t_mp, t_e, t_rr;  /* our first MP, our E, our rate change's MP (now's units, -1 none) */
    int32_t   t_data;           /* data mode began (-1 not yet) */
    int       renegs;           /* our rate changes completed */
    int       reneg_tried;      /* this data mode's rate change has been decided */
    int       new_index;        /* the index our rate change asks */
    int32_t   w_frames, w_bad;  /* the data's watch: frames, wrong, this window */
    int64_t   q_pw; int32_t q_n, q_blocks;  /* the downstream's level in data mode: 10 ms
                                   blocks, and quiet ones in a row (its loss) */
    long      data_frames, data_bad;    /* the whole call's data frames down, and wrong ones */
    /* ---- retrains ---- */
    x2cl_rt_state rt;            /* the exchange's step */
    int       retrains, retrains_ours;
    int       rt_answering;     /* the server's Tone B began it */
    int32_t   rt_at, rt_ta, rt_rev1, rt_rev2, rt_l1_on, rt_l1_off, rt_next;
    int64_t   rt_pw; int rt_pn, rt_loud;
    dpskrx_t  rx;               /* Tone B and its reversal */
    tonedet_t tone_b;           /* the server's Tone B in data mode: its retrain */
    int       connected;        /* data mode has been reached this call */
    int       down_bps, up_bps; /* rates in data mode */
} x2c_t;

/* the server's INFO0a, read as an analogue x2 client reads it: 1 when it
 * is an x2 server we may take (bit 24; on an A-law line also bit 21 and
 * X2C_OPT_ALAW in opts), else 0 */
int     x2c_server_is_x2(const info0_t *info0a, int alaw, unsigned opts);
void    x2c_init(x2c_t *c, const x2c_cfg *cfg);
int16_t x2c_tick(x2c_t *c, int16_t rx);
/* data mode: start our retrain (spec X1). 0, or -1 when not in data mode */
int     x2c_retrain(x2c_t *c);
/* data mode: our rate change, max_rx_bps > 0 a new downstream ceiling (0
 * keeps it); the index the rule picks, which may be the one in use. 0, or
 * -1 when not in data mode */
int     x2c_renegotiate(x2c_t *c, int max_rx_bps);
/* 1 while user data moves both ways */
static inline int x2c_moving(const x2c_t *c) { return c->state == X2CL_DATA; }
/* the downstream rate of index n (1..15), bit/s */
int     x2c_index_bps(int n);

#endif
