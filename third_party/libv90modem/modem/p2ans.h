/* V.34 Phase 2 (probing / ranging), ANSWER modem: V.34 11.2.1.2, recovery
 * 11.2.2.2, and the Phase 2 part of a retrain (11.5.2).
 *
 *   INFO0a, Tone A ... (INFO0c and Tone B from the caller) ... Tone A phase
 *   reversal ... the caller's reversal gives the round-trip delay ... our
 *   reversal 40 ms after it, 10 ms more of Tone A, L1, L2 until Tone B is
 *   heard under it ... Tone A for 50 ms, reversal, 10 ms, silence ... the
 *   caller's reversal, its L1 and L2 (analysed) ... Tone A, INFO1c from the
 *   caller, INFO1a.
 *
 * INFO1a is where the answer modem decides: the symbol rate (one for both
 * directions here), the carrier the caller shall use, and the projected
 * call -> answer rate. What the caller's receiver asks of our transmitter
 * (carrier, pre-emphasis filter, power reduction for the chosen symbol rate)
 * is taken from INFO1c and reported in tx_*.
 *
 * x2 (cfg.x2; docs/history/x2-facts.md "Phase 2 marker"): INFO0a says
 * max_sr_diff = 4 and cme, which a U.S. Robotics x2 client reads as an x2
 * server; from the start of our L1 (in the first Phase 2 of the call, not in
 * a retrain's) a receiver hunts for the client's marker,
 * one INFO frame with 7 bits (p2ans_x2_info_frame), sent in place of its L1,
 * L2 and INFO1c. One that checks out, carries 6 in bits 1..3 and begins by
 * 960 ms after the start of our L1 (800 ms after its end) ends Phase 2 in P2N_X2:
 * silent, x2_marker set. Anything else, and the V.34 path goes on as it
 * would without x2: L2 is sent as ever while the receiver listens.
 *
 * Sample-driven: one received sample in, one transmit sample out, 8 kHz.
 * Fixed-point, no allocation. */
#ifndef V90D_MODEM_P2ANS_H
#define V90D_MODEM_P2ANS_H
#include <stdint.h>
#include "dpsk.h"
#include "probe.h"
#include "info.h"

#define P2N_SR_2400 (1 << 0)    /* symbol rate indices of INFO1: 0 = 2400 ... 5 = 3429 */
#define P2N_SR_3000 (1 << 3)
#define P2N_SR_3200 (1 << 4)
#define P2N_SR_3429 (1 << 5)    /* 24000 / 7 (0.8.0 F19): one carrier, 4/7 (1959 Hz) */
/* sr_mask 0: these four, 3429 among them (0.8.0 F19; before it 2400, 3000
 * and 3200). Without P2N_SR_3429 in the mask our INFO0 says neither 3429
 * nor that we may send it (bits 14 and 19 0), as before 0.8.0 */
#define P2N_SR_DEFAULT (P2N_SR_2400 | P2N_SR_3000 | P2N_SR_3200 | P2N_SR_3429)
#define P2N_K56_KEEP 4          /* p2ans_cfg.k56: a K56flex retrain (ans_k56rt) */

typedef struct {
    int level;          /* nominal transmit power: RMS in 16-bit sample units */
    int io_delay;       /* round-trip delay of our own sample path to the line terminals
                           and back, samples (a driver's buffering) */
    int sr_mask;        /* symbol rates INFO1a may select; 0 = P2N_SR_DEFAULT */
    int max_rate;       /* ceiling for the projected call -> answer rate, bit/s; 0 = none */
    int x2;             /* offer x2 (see above): INFO0a bits, and the marker receiver;
                           2: A-law x2, INFO0a bit 21 as well (spec X4) */
    int k56;            /* K56flex was agreed in V.8bis (see above): INFO1a's flag, the nudge;
                           1 on a mu-law line, 2 on an A-law one (0.8.0, spec K7: INFO1c
                           0x009 taken, INFO1a 0x005); with P2N_K56_KEEP or'ed in, a
                           K56flex retrain: 3200 baud whenever INFO1c asks for K56flex */
} p2ans_cfg;

