/* See x2c.h. Written from docs/history/x2-facts.md and the clean-room spec;
 * no code of D-Modem, courier-emu or cryan209. */
#include <string.h>
#include "x2c.h"
#include "p2ans.h"
#include "clock.h"
#include "pcmenc.h"
#include "probe.h"
#include "v34train.h"
#include "v34mp.h"
#include "v34up.h"
#include "x2rec.h"
#include "x2tab.h"
#include "../v90/v90_pcm.h"

#define MS(ms) ((int32_t)(ms) * 8)
#define MARK_TAIL 60            /* after the frame's last bit has begun: it is out (DPSK_TX_DELAY
                                   and a bit at 600 bit/s, 13.3 samples, with room) */
#define MARK_QUIET_MS 70        /* silence after the marker, then Phase 3 (V.34 11.2.1.1.7's) */
#define SYM 3200                /* x2's upstream: 3200 baud on the high carrier, 1920 Hz */
#define CAR_NUM 3
#define CAR_DEN 5

/* the server's script, octets from its preamble's first (x2-facts.md
 * "Phase 3 script") */
#define K_TRN   363
#define K_JW    (K_TRN + 20004)
#define K_ONES  (K_JW + 1200)
#define K_ALIGN (K_ONES + 6000)
#define K_SYNC  (K_ALIGN + 1152)
#define PRE_MIN 600             /* the preamble: PRE_RUN octets in a row above this (linear);
                                   its levels are 1100 and more even behind 6 dB */
#define PRE_RUN 4
#define J_STOP  1200            /* our J until the preamble has been there 150 ms */
#define JW_MIN  90              /* J words 09B0 of the 99 needed to trust the script's place */

/* our upstream (x2-facts.md "Phase 3 script", "Records", "Rate change") */
#define P3_TRN  6400            /* Phase 3 TRN, 4 points (the Courier's, about 2 s) */
#define P4_TRN  5120            /* Phase 4 TRN, the first P4_TRN4 on 4 points */
#define P4_TRN4 512
#define MP_BITS 104             /* a record of 4 words and 2 zeros */
#define PAD_FRAMES 64           /* sync frames the pad is measured on */
#define START_FRAMES 681
#define RR_FRAMES   (43 * 4)    /* a rate change's records, frames */

/* our bounds and rules [OURS] (x2c.h) */
#define T_PRE_MS    6000        /* the preamble after our J began */
#define T_REC_MS    6000        /* a good record after our first MP */
#define T_START_MS  3000        /* the start segment after our E */
#define T_RENEG_MS  6000        /* a rate change, from our S to data again */
#define T_RT_MS     3000        /* each step of a retrain's exchange */
#define RENEG_AFTER_MS 2000     /* our rate change this far into data mode */
#define WATCH_FRAMES 333        /* 250 ms of frames: more than 1 in 8 wrong is our retrain */
#define RT_GAP_MS   75          /* the server's L1 ended: our marker this much later */
#define T_RT_ALL_MS 15000       /* a retrain's whole exchange, from its start to our marker's end */
#define T_MP_ALL_MS 12000       /* our first MP to our E (an acknowledged record) */
#define QUIET_PW    ((int64_t)80 * 64 * 64)     /* a 10 ms block under RMS 64: quiet */
#define QUIET_BLOCKS 25         /* 250 ms of them in data mode: the downstream is lost */
#define L1_ON ((int64_t)40 * 300 * 300)     /* a 5 ms block louder than RMS 300: L1 */

enum { U_SIL, U_S, U_SBAR, U_PP, U_TRN, U_J, U_TRN4, U_MP, U_E, U_DATA };
enum { D_IDLE, D_LEAD, D_SCRIPT, D_SYNC, D_START, D_DATA, D_MARK, D_RREC, D_RSTART };

int x2c_server_is_x2(const info0_t *a, int alaw, unsigned opts)
{
    /* bit 24 (CME): the PCM direction is the server's. Bit 23 alone is
     * symmetric x2, a digital caller's (spec 3.2): not for us [OURS] */
    if (!a->cme) return 0;
    /* A-law (spec X4): the server's bit 21 (max_sr_diff bit 0) and our option */
    if (alaw) return (opts & X2C_OPT_ALAW) && (a->max_sr_diff & 1);
    return 1;
}

