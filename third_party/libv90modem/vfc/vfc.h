/* v90d/vfc - V.FC (Rockwell V.Fast Class) at 14400 to 28800 bit/s, 3429 baud.
 *
 * Written from our own spec, "V.FC implementation spec for libv90modem"
 * (modem-research, vfc_impl_spec.md, issue #43; cited as "spec n.n"), and
 * its test vectors; V.34's shell mapper (V.34 9.4, ../v34) is reused as the
 * spec says. The rates over 14400 (issue #72) from our own recordings of a
 * Courier's data at each (README.md, "Rates"). No other modem
 * implementation was read: clean room, see README.md.
 *
 * Integer only, no allocation, no globals: every object is a caller-owned
 * struct.
 *
 * UNITS
 *   A data point is a lattice point (x, y), x, y odd in -VFC_LIM..VFC_LIM
 *   (spec 7.4; -7..7 at 14400). The modulator's symbols are complex Q11: a
 *   training symbol j^q is 2048 * j^q; a data point is (x + j y) * u * j^rot,
 *   u the rate's lattice unit, VFC_U at 14400 (spec 7.6). The
 *   modulator's output is in the units of the spec's pulse (heard int16 on
 *   our bench), times the gain given at vfc_mod_init (4096 = 1.0: the level
 *   the Courier accepted in vfc_p9, -17.3 dBm0).
 *   Bits: first in time first.
 */
#ifndef V90D_VFC_H
#define V90D_VFC_H
#include <stdint.h>
#include "../v34/v34.h"
#include "../modem/qamrx.h"
#include "../modem/v34train.h"

/* ---- rates (spec 5.1, 7.1) ------------------------------------------ */

#define VFC_FS          8000
#define VFC_BAUD_NUM    24000       /* symbol rate 24000 / 7 = 3428.571 baud: */
#define VFC_BAUD_DEN    7           /* symbol k at sample 7 k / 3 */
#define VFC_FRAME       8           /* symbols per mapping frame */

/* The data mode's rates (spec 7.1 for 14400; README.md, "Rates", for the
 * rest, as measured). Each symbol carries the trellis's two bits (lo, hi),
 * q Q bits, and the shell bits of its frame: K = kmax or kmax - 1 a
 * mapping frame of 8 symbols, spread over the symbols (vfc_shell_bits).
 * The shell mapper's ring m and the Q bits pick a pair of first-quadrant
 * points, m 2^q + Q of vfc_pts's one list; the coset picks the point of the
 * pair's eight (its two points and their rotations). Every rate's points
 * sit on the same lattice at the same angle, the unit scaled so that the
 * mean power is 14400's at every rate. */
#define VFC_NRATES      7
#define VFC_NPAIRS      96          /* 28800's M 2^q */
#define VFC_LIM         31          /* the largest coordinate of any rate's points */
typedef struct {
    uint16_t bps;
    uint8_t  q;             /* Q bits a symbol: a ring holds 2^q pairs */
    uint8_t  m;             /* the shell mapper's rings */
    uint8_t  kmax;          /* a mapping frame's shell bits: kmax, or kmax - 1 ... */
    uint8_t  e;             /* ... but in frames f with (f + 4) mod 5 < e */
    uint8_t  npairs;        /* m 2^q: pairs 0 .. npairs - 1 of vfc_pts */
    uint8_t  lim;           /* the largest coordinate of its points */
    uint16_t bit;           /* its bit in R and E (spec 6.3) */
    int16_t  u_re, u_im;    /* its lattice unit, Q15 (VFC_U at 14400) */
    uint16_t scale;         /* the unit over 14400's, Q15 */
} vfc_rate_t;
extern const vfc_rate_t vfc_rates[VFC_NRATES];      /* 14400 first, 2400 a step */
extern const vfc_rate_t vfc_3200_14400;
#define VFC_R14400 (&vfc_rates[0])
/* the rate of bps; NULL: none */
const vfc_rate_t *vfc_rate_of_bps(int bps);

/* The line a rate needs, the start-up's estimate of the data mode's SNR
 * (vfc_line_db10): V.34's rule of TRN, 9 dB + 3 dB a bit a symbol
 * (modem/v34up.h V34UP_SNR0_DB10), 21.6 dB at 14400, 34.2 at 28800; dB x 10 */
