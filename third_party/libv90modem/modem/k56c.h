/* K56flex calling side: the client of a K56flex server (Rockwell / Lucent,
 * 1997), from its flagged INFO1a to data mode. Written from
 * docs/history/k56-facts.md and the clean-room spec (x2-k56-gap-spec.md K1
 * to K8); sim/k56call is our test peer of the same side and a check, never
 * a source.
 *
 * Phase 1 (orig.c): V.8bis as the responding station (modem/v8bis,
 * v8bisr_t): the server's CRe or MRe, our CRd, its CL, our MS with the
 * K56flex block (version 2, and version 1 too with V90M_OPT_K56_V1; the
 * law octet for an A-law line only with V90M_OPT_K56_ALAW), its ACK(1).
 * Then V.8 with a CM that offers V.34 and no PCM. Phase 2 is V.34's
 * (p2call) with INFO1c's frequency offset exactly 0x001 (mu-law) or 0x009
 * (A-law: bit 3); an INFO1a whose offset has bit 0 is the server's K56flex
 * (bit 2: A-law), and the union goes to this engine. A NAK, no CRe within
 * V.8's own wait, or an INFO1a without the flag: V.34 (or V.90) as before.
 * With both x2 and K56flex offered, K56flex by V.8bis first, then x2 by
 * its CM and marker [OURS].
 *
 *   K56CL_TRAIN  the server's training (k56-facts.md "Training down"):
 *                silence 1, R1 (the first loud symbol after 32 ms of
 *                silence), TRN1A (our robbed-bit measure: a symbol of the
 *                6-cycle whose octet never has its last bit clear), TRN1B
 *                (or not: spec K6; told by its six levels against TRN1C's
 *                one), TRN1C (the pad, from its one level 0x4f against
 *                the pads' gains; our measure of the line from its
 *                spread), Js (its even signs descrambled, GPA, until 0x89b0,
 *                or 0x8990: a real server's to a client that asked by
 *                INFO1c alone, k56-facts.md K3; then our Phase 4 is on 4
 *                points)
 *                -> our upstream: S, S-bar, PP, TRN (4000 symbols, 4
 *                points, GPC), J24 (0x89b0 and the octet: robbed symbols,
 *                pad) until its R2; then J', TRN (1280, 16 points), MP
 *                (type 0: our upstream, our rate code, mask, asymmetric; on
 *                16 points after Js 0x89b0, 4 after 0x8990)
 *                until its MP, MP' until its MP', E
 *                silence 2, R2, TRN2A and MARK (16 descrambled ones, then
 *                16 zeros), TRN2B, MP, MP', E (two scrambled bits a symbol
 *                on the pad's 4 levels): its MP, Type 0 or Type 1 (a real
 *                server's, all-zero coefficients; taken as our precoder), by
 *                its frame sync and CRC; its E as 24 ones in a row after its MP: the data
 *                start, wherever it falls on the grid (spec K2, Review
 *                Focus 2)
 *   K56CL_START  B1 down (6 frames of ones, through k56dec) and up
 *   K56CL_DATA   data both ways: the downstream through modem/k56dec
 *   K56CL_ENDED  see error
 *
 * Every segment end is taken from the signal (its level, its scrambled
 * bits), never from a length, but TRN1A's and R's (fixed in every
 * profile). Both of our server's profiles (SM56's, a real server's) and a
 * training without TRN1B are followed. Our receiver takes the server's
 * octets as the codec gives them (a 4-wire path, as modem/x2c: no echo
 * canceller, equaliser or timing recovery; docs/limits.md "K56flex
 * (calling)").
 *
 * Our rate code: the highest under max_rx_bps whose constellation's
 * levels, as they arrive behind the pad, are 8 sigma of TRN1C's spread
 * apart [OURS]; our upstream at most what that measure of the line gives
 * (v34up_rate_n), as the server caps its own. In data mode a downstream
 * quiet (under RMS 64) for 250 ms ends the call (K56C_ERR_CARRIER: at the
 * top rates silence decodes as frames, so the frame watch alone misses
 * it). Not here (docs/limits.md): our rate renegotiation and our retrain;
 * a server's renegotiation or retrain ends the call.
 *
 * One linear sample in, one out, 8 kHz. Fixed point, no allocation. */