int x2c_index_bps(int n)
{
    x2map_t m;
    x2map_init(&m, n, 0, 0);
    return x2map_bits(&m) * 4000 / 3;
}

static void go(x2c_t *c, x2cl_state s) { c->state = s; c->t = 0; }
static void ugo(x2c_t *c, int us) { c->us = us; c->un = 0; }
static void end(x2c_t *c, int err)
{
    c->error = err; c->state = X2CL_ENDED; c->t = 0;
    c->us = U_SIL; dpsktx_off(&c->mk);
}

void x2c_init(x2c_t *c, const x2c_cfg *cfg)
{
    memset(c, 0, sizeof *c);
    c->cfg = *cfg;
    dpsktx_init(&c->mk, DPSK_FC_B, cfg->level, 0);
    c->mk_off = -1;
    c->t_mp = c->t_e = c->t_rr = c->t_data = -1;
    c->g16 = (int32_t)v34_gain_q14(V34_ENERGY_16PT_Q8);
    tonedet_init(&c->tone_b, TONEDET_1200);
    go(c, X2CL_MARK_WAIT);
}

/* ---- Phase 3 (at the start-up, and afresh after a retrain) ---- */

static void p3_begin(x2c_t *c)
{
    (void)v34mod_init(&c->mod, SYM, CAR_NUM, CAR_DEN, 0, c->cfg.level, 0);
    ugo(c, U_S);
    c->reneg_up = 0; c->tx_ready = 0; c->mps = 0; c->mp_ack = 0; c->mpn = 0;
    c->ds = D_IDLE; c->k = -1; c->j_at = -1;
    v90_scr_init(&c->dscr);
    c->jw = 0; c->jw_good = 0;
    c->trn_a = c->trn_a2 = 0; c->trn_n = 0; c->line_n = 0;
    c->pad = 0; memset(c->pad_e2, 0, sizeof c->pad_e2); c->pad_frames = 0;
    c->fpos = 0; c->rn = 0; c->rones = 0; c->recs = 0; c->rec_ack = 0;
    c->rec_up_n = 0; c->rec_ceiling = 15;
    c->index = 1;
    c->rr = 0; c->mark_n = 0; c->e_sent = 0; c->e_due = 0;
    c->t_mp = c->t_e = c->t_rr = c->t_data = -1;
    c->reneg_tried = 0;
    c->w_frames = c->w_bad = 0;
    go(c, X2CL_P3);
}

/* our upstream offer: every V.34 rate at 3200 baud from 4800 to the top:
 * 28800, or 31200 with the option when our measure of the line gives it;
 * never above the line's N or the host's ceiling */
static uint16_t up_mask(const x2c_t *c)
{
    int top = 12, n;
    uint16_t m = 0;
    if ((c->cfg.opts & X2C_OPT_UP31200) && c->line_n >= 13) top = 13;
    if (c->line_n > 0 && c->line_n < top) top = c->line_n;
    for (n = 2; n <= top; n++) {
        if (c->cfg.max_tx_bps > 0 && n * 2400 > c->cfg.max_tx_bps) break;
        m = (uint16_t)(m | (1u << (n - 1)));
    }
    return m;
}

/* our MP (x2-facts.md "Records", the Courier's fields): word 0 the index
 * we ask, N 13 in bits 6-9 (the Courier's), the pad measured, the
 * acknowledge; word 1 our upstream rates; word 2 0; word 3 MD 5 */
static void build_mp(x2c_t *c, int ack)
{
    uint16_t w[4];
    int n, index = c->reneg_up ? c->new_index : c->index;
    w[0] = (uint16_t)(((index & 15) << 2) | (13 << 6) | ((c->pad & 15) << 11));
    w[1] = c->up_mask;
    w[2] = 0;
    w[3] = 0x0500;
    n = x2rec_build(w, 4, ack, c->mpbits);
    memset(c->mpbits + n, 0, (size_t)(MP_BITS - n));
    c->mp_ack = ack; c->mpn = 0;
}

/* E is out: B1 and data at the highest rate of our offer that the
 * server's record allows (its bits 12-14: 64 states, non-linear, expanded
 * shaping, as x2d expects) */