static inline int vfc_need_db10(int bps) { return 90 + bps * 7 / 800; }
/* The link supervisor's limit for the rate in data mode (modem/sup.c
 * sup_from_vfc): the error's mean where the rate fails, the rule above
 * less V.34's 4.5 dB of slack (modem/v34up.h). 14400's, 17.1 dB, our
 * receiver bears out: on test_rx's line with noise (three seeds, 0.5 dB
 * steps, 251,096 bits each), none wrong at 17.6 dB and over, 28 to 67
 * wrong at 16.4 to 17.3 dB, 0.07 to 6 % at 14.4 to 16 dB. Over 14400 (the
 * line's SNR, three seeds, 0.5 dB steps) errors begin 3 to 5 dB under
 * the need: 21600 at 3.0 (one seed losing step), 16800, 24000, 26400 and
 * 28800 at 4.5, 19200 at 5.0; so there the limit is where they have
 * begun, and the start-up's need keeps 3 dB from them */
static inline int vfc_limit_db10(int bps) { return vfc_need_db10(bps) - 45; }

/* ---- level ------------------------------------------------------------ */

/* The spec's answer tone, -10.2 dBm0 (spec 2), as an RMS: what gain 4096
 * is measured against. A modem sends its answer tone at its configured
 * level, so V.FC's gain is that level * 4096 / VFC_ANS_RMS: every V.FC
 * signal sits under the configured level as the Courier's sit under its
 * answer tone (the ID 11 dB, the 800-baud channel 1.5 dB, the training and
 * the data 7.1 dB). Why: the Courier sends its own that way, and with the
 * ID only 4 dB under the tone it missed a V.32bis start-up once
 * (vfc/README.md, "Level"). The BLERs it counted at the old level were
 * not the level's: they stayed at the new one, and come from the end of
 * the call (vfc/README.md, "Hanging up"). */
#define VFC_ANS_RMS     4873
static inline int vfc_gain_of_level(int level_rms)
{
    int64_t g = (int64_t)level_rms * 4096 / VFC_ANS_RMS;
    return (int)(g > 32767 ? 32767 : g < 0 ? 0 : g);
}

/* ---- scramblers (spec 0) -------------------------------------------- */

/* V.34's polynomials: GPA (answerer, tap 5), GPC (caller, tap 18): V34_GPA,
 * V34_GPC and v34_scr_t. The data-mode convention is V.34's own,
 * o[n] = d[n] ^ o[n-a] ^ o[n-23] (v34_scramble / v34_descramble). The
 * start-up convention (the ID PN, the 800-baud channels, training and
 * sequence 2) scrambles NOT d: */
static inline int vfc_scr_startup(v34_scr_t *s, int d) { return v34_scramble(s, !d); }
static inline int vfc_descr_startup(v34_scr_t *s, int b) { return !v34_descramble(s, b); }

/* ---- constellation, cosets and trellis (spec 7.4, 7.5) --------------- */

typedef struct { int8_t x, y; } vfc_pt_t;

/* the point of pair 0..VFC_NPAIRS - 1 in coset 0..7 (coset = r | s << 1 |
 * p << 2); at 14400 the pair is the ring */
vfc_pt_t vfc_point(unsigned pair, unsigned coset);
/* the coset label of any odd lattice point */
unsigned vfc_coset(int x, int y);
/* the pair of a point (one of the rate with more than this many pairs);
 * -1 for a point in none */
int      vfc_pair(int x, int y);

/* The 32-state trellis in observer form: state bit i - 1 is register wi
 * (i = 1..5). The symbol's Y0 is w1 (bit 0); given the symbol's s and p the
 * next state is
 *   w1' = w2 ^ s,  w2' = w3 ^ s ^ p ^ (Y0 & w1'),  w3' = w4 ^ Y0,
 *   w4' = w5 ^ p,  w5' = Y0,
 * which is spec 7.5's rule
 *   Y0[n] = s[n-1] ^ s[n-2] ^ p[n-2] ^ Y0[n-3] ^ p[n-4] ^ Y0[n-5] ^ (Y0[n-1] & Y0[n-2])
 * (all-zero history = state 0). */
static inline unsigned vfc_trellis_next(unsigned w, unsigned s, unsigned p)
{
    unsigned y0 = w & 1u, w1 = ((w >> 1) ^ s) & 1u;
    unsigned w2 = ((w >> 2) ^ s ^ p ^ (y0 & w1)) & 1u;
    unsigned w3 = ((w >> 3) ^ y0) & 1u, w4 = ((w >> 4) ^ p) & 1u;
    return w1 | w2 << 1 | w3 << 2 | w4 << 3 | y0 << 4;
}

