/* v90d/vfc - V.FC's 800-baud start-up (vfc_impl_spec.md 2-4, 10): the
 * answerer's ID under its answer tone, its start-up after it (silence,
 * marker, probe, the 2400 Hz channel with its message, idle and the frames
 * A0-A6), a receiver for either side's 40-bit frames, and the caller's
 * tables (its 800 Hz, marker, probe and 1025 Hz pulse: vfc_call.c).
 *
 * Every signal is synthesised from the spec's rules (verified live in
 * vfc_p10: CONNECT 14400/VFC); the pulse shapes are the spec's fitted ones
 * (tools/gen_s800.py, vfc_s800_tabs.c). Outputs are Q1 of the spec's units
 * (heard int16; the training's pulse has the same units, so one gain
 * serves all). Integer only, no allocation. */
#ifndef V90D_VFC_S800_H
#define V90D_VFC_S800_H
#include <stdint.h>
#include "vfc.h"

/* ---- the 800-baud modulator (spec 3.4) --------------------------------
 * out[n] = Re{ SUM_k j^q[k] p[n - n_k] }, n_k = 10 k: p a pass-band pulse
 * of 2 half + 1 taps (the carrier folded in: gen_s800.py), n counted from
 * symbol 0's centre. A symbol of VFC_M8_OFF sends nothing. */
#define VFC_M8_OFF 4u
typedef struct {
    const int16_t (*p)[2];
    int32_t  n;                 /* the next sample, from symbol 0's centre */
    int32_t  k_next;            /* the next symbol to push */
    uint8_t  half;
    uint8_t  q[8];              /* symbol k at [k & 7] */
} vfc_m8_t;
void    vfc_m8_init(vfc_m8_t *m, const int16_t (*p)[2], unsigned half, int32_t n_first);
/* 1: the next sample needs symbol k_next first (vfc_m8_push) */
static inline int vfc_m8_want(const vfc_m8_t *m) { return 10 * m->k_next <= m->n + m->half; }
static inline void vfc_m8_push(vfc_m8_t *m, unsigned q) { m->q[m->k_next & 7] = (uint8_t)q; m->k_next++; }
int32_t vfc_m8_out(vfc_m8_t *m);    /* Q1 */

/* ---- the ID under the answer tone (spec 2) -----------------------------
 * From the tone's first sample, added to it: 800 baud on 2000 Hz, the
 * start-up scrambler (GPA) with its register all ones, data ones except
 * the "ROCK" frames from channel bit 2240 (1201 bits) and the 24-bit tail
 * after them. It stops with the tone (the caller just stops calling). */
typedef struct {
    vfc_m8_t  m;
    v34_scr_t scr;
    uint32_t  bit;              /* channel bits sent */
    uint8_t   q;
} vfc_id_t;
void    vfc_id_init(vfc_id_t *s);
int32_t vfc_id_tx(vfc_id_t *s);     /* Q1 */

/* ---- the answerer's start-up after the answer tone (spec 3.2-3.5, 4) ---
 * Samples from its start: 0-759 silence, 760-1559 the marker, 1560-3319
 * the probe, then silence to VFC_A8_CHAN, then the channel on 2400 Hz
 * (symbol k at VFC_A8_CHAN + 30 + 10 k): 81 symbols of alternation, then
 * through the start-up scrambler (GPA, its register continuing from the
 * alternation) the 183-bit message, n_idle ones, A0-A5 x 4 and A6 x 4 with
 * the last copy cut after its bit 38; then nothing. A0's first bit sits on
 * the symbol centred at VFC_A8_CHAN + 1750 + 5 n_idle (n_idle even).
 *
 * VFC_A8_CHAN is spec 3.2's as corrected (2026-12-08): what vfc_p10 sent
 * when it connected with every part synthesised (its capture's tx, sample
 * by sample: test_replay). */
#define VFC_A8_CHAN     3423
#define VFC_A8_FRAMES   7
#define VFC_A8_IDLE_DEF 264         /* n_idle when nothing placed A0 (spec 4.3) */
#define VFC_A8_A0(n_idle) (VFC_A8_CHAN + 1750 + 5 * (int32_t)(n_idle))
#define VFC_A8_T1_AFTER_A0 5628     /* our training 1 after A0 (spec 5.3) */
#define VFC_A8_MARKER   760         /* the marker's first sample (spec 3.2) */
typedef struct {
    vfc_m8_t  m;
    v34_scr_t scr;
    int32_t   n;                /* the next sample, from the start-up's start */
    uint32_t  bit;              /* data bits sent after the alternation */
    int16_t   n_idle;           /* -1: open (ones go on) */
    uint8_t   q;
} vfc_a8_t;
/* the frames A0-A6 as spec 4.2 gives them, the bits vfc_p10 sent (CONNECT
 * 14400/VFC), whatever the caller's frames say: no capture shows a
 * Courier's A frame follow a C frame (vfc-id, team-lead ruling,
 * 2026-12-08). Frame bits 15-39: bit i = frame bit 15 + i */