static void start_up_data(x2c_t *c)
{
    v34_cfg_t vc;
    int n, top = c->rec_up_n > 0 ? c->rec_up_n : 12;
    c->up_n = 0;
    for (n = top > 13 ? 13 : top; n >= 2; n--) {
        if (!((c->up_mask >> (n - 1)) & 1)) continue;
        memset(&vc, 0, sizeof vc);
        vc.symbol_rate = SYM; vc.data_rate = (uint16_t)(n * 2400);
        vc.trellis = V34_TRELLIS_64; vc.expanded = 1; vc.nonlinear = 1; vc.scrambler = V34_GPA;
        if (v34_params_init(&c->tpar, &vc) == 0) { c->up_n = n; break; }
    }
    if (!c->up_n) { end(c, X2C_ERR_RATE); return; }
    v34_tx_init(&c->vtx, &c->tpar, c->cfg.getbit, c->cfg.user);
    c->tx_dg = (int32_t)v34_gain_q14(c->tpar.energy_tx_q8);
    c->tx_ready = 0;
    ugo(c, U_DATA);
}

static void tx_symbol(x2c_t *c, int32_t *re, int32_t *im)
{
    v34_pt_t pt;
    int32_t g = 16384;
    int k;
    *re = *im = 0;
    pt.re = pt.im = 0;
    switch (c->us) {
    case U_SIL:
        return;
    case U_S:
        v34_s((int)c->un, V34_S_LEN, re, im);
        if (++c->un >= V34_S_LEN) ugo(c, U_SBAR);
        return;
    case U_SBAR:
        v34_sbar((int)c->un, re, im);
        if (++c->un >= V34_SBAR_LEN) {
            v34_tmod_init(&c->tmod, V34_GPA, 4);
            ugo(c, c->state == X2CL_P3 ? U_PP : U_TRN4);
        }
        return;
    case U_PP:
        v34_pp((int)c->un, re, im);
        if (++c->un >= V34_PP_LEN) { v34_tmod_init(&c->tmod, V34_GPA, 4); ugo(c, U_TRN); }
        return;
    case U_TRN:
        pt = v34_tmod_trn(&c->tmod);
        if (++c->un >= P3_TRN) { ugo(c, U_J); c->j_at = c->now; if (c->ds == D_IDLE) c->ds = D_LEAD; }
        break;
    case U_J:
        /* J asking for 16 points: x2-facts "Records", the Courier's */
        k = (int)(c->un & 7) * 2;
        pt = v34_tmod_put(&c->tmod, (unsigned)(v34_j16[k] | (v34_j16[k + 1] << 1)));
        if ((++c->un & 7) == 0 && c->k >= J_STOP) { ugo(c, U_SIL); go(c, X2CL_QUIET); }
        break;
    case U_TRN4:
        if (!c->reneg_up && c->un == P4_TRN4) v34_tmod_set_points(&c->tmod, 16);
        pt = v34_tmod_trn(&c->tmod);
        if (!c->reneg_up && c->un >= P4_TRN4) g = c->g16;
        if (++c->un >= (c->reneg_up ? P4_TRN4 : P4_TRN)) {
            c->up_mask = up_mask(c);
            build_mp(c, 0);
            c->mp_ever = 1;
            if (c->reneg_up) c->t_rr = c->now;
            else { c->t_mp = c->now; go(c, X2CL_MP); }
            ugo(c, U_MP);
        }
        break;
    case U_MP: {
        /* 16 points at the start-up, 4 in a rate change (the Courier's) */
        unsigned b = 0;
        int bps = c->reneg_up ? 2 : 4;
        for (k = 0; k < bps; k++) b |= (unsigned)c->mpbits[c->mpn + k] << k;
        pt = v34_tmod_put(&c->tmod, b);
        if (!c->reneg_up) g = c->g16;
        c->mpn += bps;
        if (c->mpn >= MP_BITS) {
            c->mps++;
            if (c->mp_ack) ugo(c, U_E);
            else build_mp(c, c->e_due);         /* one whole MP' once the record is in */
        }
        break;
    }
    case U_E:
        pt = v34_tmod_put(&c->tmod, c->reneg_up ? 3u : 15u);
        if (!c->reneg_up) g = c->g16;
        if (++c->un * (c->reneg_up ? 2 : 4) >= 20) {
            c->e_sent = 1; c->t_e = c->now;
            start_up_data(c);
        }
        break;
    default:    /* U_DATA: B1, then data */
        if (!v34_tx_in_b1(&c->vtx)) c->tx_ready = 1;
        v34_tx_symbol(&c->vtx, &pt, NULL);
        g = c->tx_dg;
        break;
    }
    *re = (pt.re * g) >> 9; *im = (pt.im * g) >> 9;
}