/* the differential value V of a coset label (spec 7.5):
 * V = 2 (s ^ (p & Y0)) + p, Y0 = r ^ s; a 90 degree rotation adds 1 */
static inline unsigned vfc_coset_v(unsigned c)
{
    unsigned r = c & 1u, s = (c >> 1) & 1u, p = (c >> 2) & 1u;
    return 2u * (s ^ (p & (r ^ s))) + p;
}

/* ---- the shell mapper (spec 7.3) ------------------------------------- */

/* V.34's mapper (v34_shell_map, v34_shell_unmap) with the tables of the
 * rate's M rings: only g2, g4, z8 and map.M are set */
void vfc_shell_init(v34_params_t *p, const vfc_rate_t *rate);

/* a mapping frame's shell bits K, f5 its number mod 5 (14400: 17 when f5
 * is 0 or 4, else 18) */
static inline unsigned vfc_frame_k(const vfc_rate_t *r, unsigned f5)
{
    return (f5 + 4u) % 5u < r->e ? r->kmax : r->kmax - 1u;
}
/* the shell bits of symbol i of a frame of K: kmax over the 8 symbols,
 * the first kmax mod 8 one more, a frame of kmax - 1 one fewer in its
 * last (14400: 3 3 2 2 2 2 2 and K - 16) */
static inline unsigned vfc_shell_bits(const vfc_rate_t *r, unsigned i, unsigned k)
{
    return r->kmax / 8u + (i < r->kmax % 8u) - (i == 7u && k < r->kmax);
}

/* ---- data-mode encoder (spec 7.1 to 7.5) ----------------------------- */

typedef struct {
    const v34_params_t *shell;
    const vfc_rate_t *rate;
    v34_getbit_fn get;
    void     *user;
    v34_scr_t scr;
    uint8_t   v;            /* the differential value V of the last symbol */
    uint8_t   w;            /* trellis state (vfc_trellis_next) */
    uint8_t   f5;           /* the next mapping frame's number mod 5 */
    uint8_t   pos;          /* next symbol of pt[]; VFC_FRAME: none buffered */
    vfc_pt_t  pt[VFC_FRAME];
} vfc_enc_t;

/* poly: the transmitter's scrambler (V34_GPA answering). Everything starts
 * at zero: frame 0 (K = kmax - 1), V = 0, the trellis and the scrambler
 * (spec 7.2: any start state). shell (vfc_shell_init for rate) must
 * outlive enc. */
void     vfc_enc_init(vfc_enc_t *e, const v34_params_t *shell, const vfc_rate_t *rate, int poly,
                      v34_getbit_fn get, void *user);
/* the next data point; get() is called for a mapping frame's bits (16 +
 * 8 q + K: 33 or 34 at 14400) at its first symbol, in time order: each
 * symbol's lo, hi, its Q bits from the least significant, its shell bits
 * (R0's from the least significant) */
vfc_pt_t vfc_enc_symbol(vfc_enc_t *e);

/* ---- the 3429-baud modulator (spec 5.1, 7.6) ------------------------- */

/* a data point's lattice unit, 0.210 exp(j 26.5 deg), Q11 */
#define VFC_U_RE 385
#define VFC_U_IM 192
#define VFC_ONE  2048       /* a training symbol's magnitude, Q11 */
#define VFC_MOD_HIST 32     /* symbols kept (>= VFC_PB_TAPS, a power of 2) */
#define VFC_MOD_LEAD 20     /* samples from the first output to symbol 0's centre */

typedef struct {
    int16_t  a[VFC_MOD_HIST][2];    /* symbols, Q11, by index & (VFC_MOD_HIST - 1) */
    uint32_t nsym;          /* symbols pushed */
    uint32_t khi;           /* the newest symbol the next sample uses: floor(3 n / 7)
                               (a Rockwell's clock: floor(77 n / 180)) */
    uint8_t  ph;            /* the next sample's n mod 49 (180) */
    uint8_t  r7;            /* ... and 3 n mod 7 (77 n mod 180) */
    uint8_t  b3200;         /* 3200 baud on 1920 Hz */
    uint8_t  rw;            /* 1: a Rockwell V.FC modem's clock (vfc_mod_rockwell) */
    int16_t  gain;          /* Q12 */
} vfc_mod_t;