#ifndef V90D_MODEM_K56C_H
#define V90D_MODEM_K56C_H
#include <stdint.h>
#include "info.h"
#include "seqhunt.h"
#include "v34mod.h"
#include "v34mp.h"
#include "k56dec.h"
#include "../v34/v34.h"
#include "../v90/v90_scr.h"

/* options (orig_cfg.opts, from V90M_OPT_K56_*; K56C_OPT_V1_ONLY is the
 * tests' own: our MS selecting version 1 alone) */
#define K56C_OPT_V1      0x10u  /* V90M_OPT_K56_V1: version 1 offered too */
#define K56C_OPT_ALAW    0x20u  /* V90M_OPT_K56_ALAW: K56flex on an A-law line */
#define K56C_OPT_V1_ONLY 0x40u  /* tests only: version 1 alone */
#define K56C_OPT_SIGN_FLIP 0x80u    /* tests only: our decoder's data sign the other way */
#define K56C_OPT_58_60   0x100u /* V90M_OPT_K56_58_60: ask 58000 / 60000 (our own pair's) */

/* INFO1c's frequency offset from a K56flex client (k56-facts.md "Phase 2") */
#define K56C_INFO1C_MU   0x001
#define K56C_INFO1C_ALAW 0x009

typedef struct {
    int      level;             /* nominal transmit RMS, sample units */
    int      alaw;              /* the server's INFO1a said A-law (its offset's bit 2) */
    unsigned opts;              /* K56C_OPT_* */
    int      version;           /* the version our MS selected */
    int      rtd;               /* Phase 2's round trip, samples */
    int      sym_rate;          /* the upstream's symbol rate (INFO1a) */
    int      tx_hi_carrier, tx_preemph, tx_pwr_red;     /* our transmitter (INFO1a) */
    int      md_len;            /* the server's MD, 35 ms units */
    int      max_tx_bps, max_rx_bps;
    int    (*getbit)(void *user);
    void   (*putbit)(void *user, int bit);
    void    *user;
} k56c_cfg;

typedef enum {
    K56CL_TRAIN, K56CL_START, K56CL_DATA, K56CL_ENDED
} k56cl_state;

enum {
    K56C_OK = 0,
    K56C_ERR_TRAIN,             /* no R1 within 3 s of INFO1a, or no Js within 10 s of R1 */
    K56C_ERR_R2,                /* no R2 within 4 s of our first J24 */
    K56C_ERR_MARK,              /* no TRN2A / MARK within 5 s of R2 */
    K56C_ERR_MP,                /* no MP from the server within 8 s of TRN2B, or one we cannot use */
    K56C_ERR_E,                 /* no E from the server within 8 s of its MP */
    K56C_ERR_B1,                /* the server's B1 decoded wrong (more than 1 bit in 8) */
    K56C_ERR_CARRIER            /* in data mode, more than 1 frame in 8 lost over 250 ms, or the
                                   downstream quiet for 250 ms */
};