static int16_t tx_sample(x2c_t *c)
{
    if (c->us == U_SIL) return 0;
    if (v34mod_due(&c->mod)) {
        int32_t re, im;
        tx_symbol(c, &re, &im);
        v34mod_put(&c->mod, re, im);
    }
    return v34mod_tick(&c->mod);
}

/* ---- downstream ---- */

/* the descrambled bit of a one-bit-per-octet segment: a positive octet a 0 */
static int dbit(x2c_t *c, uint8_t o) { return v90_descramble_gpc(&c->dscr, (o & 0x80) ? 0 : 1); }

/* a good record by its fields: three words, word 2 zero, an upstream N */
static void rec_bit(x2c_t *c, int bit)
{
    if (c->rn > 0) {
        c->rb[c->rn++] = (uint8_t)bit;
        if (c->rn == X2REC_BITS(3)) {
            uint16_t w[3];
            if (x2rec_parse(c->rb, c->rn, w, 3) == 3 && w[2] == 0 && x2rec_w0_up_n(w[0]) >= 1) {
                c->recs++;
                c->rec_up_n = x2rec_w0_up_n(w[0]);
                c->rec_ceiling = (w[0] >> 2) & 15;
                c->rec_w0 = w[0]; c->rec_w1 = w[1];
                if (w[0] >> 15) c->rec_ack = 1;
                /* the start-up: MP' once acknowledged; a rate change: once in */
                if ((c->rec_ack || c->reneg_up) && !c->e_sent) c->e_due = 1;
            }
            c->rn = 0;
        }
    }
    if (bit) { if (c->rones < 64) c->rones++; return; }
    if (c->rn == 0 && c->rones >= 17) { memset(c->rb, 1, 17); c->rb[17] = 0; c->rn = 18; }
    c->rones = 0;
}

/* the downstream index our rule allows (x2c.h): the highest under the
 * ceilings whose levels sit 4 sigma of the decision noise apart */
static int best_index(const x2c_t *c)
{
    int64_t s2 = c->dm.nerr > 0 ? c->dm.err2 / c->dm.nerr : 0;
    int n, top = c->rec_ceiling > 0 ? c->rec_ceiling : 15;
    if (top > 15) top = 15;
    for (n = top; n > 1; n--) {
        int32_t d = x2demap_dmin(n, c->pad);
        if (c->cfg.max_rx_bps > 0 && x2c_index_bps(n) > c->cfg.max_rx_bps) continue;
        if (d > 0 && (int64_t)d * d >= 64 * s2) return n;
    }
    return 1;
}

static void rt_start(x2c_t *c, int answering);

/* the server's marker frame of a rate change: every position at its
 * largest level in the levels in use, +++--- (last 0) or ---+++ (last 1) */
static int marker_frame(const x2c_t *c, int last)
{
    const uint8_t *rv, *sn;
    int i;
    for (i = 0; i < X2MAP_N; i++) {
        uint8_t o = c->dm.alaw ? (uint8_t)(c->fr[i] ^ 0x2A) : c->fr[i];
        uint8_t lv;
        if (!x2map_list(&c->dm.m, i, &rv, &sn)) return 0;
        lv = x2demap_level(&c->dm, i, o, NULL);
        if (lv != (((i < 3) != last) ? rv[0] : (uint8_t)(rv[0] & 0x7f))) return 0;
    }
    return 1;
}

static void enter_data(x2c_t *c)
{
    c->ds = D_DATA;
    c->dm.err2 = 0; c->dm.nerr = 0;
    c->w_frames = c->w_bad = 0;
}