/* the modulator from sample 0, symbol 0's centre at sample VFC_MOD_LEAD;
 * gain Q12 (4096: the spec's level) */
void    vfc_mod_init(vfc_mod_t *m, int gain_q12);
/* (0.9.0) at a Rockwell V.FC modem's clock from here, before the first
 * sample: 30800 / 9 = 3422.22 baud on 17600 / 9 = 1955.56 Hz, 539 / 540 of
 * the Courier's 3428.57 and 1959.18 (vfc/README.md, "A Rockwell caller's
 * clock"); the same symbols, its own pulse (a shaped root raised cosine,
 * tools/gen_tabs.py), the same level */
void    vfc_mod_rockwell(vfc_mod_t *m);
/* After init, before the first sample, for overlapping WebTV restarts. */
void    vfc_mod_3200(vfc_mod_t *m);
/* 1: the next sample needs a symbol not yet pushed. A symbol not pushed
 * when its sample comes is zero (a segment's end rings out). */
static inline int vfc_mod_want(const vfc_mod_t *m) { return m->khi >= m->nsym; }
void    vfc_mod_push(vfc_mod_t *m, int re_q11, int im_q11);
void    vfc_mod_push_q(vfc_mod_t *m, unsigned q);            /* j^q */
/* (x + j y) u j^rot, u the rate's unit (VFC_U at 14400) */
void    vfc_mod_push_pt(vfc_mod_t *m, const vfc_rate_t *rate, vfc_pt_t p, unsigned rot);
int16_t vfc_mod_out(vfc_mod_t *m);

/* ---- the 3429-baud start-up's symbols (spec 5.2, 6.2, 6.3) ----------- */

#define VFC_S1_LEN   420        /* S of training 1 */
#define VFC_S2_LEN   256        /* S of sequence 2 */
#define VFC_SBAR_LEN 17
#define VFC_TWO_LEN  256        /* the 2-point segment */
#define VFC_ABS_LEN  1023       /* the absolute segment */
#define VFC_T1_ONES  13824      /* training 1's differential ones (6912 symbols) */
#define VFC_T1_ZEROS_MAX 6588   /* ... and the most zeros after them (the Courier then gives up) */

/* q of the start-up's next symbol (j^q); d: the differential segment's two
 * data bits, the first in bit 0 (ignored before it). Each segment's rule
 * and seeds per spec 5.2; poly V34_GPA (answerer) or V34_GPC (caller) */
enum { VFC_TS_S, VFC_TS_SBAR, VFC_TS_TWO, VFC_TS_ABS, VFC_TS_DIFF };
typedef struct {
    v34_scr_t scr;
    uint16_t  n_s, k;           /* S's length; symbols into the segment (saturates) */
    uint8_t   seg, poly, q;     /* VFC_TS_*; the last symbol's q */
} vfc_trn_t;
void     vfc_trn_init(vfc_trn_t *t, int poly, unsigned n_s);
unsigned vfc_trn_next(vfc_trn_t *t, unsigned d);
/* the symbols before the differential segment */
static inline unsigned vfc_trn_pre(unsigned n_s) { return n_s + VFC_SBAR_LEN + VFC_TWO_LEN + VFC_ABS_LEN; }

/* Our cleardown (v90m_cleardown in data mode), as a Courier sends its own
 * (vfc/README.md, "Hanging up"): VFC_CD_DATA more data symbols, the host's
 * bits going on (V.42's UA gets out), then vfc_cd_q's VFC_CD_LEN symbols
 * on the training's 4 points: VFC_CD_PRE of one pattern (calling: one
 * point; answering: two, 180 degrees apart), VFC_CD_REV more of it
 * reversed, then R with no rate (VFC_RATE_NONE) VFC_CD_RS times on the
 * differential map through t's start-up scrambler (t: the training's
 * transmitter, in its differential segment since sequence 2). Then
 * VFC_CD_TAIL silent symbols, the modulator ringing out, and the end. A
 * Courier hearing it ends the call: it held its carrier about 0.5 s after
 * V.42's DISC and UA, and while it heard our line silent its receiver
 * counted 4 to 7 BLERs a call */