extern const uint32_t vfc_a8_fixed[VFC_A8_FRAMES];
void    vfc_a8_init(vfc_a8_t *s);
int32_t vfc_a8_tx(vfc_a8_t *s);     /* Q1 */
/* (0.8.13) the marker's first sample `in` samples after the next one
 * (in >= 0: the silence that long; everything after the marker follows
 * it as ever), placed by the caller's 800 Hz reversal (vfc_ans.c
 * rev_tick). Only in the silence: 0 once the marker has begun */
int     vfc_a8_marker_in(vfc_a8_t *s, int32_t in);
/* A0's symbol centred as near as can be to sample a0 (spec 4.3; n_idle
 * even, no less than the idle already sent). Only while n_idle is open:
 * 0 once it is fixed (by an earlier call, or VFC_A8_IDLE_DEF ones sent) */
int     vfc_a8_place_a0(vfc_a8_t *s, int32_t a0);
/* A0's centre, -1 while n_idle is open */
static inline int32_t vfc_a8_a0(const vfc_a8_t *s) { return s->n_idle < 0 ? -1 : VFC_A8_A0(s->n_idle); }
/* 1 once the last symbol's pulse has ended */
static inline int vfc_a8_done(const vfc_a8_t *s) { return s->n_idle >= 0 && s->n > VFC_A8_A0(s->n_idle) + 5590 + 30; }

/* ---- a receiver of 40-bit frames on an 800-baud channel (spec 3.4, 4.1)
 * Mixed down from fc, lowpassed (600 Hz), sampled at the symbol phase of
 * the most energy, differential 4-phase decisions through the step table,
 * descrambled (start-up convention, poly). A frame is 40 bits whose first
 * 15 are the header 001001000011011 and whose bits 23-26 read 0111, at
 * least 40 bits after the last. */
#define VFC_F8_TAPS 21
typedef struct {
    uint32_t  ph, dph;
    int16_t   zr[VFC_F8_TAPS], zi[VFC_F8_TAPS];
    int64_t   e[10];            /* each symbol phase's energy, leaky */
    int32_t   yr, yi;           /* the last symbol's sample */
    uint8_t   pos, p, best, have;
    v34_scr_t scr;
    uint64_t  win;              /* the data bits, the newest in bit 0 */
    uint32_t  nbits;
    uint32_t  since;            /* bits since the last frame's end */
    uint32_t  frame;            /* the last frame's bits 15-39: bit i = frame bit 15 + i */
    uint32_t  nframes;
} vfc_f8rx_t;
void vfc_f8rx_init(vfc_f8rx_t *r, unsigned fc_hz, int poly);
/* 1 when a frame ended with this sample (r->frame) */
int  vfc_f8rx_tick(vfc_f8rx_t *r, int16_t x);
/* vfc_f8rx_tick in two halves: the sample mixed down and lowpassed, then
 * the decision at symbol phase r->p, the phase picked by energy when pick
 * (else r->best is the caller's to set) */
void vfc_f8rx_lp(vfc_f8rx_t *r, int16_t x, int32_t *yr, int32_t *yi);
int  vfc_f8rx_dec(vfc_f8rx_t *r, int32_t yr, int32_t yi, int pick);
/* a frame's step code, its bits 15-17 as a number, bit 15 the low bit:
 * C0 0, C1 5, C2 2, C3 3, C4 7 (spec 4.2, 10 row 5) */
static inline unsigned vfc_f8_step(uint32_t bits) { return bits & 7u; }

/* tables (vfc_s800_tabs.c, tools/gen_s800.py) */
extern const int16_t vfc_id_pb[41][2];
extern const int16_t vfc_a8_pb[61][2];
extern const int16_t vfc_a8_marker[20];
extern const int16_t vfc_a8_probe[160];
extern const int16_t vfc_f8_lp[VFC_F8_TAPS];
/* the caller's (spec 10 rows 2-4): the 1025 Hz channel's pulse at baseband
 * (the carrier applied per sample), m = -30..30; one period each of the
 * 800 Hz, the marker and the probe */
extern const int16_t vfc_c8_g[61][2];
extern const int16_t vfc_c8_tone[10];
extern const int16_t vfc_c8_marker[320];
extern const int16_t vfc_c8_probe[320];

#endif