static void frame_in(x2c_t *c)
{
    uint8_t bits[64];
    int n, i, ones = 0;
    if (c->ds == D_SYNC && c->pad_frames < PAD_FRAMES) {
        /* the pad, from the levels A of the first sync frames: the gain
         * whose levels they sit nearest */
        int m;
        for (m = 0; m < 3; m++) {
            x2demap_t t = c->dm;
            x2demap_set(&t, 1, m, 1);
            for (i = 0; i < X2MAP_N; i++) {
                int64_t e2;
                (void)x2demap_level(&t, i, c->dm.alaw ? (uint8_t)(c->fr[i] ^ 0x2A) : c->fr[i], &e2);
                c->pad_e2[m] += e2;
            }
        }
        if (++c->pad_frames == PAD_FRAMES) {
            c->pad = 0;
            for (m = 1; m < 3; m++) if (c->pad_e2[m] < c->pad_e2[c->pad]) c->pad = m;
            x2demap_set(&c->dm, 1, c->pad, 1);
        }
    }
    if (c->ds == D_DATA && c->state == X2CL_RENEG && c->t_rr >= 0 && marker_frame(c, 0)) {
        /* the server answers our MP: its marker */
        c->ds = D_MARK; c->mark_n = 1;
        return;
    }
    if (c->ds == D_MARK) {
        if (marker_frame(c, 0)) { c->mark_n++; return; }
        if (marker_frame(c, 1)) {
            /* the records from here: GPC from zero, the sign positive, levels B */
            v90_scr_init(&c->dscr);
            x2demap_init(&c->dm, 1, c->pad, 0, c->cfg.alaw);
            c->rn = c->rones = 0; c->rr_base = c->recs;
            c->ds = D_RREC; c->start_n = 0;
        }
        return;
    }
    n = x2demap_frame(&c->dm, c->fr, bits);
    if (n < 0) {
        if (c->ds == D_DATA) { c->w_bad++; c->data_bad++; c->w_frames++; c->data_frames++; }
        else if (c->ds == D_START || c->ds == D_RSTART) { c->start_bad++; c->start_n++; }
        else if (c->ds == D_RREC && ++c->start_n > RR_FRAMES) {
            c->ds = D_RSTART; c->start_n = 0; c->start_bad = 0; c->start_len = START_FRAMES;
            c->index = c->new_index;
            x2demap_set(&c->dm, c->index, c->pad, 0);
            return;
        }
        goto watch;
    }
    for (i = 0; i < n; i++) { bits[i] = (uint8_t)v90_descramble_gpc(&c->dscr, bits[i]); ones += bits[i]; }
    switch (c->ds) {
    case D_SYNC:
        if (ones == n && c->rec_ack && c->rn == 0) {
            /* the switch: the start's first frame (levels A), whether our
             * E has been heard or not (spec X6) */
            c->ds = D_START; c->start_n = 1; c->start_bad = 0; c->start_len = START_FRAMES;
            x2demap_set(&c->dm, c->index, c->pad, 0);
            return;
        }
        for (i = 0; i < n; i++) rec_bit(c, bits[i]);
        return;
    case D_RREC:
        /* the frame of ones after the records: by its ones, or by its place
         * (43 records of 4 frames after the marker, x2-facts.md "Rate
         * change") when it does not decode */
        if (++c->start_n > RR_FRAMES || (ones == n && c->rn == 0 && c->recs > c->rr_base)) {
            /* the frame of ones after the records; then the new rate */
            c->ds = D_RSTART; c->start_n = 0; c->start_bad = 0; c->start_len = START_FRAMES;
            c->index = c->new_index;
            x2demap_set(&c->dm, c->index, c->pad, 0);
            return;
        }
        for (i = 0; i < n; i++) rec_bit(c, bits[i]);
        return;
    case D_START: case D_RSTART:
        if (ones != n) c->start_bad++;
        c->start_n++;
        goto watch;
    case D_DATA:
        c->data_frames++; c->w_frames++;
        if (c->cfg.putbit) for (i = 0; i < n; i++) c->cfg.putbit(c->cfg.user, bits[i]);
        goto watch;
    default:
        return;
    }
watch:
    if ((c->ds == D_START || c->ds == D_RSTART) && c->start_n >= c->start_len) {
        /* a rate change's start, more than 1 in 8 wrong: our retrain (the
         * client's mirror of line C's bad-B1 rule) */
        if (c->ds == D_RSTART && c->start_bad * 8 > c->start_len) { rt_start(c, 0); return; }
        enter_data(c);
        return;
    }
    if (c->ds == D_DATA && c->w_frames >= WATCH_FRAMES) {
        int bad = c->w_bad * 8 > c->w_frames;
        c->w_frames = c->w_bad = 0;
        if (bad && c->state == X2CL_DATA) rt_start(c, 0);
    }
}