#define VFC_CD_DATA 274         /* 80 ms: a Courier's from its DISC to its cleardown */
#define VFC_CD_PRE  57
#define VFC_CD_REV  8
#define VFC_CD_RS   150         /* 1200 symbols, 350 ms (a Courier's 330 to 385) */
#define VFC_CD_LEN  (VFC_CD_PRE + VFC_CD_REV + 8 * VFC_CD_RS)
#define VFC_CD_TAIL 8
#define VFC_CD_END  (VFC_CD_DATA + VFC_CD_LEN + VFC_CD_TAIL)    /* 1547 symbols, 451 ms */
/* the cleardown's symbol i (i < VFC_CD_LEN) */
unsigned vfc_cd_q(vfc_trn_t *t, unsigned i, int answering);
/* (0.9.0) A rate exchange in data mode, the cleardown's layout with w (an
 * R or an E, B0 sent first) in place of R with no rate: symbol i is the
 * pattern's below VFC_CD_PRE + VFC_CD_REV (vfc_cd_q's), then w's symbol
 * (i - VFC_CD_PRE - VFC_CD_REV) mod 8 on the differential map through t's
 * start-up scrambler. A Courier's answer to ours (vfc/README.md, "A
 * retrain of the Courier's"); our answer to its retrain request (vfc_ans.h
 * VFCA_RN). vfc_cd_q(t, i, a) is vfc_rn_q(t, i, a, VFC_RATE_NONE) */
unsigned vfc_rn_q(vfc_trn_t *t, unsigned i, int answering, unsigned w);
/* The far modem's cleardown heard in data mode (vfc_rx_data), with or
 * without ours under way: our carrier stays on (the host's bits, or ours
 * still going, its R repeated past VFC_CD_LEN) until the far carrier has
 * gone, a 20 ms block under the lost watch's floor (-43 dBm0, our echo
 * cancelled), and VFC_HOLD_TAIL_MS more, or for VFC_HOLD_MS at most from
 * the hearing, then stops. A Courier hanging up sends some 350 ms more
 * after we hear it; while it heard our line silent it counted 2 and 3
 * BLERs (vfc75-courier-calls-1 and -2, 2026-12-09: our carrier gone at
 * the hearing, 0.31 s before its), and #67's 700 ms hold of the host's
 * bits gave 0 (vfc3-*: ours 100 to 115 ms after its, four calls). Ended
 * 30 to 40 ms after its (vfcbye-*, no tail), one call of four had 1 BLER */
#define VFC_HOLD_MS      700
#define VFC_HOLD_TAIL_MS 100
/* (0.9.0) The far modem's retrain request in data mode (vfc/README.md, "A
 * retrain of the Courier's"): its cleardown's pattern (calling: one point,
 * its carrier alone) with no reversal, held until it is answered (25 s and
 * more from a Courier on the bench). vfc_rx_pattern counts the symbols in
 * a row on one point; VFC_RT_DET of them are the request (V.32's 128 T of
 * AA or AC, 7.1; a cleardown's pattern is VFC_CD_PRE long, then reversed) */
#define VFC_RT_DET 128

/* Sequence 2's differential data (spec 6.2): ones1 ones, the message, ones2
 * ones, 01010101, R r_reps times, E e_reps times. R and E as 16 bits, B0
 * (sent first) in bit 0. */
#define VFC_MSG_BLOCKS 6
#define VFC_MSG_BITS   240
#define VFC_RATE_14400 0x88C5u  /* `1010001100010001` */
#define VFC_RATE_ALL   0xFFC5u  /* `1010001111111111` */
#define VFC_E_14400    0x004Au  /* `0101001000000000` */
#define VFC_RATE_NONE  0x8885u  /* `1010000100010001`: no rate, the far modem's
                                   cleardown in data mode (vfc/README.md) */
#define VFC_E_NONE     0x000Au  /* `0101000000000000`: E with no rate (0.9.0), a
                                   Courier's answer to an R with none (vfc/README.md) */
#define VFC_RATE_BITS  0x7740u  /* B6, B8, B9, B10, B12, B13, B14: the rates (vfc_rate_t.bit) */
/* R offering the rates of bits; E naming one rate */
static inline unsigned vfc_r_of(unsigned bits) { return VFC_RATE_NONE | (bits & VFC_RATE_BITS); }
static inline unsigned vfc_e_of(const vfc_rate_t *r) { return 0x000Au | r->bit; }
/* the fastest rate of bits (an R's or several R's in common); NULL: none */
const vfc_rate_t *vfc_rate_best(unsigned bits);
/* The rates (bits) the start-up offers: every rate the line's estimate
 * snr_db10 (vfc_line_db10) meets (vfc_need_db10) under max_bps (0: no
 * ceiling), 14400 always (V.FC has no rate under it: a line too poor for
 * it fails as it would) */