typedef enum {
    P2N_INFO0,          /* INFO0a, then Tone A; waiting for INFO0c and Tone B */
    P2N_WAIT_BREV1,     /* our reversal sent; waiting for the Tone B reversal */
    P2N_REPLY,          /* timed Tone A reversal, 10 ms more */
    P2N_L1, P2N_L2,     /* probing signals; L2 until Tone B is heard */
    P2N_TONE50,         /* Tone A for 50 ms */
    P2N_REV_TAIL,       /* reversal, 10 ms more, then silence */
    P2N_WAIT_BREV2,     /* silent; waiting for the Tone B reversal */
    P2N_PROBE_RX,       /* receiving L1 / L2 */
    P2N_WAIT_INFO1C,    /* Tone A; waiting for INFO1c */
    P2N_INFO1A,         /* sending INFO1a */
    P2N_RT_SILENCE,     /* 11.5.2.1: 70 ms of silence before Tone A (a retrain we begin) */
    P2N_DONE,
    P2N_FAILED,
    P2N_X2,             /* the x2 marker came (x2_marker): silent; the owner goes on as x2 */
    P2N_K56,            /* our INFO1a went out flagged (k56): silent; the owner goes on as
                           K56flex. The point of no return. */
    P2N_REV_CHECK       /* (logically between WAIT_BREV1 and REPLY; appended, so the
                           states' numbers stay) a Tone B reversal heard: is the line
                           silent after it? (spec K5: the caller holds Tone B 10 ms
                           after its reversal, then is silent, V.34 11.2.1.1.3; the
                           start of a repeated INFO0c's burst is not followed by
                           silence) */
} p2ans_state;

enum { P2N_OK = 0,
       P2N_ERR_INFO0,       /* no INFO0c / Tone B */
       P2N_ERR_REV,         /* the Tone B phase reversals never came */
       P2N_ERR_INFO1C,      /* no INFO1c, retrains used up */
       P2N_ERR_NO_RATE,     /* INFO1c leaves no symbol rate we implement */
       P2N_ERR_TIME };      /* the exchange ran past P2N_EXCHANGE_MS */

/* A caller that repeats INFO0c keeps taking WAIT_BREV1 back to INFO0, which
 * starts that state's own limit again: the exchange as a whole has this
 * long from p2ans_init, p2ans_init_retrain or a counted restart (restarts,
 * retrains). Far above a normal Phase 2 (3 to 5 s). */
#define P2N_EXCHANGE_MS 60000

#define P2N_MAX_RETRAINS 2      /* retrains p2ans begins by itself before giving up */
/* a Tone B reversal is taken when the power after it is at most 1 / this of
 * Tone B's before it (spec K5: 0.5 % after a real reversal, 70 to 95 % after
 * the false ones of an MT5634MU) */
#define P2N_REV_RATIO 8

/* spec K5's check (P2N_REV_CHECK): the power at 1200 Hz in 40-sample
 * blocks (6 cycles of Tone B, 9 of the guard tone, 12 of Tone A: our own
 * echo adds nothing), summed as each completes. It lives in the place of
 * the probing analyser (p2ans_t.pr), which is idle from INFO0 to our
 * Tone A reversal's reply and set up again before L1 (answer_t keeps its
 * size, 0.8.0). */
#define P2N_REV_BLK 40
#define P2N_REV_NBLK 4
typedef struct {
    uint32_t ph;                    /* 1200 Hz */
    int32_t  re, im, n;             /* the block being summed, its samples */
    int64_t  blk[P2N_REV_NBLK];     /* the last blocks' power ... */
    int32_t  blk_end[P2N_REV_NBLK]; /* ... and the sample each ended on */
    int32_t  bi;
    int64_t  tb_pow;                /* Tone B's: the last block ended before its reversal */
    int64_t  chk; int32_t chk_n;    /* the blocks after it, in the window */
    int32_t  chk_from;              /* the window's first sample */
    int32_t  rev_line;              /* the reversal at the line (our input) */
    int32_t  tb_from;               /* a repeated INFO0c ended here: Tone B is heard afresh from it */
} p2n_rev_t;