static void octet_in(x2c_t *c, uint8_t oct, int16_t rx)
{
    uint8_t o = c->cfg.alaw ? (uint8_t)(oct ^ 0x2A) : oct;     /* the mu-law domain (spec X4) */
    int32_t k;
    switch (c->ds) {
    case D_IDLE:
        return;
    case D_LEAD:
        /* the preamble's first octet: PRE_RUN loud ones in a row (noise on
         * the silence before it does not start the count) */
        if ((rx < 0 ? -rx : rx) < PRE_MIN) {
            c->k = -1;
            if (c->now - c->j_at > MS(T_PRE_MS)) end(c, X2C_ERR_NO_SCRIPT);
            return;
        }
        if (c->k < 0) c->k = 0;
        if (++c->k < PRE_RUN) return;
        c->ds = D_SCRIPT;
        c->k = PRE_RUN - 1;             /* this octet's place in the preamble */
        /* fall through */
    case D_SCRIPT:
        k = c->k++;
        if (k < K_TRN) return;
        if (k < K_JW) {
            /* TRN: one level, the scrambled sign; its spread is the line's noise */
            int32_t a = rx < 0 ? -rx : rx;
            (void)dbit(c, o);
            c->trn_a += a; c->trn_a2 += (int64_t)a * a; c->trn_n++;
            return;
        }
        if (k < K_ONES) {
            int j = (int)(k - K_JW);
            if (j == 0) {
                /* the J words: our Phase 4, and our measure of the line */
                int64_t m = c->trn_n ? c->trn_a / c->trn_n : 0, v = c->trn_n ? c->trn_a2 / c->trn_n - m * m : 0;
                c->line_n = v34up_rate_n(probe_db10(m * m + 1, v > 0 ? v : 1), SYM);
                if (c->state == X2CL_QUIET) { ugo(c, U_S); go(c, X2CL_P4); }
            }
            c->jw |= (unsigned)dbit(c, o) << (j % 12);
            if (j % 12 == 11) {
                if (j / 12 < 99 && c->jw == 0x09B0) c->jw_good++;
                c->jw = 0;
            }
            return;
        }
        if (k == K_ONES && c->jw_good < JW_MIN) { end(c, X2C_ERR_NO_SCRIPT); return; }
        if (k < K_ALIGN) { (void)dbit(c, o); return; }
        if (k < K_SYNC) return;                 /* the alignment: no scrambler */
        c->ds = D_SYNC;
        x2demap_init(&c->dm, 1, 0, 1, c->cfg.alaw);
        c->fpos = 0;
        /* fall through */
    default:
        c->fr[c->fpos++] = oct;
        if (c->fpos == X2MAP_N) { c->fpos = 0; frame_in(c); }
        return;
    }
}

/* ---- retrains (spec X1, the client's side) ---- */

static void rt_start(x2c_t *c, int answering)
{
    if (c->retrains >= X2C_RT_MAX) { end(c, X2C_ERR_RETRAINS); return; }
    c->retrains++;
    if (!answering) c->retrains_ours++;
    c->rt_answering = answering;
    dpsktx_init(&c->mk, DPSK_FC_A, c->cfg.level, 1);
    dpskrx_init(&c->rx, DPSK_FC_B);
    c->us = U_SIL; c->ds = D_IDLE; c->tx_ready = 0;
    c->rt_at = c->now; c->rt_pw = 0; c->rt_pn = 0; c->rt_loud = 0;
    if (answering) { dpsktx_on(&c->mk); c->rt_ta = c->now; c->rt = X2CL_RT_TONEA; }
    else c->rt = X2CL_RT_SIL;
    go(c, X2CL_RT);
}