unsigned vfc_rates_for(int snr_db10, int max_bps);
/* The start-up's estimate of the data mode's SNR, dB x 10: the training's
 * error (mse, qamrx's Q16: 65536 is the signal) or our echo left after the
 * canceller (echo, its mean power heard while the far end was silent)
 * against the far signal (far, its mean power while we were silent),
 * whichever is worse (the line's noise is in both); echo < 0: not
 * measured */
int      vfc_line_db10(int32_t mse, int64_t echo, int64_t far);
typedef struct { uint16_t ones1, ones2, r, e, r_reps; uint8_t e_reps; } vfc_seq2_t;
unsigned vfc_msg_bit(unsigned i);                       /* the message's bit i (1 past it) */
int      vfc_seq2_bit(const vfc_seq2_t *c, uint32_t i); /* bit i; -1 past the end */
uint32_t vfc_seq2_len(const vfc_seq2_t *c);
/* 1: r is an R (sync, frame and zero bits right, a rate offered) */
int      vfc_rate_ok(unsigned r);
/* the bit/s an E names; 0: not an E, or not exactly one rate */
int      vfc_rate_e_bps(unsigned e);
/* The far end's message read from its sequence 2's bits (spec 6.2): eight
 * ones and the header, then each record (the 4-bit tag and the 20-bit
 * value, rec[i] = tag << 20 | value as sent, the first bit high) and the
 * header again, six times. n: records read; bad: a header missing between
 * two (the rest not read). Records zero (12.7): six read, every value 0 */
typedef struct { uint32_t hsr, acc, rec[VFC_MSG_BLOCKS]; uint8_t state, n, bits, bad; } vfc_msgrx_t;
void     vfc_msgrx_init(vfc_msgrx_t *m);
void     vfc_msgrx_bit(vfc_msgrx_t *m, unsigned bit);
int      vfc_msgrx_done(const vfc_msgrx_t *m);          /* 1: six read, or a header missing */
int      vfc_msgrx_zero(const vfc_msgrx_t *m);

/* The differential segment received: q in, the two descrambled data bits
 * out (the first in bit 0). The descrambler runs on the line's own bits, so
 * any start: its first 23 bits are not yet right. q_prev: the symbol before
 * the first one put (the last absolute symbol). w: the bits, newest in
 * bit 0 */
typedef struct { v34_scr_t scr; uint32_t w, n; uint8_t q; } vfc_tdem_t;
void     vfc_tdem_init(vfc_tdem_t *d, int poly, unsigned q_prev);
unsigned vfc_tdem_put(vfc_tdem_t *d, unsigned q);

/* ---- the receiver (spec 7.7) ----------------------------------------- */

/* Per sample: vfc_rx_sdet (before the start-up's S-bar) and vfc_rx_tick;
 * on a symbol (vfc_rx_tick returned 1; its number q.nsym - 1) one of
 * vfc_rx_known, vfc_rx_dec4, vfc_rx_data (or qamrx_update with no flags,
 * to keep the grid running) before the next sample.
 *
 * The receiver's frame: a training symbol j^q is received as
 * (1 + j) QRX_REF j^q (modem/qamrx's 4-point grid). Data mode decodes the
 * rate's points (spec 7.4: 14400's 40) at 26.5 degrees in that frame
 * (7.6), the unit the rate's, through a Viterbi decoder on the 32-state
 * trellis (VFC_VIT_DEPTH symbols of delay), the differential decoder (7.5),
 * the inverse shell mapper and the data-mode descrambler of the far
 * transmitter (7.2). */
/* The lock check runs the trellis on the hard decisions, its Y0 register
 * taken from each received point: the state is the received sequence's once
 * every register is known, five symbols and as many more as the AND term
 * (spec 7.5) keeps w2 open, a few in practice */
#define VFC_LOCK_SYMS 16
#ifndef VFC_VIT_DEPTH
#define VFC_VIT_DEPTH 24        /* symbols of decision delay */
#endif