typedef struct {
    p2ans_cfg   cfg;
    p2ans_state state;
    int         error;
    int32_t     now, t;             /* sample clock; samples in the current state */
    int32_t     t_x;                /* samples since the exchange began (P2N_EXCHANGE_MS) */
    dpsktx_t    tx; dpskrx_t rx;
    probetx_t   ptx;
    union { proberx_t prx; p2n_rev_t rev; } pr;     /* the probing analyser, or K5's check */
    int         probing;            /* 0 none, 1 L1, 2 L2 */
    info0_t     info0c; int got0c, resend, n_info0a;
    info1d_t    info1c;             /* INFO1c has the layout of V.90's INFO1d */
    info1a_t    info1a;             /* as sent */
    int32_t     act_at, a_rev_line, probe_from, tone_since, tone_b_at;
    int32_t     rtd;                /* round-trip delay estimate RTDEa, samples */
    int         tone_blocks;
    int         retrains;           /* begun by p2ans itself (11.2.2.2.4) */
    int         restarts;           /* returns to 11.2.1.2.3 (11.2.2.2.2, 11.2.2.2.3) */
    int         snr[PROBE_NBIN + 1];        /* per 150 Hz bin, 0.1 dB */
    int         rx_level[PROBE_NBIN + 1];
    /* ---- the outcome, valid in P2N_DONE ---- */
    int         sym_idx;            /* symbol rate index for both directions: 0, 3, 4 or 5 */
    int         sym_rate;           /* 2400, 3000, 3200 or 3429 */
    int         rx_hi_carrier;      /* call -> answer carrier (our choice, INFO1a bit 25) */
    int         rx_snr_db10;        /* projected receiver SNR at that symbol rate, 0.1 dB */
    int         tx_hi_carrier;      /* answer -> call: what INFO1c asked for */
    int         tx_preemph;         /* pre-emphasis filter index 0..10 */
    int         tx_pwr_red;         /* power reduction, dB */
    int         md_len;             /* the caller's MD, units of 35 ms */
    int         x2_marker;          /* the marker's 7 bits (0x00..0x7f) in P2N_X2, else -1 */
    int32_t     x2_until;           /* a marker frame may begin until this sample; -1 = off */
    int         x2_hunt;            /* cfg.x2 in the first Phase 2 of the call: not in a
                                       retrain's (p2ans_init_retrain, or one begun here) */
    int         k56;                /* 1 when INFO1a went out flagged (0x001) */
    int info1a_tries;  /* INFO1a copies sent in this exchange */
    int info1a_bursts; /* INFO1a bursts sent for this INFO1c wait */
    int info1a_synth;  /* 1 when the answer was synthesized (no INFO1c heard) */
    int info1a_lead;   /* 1 while a tone lead is up before the next copy */
} p2ans_t;

void    p2ans_init(p2ans_t *p, const p2ans_cfg *cfg);
/* Phase 2 of a retrain, after the 70 ms of silence (11.5.2.1, 11.5.2.2):
 * Tone A at once, no INFO0 exchange unless the caller sends INFO0c. info0c
 * is the caller's INFO0c of the first Phase 2 (it is not sent again). */
void    p2ans_init_retrain(p2ans_t *p, const p2ans_cfg *cfg, const info0_t *info0c);
int16_t p2ans_tick(p2ans_t *p, int16_t rx);
/* An x2 client's marker frame, as the line carries it (600 bit/s DPSK, one
 * bit per element, 1 = reversal): 2 lead-in ones, fill 1111, sync 01110010,
 * the 7 bits of marker7 LSB first, their INFO CRC LSB first, fill 1111.
 * Returns the count, P2N_X2_FRAME_BITS. For the tests and the simulated
 * client. */
#define P2N_X2_FRAME_BITS (2 + 4 + 8 + 7 + 16 + 4)
int     p2ans_x2_info_frame(uint8_t marker7, uint8_t *bits);

/* K56flex: a measured frequency offset (0.02 Hz units, -512 = none) as
 * INFO1a carries it in an agreed call that stays V.34: one ending in binary
 * 01 (which the client reads as K56flex) moved one step toward zero. */
int     p2ans_k56_nudge(int off);

/* V.34 Tables 1 and 2 for a symbol rate index: the rate, and the carrier as
 * the ratio num/den of it. Returns 0 for an index outside 0..5. */
int     v34_symbol_rate(int idx);
void    v34_carrier(int idx, int hi, int *num, int *den);

#endif