static int16_t rt_tick(x2c_t *c, int16_t rx)
{
    int ev = dpskrx_tick(&c->rx, rx);
    /* every step has its own bound but L1's end: the whole exchange too */
    if (c->now - c->rt_at > MS(T_RT_ALL_MS)) { end(c, X2C_ERR_RETRAIN); return 0; }
    switch (c->rt) {
    case X2CL_RT_SIL:
        if (c->t >= MS(70)) { dpsktx_on(&c->mk); c->rt_ta = c->now; c->rt = X2CL_RT_TONEA; c->t = 0; }
        break;
    case X2CL_RT_TONEA:
        /* Tone B steady 50 ms, our Tone A 50 ms (V.90 9.2.2.1.3) */
        if (c->rx.carrier && c->rx.steady >= MS(50) && c->now - c->rt_ta >= MS(50)) {
            dpsktx_reverse(&c->mk); c->rt_rev1 = c->now;
            dpskrx_init(&c->rx, DPSK_FC_B);         /* its reversal from here */
            c->rt = X2CL_RT_WAIT_REV; c->t = 0;
        } else if (c->t > MS(T_RT_MS)) end(c, X2C_ERR_RETRAIN);
        break;
    case X2CL_RT_WAIT_REV:
        if (ev & DPSK_EV_REVERSAL) {
            /* ours on the line 40 ms after its, at our port (V.90 9.2.2.1.5) */
            c->rt_next = c->now - DPSK_RX_REV_DELAY + MS(40) - DPSK_TX_DELAY;
            if (c->rt_next <= c->now) c->rt_next = c->now + 1;
            c->rt = X2CL_RT_REV2; c->t = 0;
        } else if (c->t > MS(T_RT_MS)) end(c, X2C_ERR_RETRAIN);
        break;
    case X2CL_RT_REV2:
        if (c->now >= c->rt_next) { dpsktx_reverse(&c->mk); c->rt_rev2 = c->now; c->rt = X2CL_RT_TAIL; c->t = 0; }
        break;
    case X2CL_RT_TAIL:
        if (c->t >= MS(10)) { dpsktx_off(&c->mk); c->rt = X2CL_RT_WAIT_L1; c->t = 0; }
        break;
    case X2CL_RT_WAIT_L1: case X2CL_RT_L1:
        /* the server's L1 by its power in 5 ms blocks */
        c->rt_pw += (int64_t)rx * rx;
        if (++c->rt_pn == 40) {
            int on = c->rt_pw > L1_ON;
            c->rt_pw = 0; c->rt_pn = 0;
            if (c->rt == X2CL_RT_WAIT_L1) {
                if (on && ++c->rt_loud >= 4) { c->rt_l1_on = c->now - 160; c->rt = X2CL_RT_L1; }
                else if (!on) c->rt_loud = 0;
            } else if (!on) {
                c->rt_l1_off = c->now - 40; c->rt_next = c->rt_l1_off + MS(RT_GAP_MS); c->rt = X2CL_RT_GAP;
            }
        }
        if (c->rt == X2CL_RT_WAIT_L1 && c->t > MS(T_RT_MS)) end(c, X2C_ERR_RETRAIN);
        break;
    case X2CL_RT_GAP:
        if (c->now >= c->rt_next) {
            uint8_t bits[64];
            dpsktx_send(&c->mk, bits, p2ans_x2_info_frame(X2C_RT_BODY, bits));
            c->mk_off = -1; c->rt = X2CL_RT_MARK;
        }
        break;
    case X2CL_RT_MARK:
        if (c->mk_off < 0 && !dpsktx_busy(&c->mk)) c->mk_off = c->now + MARK_TAIL;
        if (c->mk_off >= 0 && c->now == c->mk_off) dpsktx_off(&c->mk);
        if (c->mk_off >= 0 && c->now >= c->mk_off + MS(MARK_QUIET_MS)) { c->rt = X2CL_RT_END; p3_begin(c); return 0; }
        break;
    default:
        break;
    }
    return c->state == X2CL_RT ? dpsktx_tick(&c->mk) : 0;
}

/* ---- the engine ---- */

int x2c_retrain(x2c_t *c)
{
    if (c->state != X2CL_DATA) return -1;
    rt_start(c, 0);
    return 0;
}

static void reneg_begin(x2c_t *c, int index)
{
    c->new_index = index;
    c->reneg_up = 1; c->tx_ready = 0; c->mps = 0; c->mp_ack = 0;
    c->e_sent = 0; c->e_due = 0; c->t_rr = -1;
    ugo(c, U_S);
    go(c, X2CL_RENEG);
}

int x2c_renegotiate(x2c_t *c, int max_rx_bps)
{
    if (c->state != X2CL_DATA) return -1;
    if (max_rx_bps > 0) c->cfg.max_rx_bps = max_rx_bps;
    reneg_begin(c, best_index(c));
    return 0;
}