typedef struct {
    qamrx_t   q;
    sdet_t    sd;
    uint8_t   b3200;
    const v34_params_t *shell;
    const vfc_rate_t *rate;     /* data mode's (vfc_rx_data_begin) */
    int64_t   rx_inv;           /* the rate's z conj(RX_U) to Q8 lattice units (vfc_rx.c) */
    v34_putbit_fn put;
    void     *user;
    v34_scr_t scr;              /* the data descrambler (the far transmitter's polynomial) */
    uint8_t   nxt[32][4];       /* vfc_trellis_next(state, s, p), [state][s | p << 1] */
    uint32_t  pm[32];           /* path metrics */
    uint8_t   vprev[VFC_VIT_DEPTH][32];     /* survivors: the state before ... */
    uint8_t   vcc[VFC_VIT_DEPTH][32];       /* ... and the coset taken; */
    uint16_t  vbl[VFC_VIT_DEPTH][8];        /* each coset's nearest point that step, pair << 3 | coset
                                             * (a byte a state: ARMv5 stores halfwords only at an
                                             * address computed, one instruction more each branch) */
    uint8_t   head;             /* the next step's slot */
    uint8_t   nin;              /* steps held, up to VFC_VIT_DEPTH */
    uint8_t   v, have_v;        /* the last decided point's V */
    uint8_t   f5, pos;          /* the mapping frame (mod 5) and its next symbol */
    uint8_t   pair[VFC_FRAME], lohi[VFC_FRAME];
    uint8_t   wh, wn;           /* the trellis state of the hard decisions (the lock check),
                                   and its symbols up to VFC_LOCK_SYMS */
    uint8_t   sync_at;
    int32_t   err_avg;          /* the winning path's metric a symbol, smoothed (256: 1 unit^2) */
    int32_t   sig_avg;          /* the points' power, smoothed, the same units */
    int32_t   err_m;            /* err_avg's mean over about 1024 symbols, x 16 (-1: none yet;
                                   the link supervisor's, as V.34's mse_m: modem/sup.c) */
    uint32_t  viol;             /* hard decisions against the trellis rule (spec 7.5: 0 in lock),
                                   from symbol VFC_LOCK_SYMS of data mode */
    uint32_t  frames;           /* mapping frames decoded */
    uint32_t  shell_bad;        /* ... whose rings are not a codeword of their K */
    uint32_t  bits;             /* bits delivered */
    uint8_t   mute;             /* bits still to deliver as ones: the first symbol's two
                                   (no V before it) and the 23 the descrambler needs */
    /* the far modem's cleardown (vfc_rx_data): watched for VFC_CD_SYMS
     * symbols from each trellis violation */
    uint8_t   far_poly;         /* V34_GPC / V34_GPA: the far transmitter's */
    uint8_t   cd_n;             /* bits through cd since it was armed (saturates) */
    uint16_t  cd_left;          /* symbols still watched; 0: idle */
    int32_t   cd_x, cd_y;       /* the last symbol's point (vfc_rx_put_point's units) */
    vfc_tdem_t cd;              /* the training's differential decoder and descrambler */
    uint64_t  cd_win;           /* its bits, the newest in bit 63 */
    /* (0.9.0) the far modem's pattern (vfc_rx_pattern): the last symbol's
     * point (z / 64) and the symbols in a row on one point */
    int32_t   pat_x, pat_y;
    uint16_t  pat_run;
} vfc_rx_t;
/* the cleardown's watch: some 0.3 s from a violation; its R heard this many
 * times in a row */
#define VFC_CD_SYMS 1024
#define VFC_CD_REPS 3

/* Select 3200 baud on 1920 Hz after init, before listening for S. */
void     vfc_rx_3200(vfc_rx_t *r);
/* far_poly: the far transmitter's scrambler (V34_GPC: the caller); put
 * gets the data bits. shell (vfc_shell_init for data mode's rate) must
 * outlive r */
void     vfc_rx_init(vfc_rx_t *r, const v34_params_t *shell, int far_poly, v34_putbit_fn put, void *user);
/* the S -> S-bar detector (V.34's): 1 once a boundary */
static inline int vfc_rx_sdet(vfc_rx_t *r, int16_t x) { return sdet_tick(&r->sd, x); }
/* on the detector's event: symbol 0 of the receiver is the one whose
 * centre is sym_q1 / 2 symbols after the boundary (2 * 17 + 1: the first
 * symbol after V.FC's S-bar); the AGC from the power heard so far */