typedef struct {
    k56c_cfg    cfg;
    k56cl_state state;
    int         error;
    int32_t     now, t;
    /* ---- upstream ---- */
    v34mod_t    mod;
    v34_tmod_t  tmod;
    int         us; int32_t un;     /* upstream signal (k56c.c U_*), symbols in it */
    int         r2_seen;            /* the server's R2: our J24 ends at its next word */
    uint8_t     mpbits[V34_MP0_BITS]; int mpn, mp_ack;
    v34_mp_t    mp;                 /* ours */
    int32_t     g16;
    v34_params_t tpar; v34_tx_t vtx; int32_t tx_dg;
    int         tx_ready, up_bps;
    int         p4_16;              /* the server's Js was 0x89b0: our Phase 4 on 16 points (0x8990: 4) */
    int64_t     q_pw; int32_t q_n, q_blocks;    /* the downstream's level in data mode (its loss) */
    /* ---- downstream ---- */
    int         ds;                 /* downstream part (k56c.c D_*) */
    int32_t     s;                  /* symbols received since x2c_init */
    int32_t     sil, quiet;         /* silent symbols in a row */
    int32_t     r1_at, grid0, trn1c_at, r2_at, trn2a_at, trn2b_at, data_at, js_at;   /* (s units, -1 none) */
    int32_t     trn1c_n;            /* TRN1C's length as received (12000 and more: a real server's) */
    int         js_words;           /* the server's J words (32 symbols) to its silence 2 */
    int32_t     js_from;            /* the first Js symbol (s units) */
    int         trn1b;              /* TRN1B was sent */
    int32_t     lsb0[6], lsbn[6];   /* TRN1A: octets with the last bit clear, all, by 6-cycle place */
    int32_t     b_min, b_max;       /* TRN1B's test: the levels of its first 48 symbols */
    int64_t     c_a, c_a2; int32_t c_n;     /* TRN1C's magnitude (unrobbed places): sum, squares */
    int         rbs, pad, line_n, rate;
    uint8_t     octet;              /* our J24's: robbed symbols, pad << 6 */
    v90_scr_t   dscr;               /* the training's GPA, descrambling */
    unsigned    jw;                 /* Js: the last 16 descrambled even bits */
    v90_scr_t   dscr2[2];           /* TRN2A / MARK: descrambling the even and the odd signs, */
    int         ones2[2], zeros2[2];    /* ... for an R2 start a symbol off ([OURS]: an analogue capture) */
    seqhunt_t   sh;
    uint8_t     mpb[V34_MP_MAX_BITS]; int mpbn;     /* the server's MP: Type 0 or Type 1 */
    v34_mp_t    far_mp;
    int         got_mp, got_mpa;
    k56dec_t    dec;
    v90_scr_t   ddscr;              /* the data's GPA, descrambling, fresh at data start */
    uint8_t     fr[K56ENC_N]; int fpos;
    int32_t     dframes, b1_bits, b1_bad;
    int32_t     w_frames, w_bad;
    long        data_frames, data_bad;
    int         connected, down_bps;
} k56c_t;

/* the INFO1c frequency offset our client sends with K56flex agreed */
static inline int k56c_info1c_off(int alaw) { return alaw ? K56C_INFO1C_ALAW : K56C_INFO1C_MU; }
/* the server's INFO1a offset: 1 when it flags K56flex (bit 0) */
static inline int k56c_info1a_k56(int off) { return (off & 1) != 0; }
/* ... and its law: 1 A-law (bit 2) */
static inline int k56c_info1a_alaw(int off) { return (off & 4) != 0; }
void    k56c_init(k56c_t *c, const k56c_cfg *cfg);
int16_t k56c_tick(k56c_t *c, int16_t rx);
/* our upstream is in its Phase 4 (J' sent: TRN, MP, MP', E, data) */
#define K56C_US_PHASE4 7        /* k56c.c's U_TRN16, checked there */
static inline int k56c_in_phase4(const k56c_t *c) { return c->us >= K56C_US_PHASE4; }
/* 1 while user data moves both ways */
static inline int k56c_moving(const k56c_t *c) { return c->state == K56CL_DATA; }
/* one descrambled bit of the server's MP / MP' / E stream into the
 * client's receiver (as the training's TRN2B on feeds it): for the tests
 * of its MP receiver (Type 0, Type 1) without a server that sends them */
void    k56c_p4_bit(k56c_t *c, int bit);
/* the levels' smallest spacing, linear, of rate code rate (1..15) as they
 * arrive behind pad (0..2; the pad model of modem/k56dec): our rate rule's;
 * 0 for none */
int32_t k56c_dmin(int rate, int pad);

#endif