int16_t x2c_tick(x2c_t *c, int16_t rx)
{
    int16_t out = 0;
    uint8_t oct = pcm_encode(c->cfg.alaw, rx);   /* the octet the codec gave */
    c->now = clk_sat_inc(c->now);
    c->t = clk_sat_inc(c->t);
    switch (c->state) {
    case X2CL_MARK_WAIT:
        if (c->now >= c->cfg.mark_in) {
            uint8_t bits[64];
            dpsktx_send(&c->mk, bits, p2ans_x2_info_frame(X2C_MARKER_BODY, bits));
            go(c, X2CL_MARKER);
            out = dpsktx_tick(&c->mk);
        }
        return out;
    case X2CL_MARKER:
        out = dpsktx_tick(&c->mk);
        if (c->mk_off < 0 && !dpsktx_busy(&c->mk)) c->mk_off = c->now + MARK_TAIL;
        if (c->mk_off >= 0 && c->now == c->mk_off) dpsktx_off(&c->mk);
        if (c->mk_off >= 0 && c->now >= c->mk_off + MS(MARK_QUIET_MS)) p3_begin(c);
        return out;
    case X2CL_RT:
        return rt_tick(c, rx);
    case X2CL_ENDED:
        return 0;
    default:
        break;
    }
    /* the server's Tone B, once we have been connected: its retrain */
    if (c->connected && (c->state == X2CL_DATA || c->state == X2CL_RENEG) && tonedet_tick(&c->tone_b, rx)) {
        rt_start(c, 1);
        return c->state == X2CL_RT ? rt_tick(c, rx) : 0;
    }
    /* the downstream's level in data mode (a quiet line decodes as frames
     * at the top rates): 250 ms under RMS 64 is our retrain */
    if (c->ds == D_DATA && (c->state == X2CL_DATA || c->state == X2CL_RENEG)) {
        c->q_pw += (int32_t)rx * rx;
        if (++c->q_n == 80) {
            c->q_blocks = c->q_pw < QUIET_PW ? c->q_blocks + 1 : 0;
            c->q_pw = 0; c->q_n = 0;
            if (c->q_blocks >= QUIET_BLOCKS) { c->q_blocks = 0; rt_start(c, 0); return c->state == X2CL_RT ? rt_tick(c, rx) : 0; }
        }
    } else { c->q_pw = 0; c->q_n = 0; c->q_blocks = 0; }
    octet_in(c, oct, rx);
    if (c->state == X2CL_ENDED || c->state == X2CL_RT) return 0;
    /* our MP' then E, once the MP under way ends (tx_symbol) */
    switch (c->state) {
    case X2CL_P3:
        if (c->ds == D_LEAD && c->now - c->j_at > MS(T_PRE_MS)) end(c, X2C_ERR_NO_SCRIPT);
        break;
    case X2CL_MP:
        if (c->e_sent) go(c, X2CL_START);
        else if (c->t_mp >= 0 && ((c->recs == 0 && c->now - c->t_mp > MS(T_REC_MS)) || c->now - c->t_mp > MS(T_MP_ALL_MS)))
            end(c, X2C_ERR_NO_RECORD);
        break;
    case X2CL_START:
        if (c->ds == D_DATA && c->tx_ready) {
            c->connected = 1; c->t_data = c->now; c->reneg_tried = 0;
            c->down_bps = x2c_index_bps(c->index); c->up_bps = c->up_n * 2400;
            go(c, X2CL_DATA);
        } else if (c->ds != D_START && c->ds != D_DATA && c->t_e >= 0 && c->now - c->t_e > MS(T_START_MS)) {
            end(c, X2C_ERR_NO_START);
        }
        break;
    case X2CL_DATA:
        if (!c->reneg_tried && c->now - c->t_data >= MS(RENEG_AFTER_MS)) {
            int n = best_index(c);
            c->reneg_tried = 1;
            if (n != c->index) reneg_begin(c, n);
        }
        break;
    case X2CL_RENEG:
        if (c->ds == D_DATA && c->tx_ready && c->us == U_DATA && c->index == c->new_index && c->e_sent) {
            c->renegs++; c->reneg_up = 0; c->t_data = c->now; c->reneg_tried = 1;
            c->down_bps = x2c_index_bps(c->index); c->up_bps = c->up_n * 2400;
            go(c, X2CL_DATA);
        } else if (c->t > MS(T_RENEG_MS)) {
            end(c, X2C_ERR_RENEG);
        }
        break;
    default:
        break;
    }
    if (c->state == X2CL_ENDED || c->state == X2CL_RT) return 0;
    return tx_sample(c);
}