void     vfc_rx_sync(vfc_rx_t *r, int sym_q1);
static inline int vfc_rx_tick(vfc_rx_t *r, int16_t x) { return qamrx_tick(&r->q, x); }
/* a known symbol j^q: the loops updated with flags (QRX_*) */
void     vfc_rx_known(vfc_rx_t *r, unsigned q, int flags, int mu_shift);
/* a 4-point decision; returns its q */
unsigned vfc_rx_dec4(vfc_rx_t *r, int flags, int mu_shift);
/* (0.9.0) the far modem's symbol clock against ours, ppm (positive: its
 * symbols longer), as the timing loop's integrator holds it (QRX_TWIDE:
 * +-3348 at most); meaningful once the loop has run on the far's
 * training. A Rockwell V.FC modem's, 3422.22 baud, reads 1855 (vfc/README.md,
 * "A Rockwell caller's clock"); one from VFC_RW_PPM_MIN to VFC_RW_PPM_MAX
 * is taken for it, a Courier's (ours) within some 100 of 0 */
int      vfc_clock_ppm(const qamrx_t *q);
#define VFC_RW_PPM_MIN 1000
#define VFC_RW_PPM_MAX 2700
/* data mode at rate from the next symbol: mapping frame 0 (K = kmax - 1) */
void     vfc_rx_data_begin(vfc_rx_t *r, const vfc_rate_t *rate);
/* a symbol of data mode: the tentative decision for the loops (flags,
 * QRX_DENSE added), the Viterbi decoder for the bits. 1 once the far
 * modem's cleardown is heard: its rate sequence with no rate
 * (VFC_RATE_NONE, VFC_CD_REPS times in a row) on 4-point differential
 * symbols through its start-up scrambler, as a Courier sends it (DG898
 * Function 75, vfc/README.md); 0 otherwise */
int      vfc_rx_data(vfc_rx_t *r, int flags, int mu_shift);
/* (0.9.0) after a symbol's vfc_rx_data or vfc_rx_dec4: the symbols in a
 * row (to 65535; 0: not this one) received within 26.6 degrees of the one
 * before and no more than 9 dB under the training's ring, the far
 * modem's pattern held (VFC_RT_DET). Data at random keeps a run going one
 * symbol in seven or so; vfc_rx_data_begin sets it to 0 */
unsigned vfc_rx_pattern(vfc_rx_t *r);
/* After vfc_rx_pattern, pat_x/y are clipped to +/-16383. Require the
 * same power for the held carrier and for each reversal symbol. */
static inline int vfc_rx_pattern_level(const vfc_rx_t *r)
{
    return r->pat_x * r->pat_x + r->pat_y * r->pat_y >= 2 * 64 * 64 / 8;
}
/* the decoder alone: one point in Q8 lattice units of the rate (x * 256,
 * y * 256) */
void     vfc_rx_put_point(vfc_rx_t *r, int32_t X, int32_t Y);
/* the decisions still held, along the best path (the end of a test) */
void     vfc_rx_flush(vfc_rx_t *r);
/* the equaliser's error against its decisions, dB x 10 (training) */
int      vfc_rx_snr_db10(const vfc_rx_t *r);
/* The link supervisor's figures for data mode (modem/sup.c, sup_from_vfc):
 * vfc_limit_db10 (above), and vfc_dead_db10: under this now, the decoder
 * is out of step with the far signal. At 14400 (VFC_DEAD_DB10) it reads
 * 8.9 to 9.7 dB then; still in step, 14.4 at least; a 4-point signal on
 * its grid, such as a Courier's cleardown, 13.3 to 14. Over 14400, 6.1 dB
 * under the limit as at 14400: test_rx feeds each rate's decoder Gaussian
 * points of its power (a signal it cannot follow), read on average 11.0
 * dB at 14400 and 12.5 to 18.9 over it, each at or under its rate's
 * (peaks 1 to 3 dB over); in step it reads over the limit until errors
 * begin, 3 to 5 dB under the need */
#define VFC_DEAD_DB10   110
static inline int vfc_dead_db10(int bps) { return vfc_limit_db10(bps) - 61; }

/* data mode: the points' power over the decoded path's error, dB x 10 */
int      vfc_rx_data_snr_db10(const vfc_rx_t *r);
/* ... over its mean (err_m); with err_m < 0 (none yet), meaningless */
int      vfc_rx_mean_snr_db10(const vfc_rx_t *r);

#endif
