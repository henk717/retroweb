/* See k56c.h. Written from docs/history/k56-facts.md and the clean-room
 * spec; no code of D-Modem, courier-emu or cryan209. */
#include <string.h>
#include "k56c.h"
#include "k56tab.h"
#include "clock.h"
#include "probe.h"
#include "v34train.h"
#include "v34up.h"
#include "pcmenc.h"
#include "p2ans.h"
#include "../v90/v90_pcm.h"

#define MS(ms) ((int32_t)(ms) * 8)
#define SYM 3200

/* the training's levels, magnitude indices (k56-facts.md "Training down") */
#define ONE_MAG 0x4f
static const uint8_t pad2_mag[3][4] = { { 0x2f, 0x45, 0x51, 0x57 }, { 0x35, 0x4d, 0x58, 0x60 }, { 0x3d, 0x54, 0x61, 0x67 } };
static const int32_t pad_gain[3] = { 32768, 23198, 16423 };
#define R_N      288
#define TRN1A_N  16368
#define TRN1B_N  8448
#define J_WORD   0x89b0u        /* our J24, and a Js asking 16 points */
#define J_WORD4  0x8990u        /* a Js asking 4 points (a real server's, K3) */
#define JP_WORD  0x899fu        /* J' */

/* our bounds and choices [OURS] (k56c.h) */
#define SIL_T     200           /* below this (linear) a symbol is silent */
#define SIL_ARM   256           /* silent symbols before R1 or R2 is looked for */
#define B_TEST    48            /* TRN1B's six levels against TRN1C's one, over its first symbols */
#define P3_TRN    4000          /* our Phase 3 TRN ("echo delay + 4000 to 6430 T") */
#define P4_TRN    1280          /* our Phase 4 TRN, 16 points */
#define E_RUN     24            /* the server's E: ones in a row (12 symbols of 2 bits) */
#define B1_FRAMES 6
#define WATCH_FRAMES 250        /* 250 ms of frames */
#define T_R1_MS   3000
#define T_JS_MS   10000
#define T_R2_MS   4000
#define T_MARK_MS 5000
#define T_MP_MS   8000
#define T_E_MS    8000

enum { U_SIL, U_S, U_SBAR, U_PP, U_TRN, U_J24, U_JP, U_TRN16, U_MP, U_E, U_DATA };
typedef char k56c_check_phase4[U_TRN16 == K56C_US_PHASE4 ? 1 : -1];
enum { D_SIL1, D_TRAIN1, D_SIL2, D_TRAIN2, D_P4, D_DATA };

static void end(k56c_t *c, int err) { c->error = err; c->state = K56CL_ENDED; c->us = U_SIL; }

int32_t k56c_dmin(int rate, int pad)
{
    const uint8_t *b;
    int n, k;
    int32_t d = 0;
    if (rate < 1 || rate > K56_NRATES_OURS || pad < 0 || pad > 2 || !k56_bios_any(rate, pad)) return 0;
    b = k56_bios_any(rate, pad);
    n = k56_rate(rate)->M[pad] << (k56_rate(rate)->u - 1);
    for (k = 0; k < n; k++) {
        int32_t a = k56dec_level(pad, b[k]), e, j;
        e = 2 * a;                          /* against its mirror */
        for (j = 0; j < n; j++) {
            int32_t g;
            if (j == k) continue;
            g = k56dec_level(pad, b[j]) - a;
            if (g < 0) g = -g;
            if (g > 0 && g < e) e = g;
        }
        if (d == 0 || e < d) d = e;
    }
    return d;
}

void k56c_init(k56c_t *c, const k56c_cfg *cfg)
{
    memset(c, 0, sizeof *c);
    c->cfg = *cfg;
    c->r1_at = c->grid0 = c->trn1c_at = c->r2_at = c->trn2a_at = c->trn2b_at = c->data_at = c->js_at = -1;
    c->g16 = (int32_t)v34_gain_q14(V34_ENERGY_16PT_Q8);
    c->us = U_SIL; c->ds = D_SIL1;
    c->state = K56CL_TRAIN;
}

/* ---- upstream ---- */

static void ugo(k56c_t *c, int us) { c->us = us; c->un = 0; }

/* Js is in: the robbed symbols, the pad, our measure of the line, our rate
 * and upstream, and our Phase 3 */
static void js_found(k56c_t *c)
{
    int k, num, den, top, r;
    int64_t m, v, s2;
    /* the pad, by TRN1C's level against 0x4f's behind each pad */
    m = c->c_n ? c->c_a / c->c_n : 0;
    v = c->c_n ? c->c_a2 / c->c_n - m * m : 0;
    c->pad = 0;
    if (!c->cfg.alaw) {
        int32_t one = v90_ucode_linear(0, ONE_MAG), best = -1;
        for (k = 0; k < 3; k++) {
            int64_t e = m - (((int64_t)one * pad_gain[k] + 16384) >> 15);
            if (e < 0) e = -e;
            if (best < 0 || e < best) { best = (int32_t)e; c->pad = k; }
        }
    }
    c->octet = (uint8_t)(c->rbs | (c->pad << 6));
    c->line_n = v34up_rate_n(probe_db10(m * m + 1, v > 0 ? v : 1), SYM);
    /* our rate code: under max_rx_bps, the levels 8 sigma apart [OURS] */
    s2 = v > 0 ? v : 0;
    /* 58000 and 60000 (codes 14, 15) only with the option, and where they
     * exist behind our pad (C7) */
    k = (c->cfg.opts & K56C_OPT_58_60) && !c->cfg.alaw ? K56_NRATES_OURS : K56_NRATES;
    top = k;
    if (c->cfg.max_rx_bps > 0) { top = (c->cfg.max_rx_bps - 30000) / 2000; if (top < 1) top = 1; if (top > k) top = k; }
    for (r = top; r > 1; r--) {
        int32_t d = k56c_dmin(r, c->pad);
        if (d > 0 && (int64_t)d * d >= 64 * s2) break;
    }
    c->rate = r;
    /* our MP: type 0, our upstream at most the line's, our rate code, every
     * rate up to it, asymmetric ("Phase 4") */
    memset(&c->mp, 0, sizeof c->mp);
    top = c->line_n < 13 ? c->line_n : 13;
    if (c->cfg.max_tx_bps > 0 && top > c->cfg.max_tx_bps / 2400) top = c->cfg.max_tx_bps / 2400;
    if (top < 1) top = 1;
    c->mp.max_ca = (uint8_t)top; c->mp.max_ac = (uint8_t)c->rate;
    c->mp.rates = (uint16_t)((1u << top) - 1u);
    c->mp.asym = 1;
    v34_carrier(4, c->cfg.tx_hi_carrier, &num, &den);
    (void)v34mod_init(&c->mod, SYM, num, den, c->cfg.tx_preemph, c->cfg.level, c->cfg.tx_pwr_red);
    ugo(c, U_S);
}

static void build_mp(k56c_t *c, int ack)
{
    v34_mp_t m = c->mp;
    m.ack = (uint8_t)(ack != 0);
    c->mpn = 0; c->mp_ack = ack;
    /* (K56flex's rate code may be 15: v34_mp_build_k56) */
    if (v34_mp_build_k56(&m, c->mpbits) < 0) memset(c->mpbits, 0, sizeof c->mpbits);
}

/* the upstream after our E: the rate the server's MP set (its rate_ca, as
 * k56d picks it), 16 states, linear, minimum shaping, GPC (its MP's) */
static void start_up_data(k56c_t *c)
{
    v34_cfg_t vc;
    memset(&vc, 0, sizeof vc);
    vc.symbol_rate = SYM; vc.data_rate = (uint16_t)(c->far_mp.max_ca * 2400);
    vc.trellis = c->far_mp.trellis; vc.expanded = c->far_mp.shaping; vc.nonlinear = c->far_mp.nonlinear;
    vc.scrambler = V34_GPC;
    if (c->far_mp.type) memcpy(vc.h, c->far_mp.h, sizeof vc.h);    /* a Type 1 MP's precoder */
    if (!c->far_mp.max_ca || v34_params_init(&c->tpar, &vc) != 0) { end(c, K56C_ERR_MP); return; }
    v34_tx_init(&c->vtx, &c->tpar, c->cfg.getbit, c->cfg.user);
    c->tx_dg = (int32_t)v34_gain_q14(c->tpar.energy_tx_q8);
    c->up_bps = c->far_mp.max_ca * 2400;
    ugo(c, U_DATA);
}

static void tx_symbol(k56c_t *c, int32_t *re, int32_t *im)
{
    v34_pt_t pt;
    int32_t g = 16384;
    int k;
    unsigned w;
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
        if (++c->un >= V34_SBAR_LEN) ugo(c, U_PP);
        return;
    case U_PP:
        v34_pp((int)c->un, re, im);
        if (++c->un >= V34_PP_LEN) { v34_tmod_init(&c->tmod, V34_GPC, 4); ugo(c, U_TRN); }
        return;
    case U_TRN:
        pt = v34_tmod_trn(&c->tmod);
        if (++c->un >= P3_TRN) { ugo(c, U_J24); c->js_at = c->now; }
        break;
    case U_J24:
        /* J (16 points asked) and the octet, 24 bits least significant
         * first, 2 a symbol, repeated until the server's R2 */
        k = (int)(c->un % 12) * 2;
        w = (unsigned)J_WORD | ((unsigned)c->octet << 16);
        pt = v34_tmod_put(&c->tmod, (w >> k) & 3u);
        if ((++c->un % 12) == 0 && c->r2_seen) ugo(c, U_JP);
        break;
    case U_JP:
        k = (int)c->un * 2;
        pt = v34_tmod_put(&c->tmod, (JP_WORD >> k) & 3u);
        if (++c->un >= 8) { if (c->p4_16) v34_tmod_set_points(&c->tmod, 16); ugo(c, U_TRN16); }
        break;
    case U_TRN16:
        pt = v34_tmod_trn(&c->tmod);
        if (c->p4_16) g = c->g16;
        if (++c->un >= P4_TRN) { build_mp(c, 0); ugo(c, U_MP); }
        break;
    case U_MP: {
        unsigned b = 0;
        int bps = c->p4_16 ? 4 : 2;
        for (k = 0; k < bps; k++) b |= (c->mpn + k < V34_MP0_BITS ? (unsigned)c->mpbits[c->mpn + k] : 0u) << k;
        pt = v34_tmod_put(&c->tmod, b);
        if (c->p4_16) g = c->g16;
        c->mpn += bps;
        if (c->mpn >= V34_MP0_BITS) {
            /* MP until the server's MP, then MP' until its MP' (V.34
             * 11.4.1.2.2), then E */
            if (c->mp_ack && c->got_mpa) ugo(c, U_E);
            else build_mp(c, c->got_mp);
        }
        break;
    }
    case U_E:
        /* 20 ones: 5 symbols on 16 points, 10 on 4 */
        pt = v34_tmod_put(&c->tmod, c->p4_16 ? 15u : 3u);
        if (c->p4_16) g = c->g16;
        if (++c->un >= (c->p4_16 ? 5 : 10)) start_up_data(c);
        break;
    default:    /* U_DATA: B1, then data */
        if (!v34_tx_in_b1(&c->vtx)) c->tx_ready = 1;
        v34_tx_symbol(&c->vtx, &pt, NULL);
        g = c->tx_dg;
        break;
    }
    *re = (pt.re * g) >> 9; *im = (pt.im * g) >> 9;
}

static int16_t tx_sample(k56c_t *c)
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

/* the 2-bit value of a TRN2B .. E symbol: the nearest of the pad's four
 * levels as they arrive */
static int p4_value(const k56c_t *c, int32_t a)
{
    int k, best = 0;
    int32_t be = -1;
    for (k = 0; k < 4; k++) {
        int32_t l = v90_ucode_linear(c->cfg.alaw, pad2_mag[c->pad][k]), e;
        if (!c->cfg.alaw) l = (int32_t)(((int64_t)l * pad_gain[c->pad] + 16384) >> 15);
        e = a - l;
        if (e < 0) e = -e;
        if (be < 0 || e < be) { be = e; best = k; }
    }
    return best;
}

/* one descrambled bit of the server's MP / MP' / E */
static void p4_bit(k56c_t *c, int bit)
{
    if (c->mpbn > 0) {
        c->mpb[c->mpbn++] = (uint8_t)bit;
        /* Type 0 (88 bits) or Type 1 (188, a real server's: "Phase 4") */
        if (c->mpbn == V34_MP0_BITS || c->mpbn == V34_MP1_BITS) {
            v34_mp_t m;
            int r = v34_mp_parse(c->mpb, c->mpbn, &m);
            if (r == c->mpbn) {
                if (!c->got_mp) {
                    if (!m.max_ac || !m.max_ca || !m.rates) { end(c, K56C_ERR_MP); return; }
                    c->far_mp = m; c->got_mp = 1;
                }
                if (m.ack) c->got_mpa = 1;
            }
            if (r != V34_MP_SHORT) c->mpbn = 0;
        }
    }
    if (seqhunt_bit(&c->sh, bit) && c->mpbn == 0) {
        memset(c->mpb, 1, 17); c->mpb[17] = 0; c->mpbn = 18;
    }
    /* its E: 24 ones in a row after its MP: data at the next symbol. It
     * follows our MP' heard, as its own MP' does: our E need not wait for one
     * that was lost */
    if (c->got_mp && c->sh.ones >= E_RUN) { c->ds = D_DATA; c->got_mpa = 1; }
}

void k56c_p4_bit(k56c_t *c, int bit) { p4_bit(c, bit); }

static void data_start(k56c_t *c)
{
    int r = c->far_mp.max_ac < c->rate ? c->far_mp.max_ac : c->rate;
    c->down_bps = 30000 + 2000 * r;
    k56dec_init(&c->dec, r, c->pad, (uint8_t)c->rbs, c->cfg.alaw, c->cfg.alaw ^ ((c->cfg.opts & K56C_OPT_SIGN_FLIP) != 0));
    v90_scr_init(&c->ddscr);
    c->fpos = 0; c->dframes = 0; c->b1_bits = c->b1_bad = 0;
    c->w_frames = c->w_bad = 0;
    c->state = K56CL_START;
}

static void frame_in(k56c_t *c)
{
    uint8_t bits[64];
    int n = k56dec_frame(&c->dec, c->fr, bits), i;
    if (c->dframes < B1_FRAMES) {
        /* B1: ones, once the descrambler has its 23 bits */
        if (n < 0) { c->b1_bits += 8; c->b1_bad += 8; }
        else for (i = 0; i < n; i++) {
            int b = v90_descramble_gpa(&c->ddscr, bits[i]);
            if (c->dframes == 0 && i < 23) continue;
            c->b1_bits++;
            if (!b) c->b1_bad++;
        }
        if (++c->dframes == B1_FRAMES && c->b1_bad * 8 > c->b1_bits) end(c, K56C_ERR_B1);
        return;
    }
    c->dframes++;
    c->w_frames++; c->data_frames++;
    if (n < 0) { c->w_bad++; c->data_bad++; }
    else for (i = 0; i < n; i++) {
        int b = v90_descramble_gpa(&c->ddscr, bits[i]);
        if (c->cfg.putbit) c->cfg.putbit(c->cfg.user, b);
    }
    if (c->w_frames >= WATCH_FRAMES) {
        if (c->w_bad * 8 > c->w_frames) end(c, K56C_ERR_CARRIER);
        c->w_frames = c->w_bad = 0;
    }
}

static void symbol_in(k56c_t *c, uint8_t oct, int16_t rx)
{
    int32_t a = rx < 0 ? -rx : rx, rel;
    int silent = a < SIL_T, k;
    c->sil = silent ? c->sil + 1 : 0;
    switch (c->ds) {
    case D_SIL1:
        if (!silent && c->quiet >= SIL_ARM) { c->r1_at = c->s; c->ds = D_TRAIN1; }
        else if (c->t > MS(T_R1_MS)) { end(c, K56C_ERR_TRAIN); return; }
        c->quiet = silent ? c->quiet + 1 : 0;
        return;
    case D_TRAIN1:
        rel = c->s - c->r1_at;
        if (rel < R_N) return;
        if (rel < R_N + TRN1A_N) {
            /* TRN1A: the 6-cycle's places counted from TRN1B's first symbol */
            k = (int)(((rel - (R_N + TRN1A_N)) % 6 + 6) % 6);
            c->lsbn[k]++;
            if (!(oct & 1)) c->lsb0[k]++;
            return;
        }
        if (rel == R_N + TRN1A_N) {
            /* robbed: a place whose octet never had its last bit clear in
             * TRN1A (fewer than 1 in 100) */
            c->grid0 = c->s; c->b_min = c->b_max = a;
            c->rbs = 0;
            if (!c->cfg.alaw)
                for (k = 0; k < 6; k++)
                    if (c->lsbn[k] > 100 && c->lsb0[k] * 100 < c->lsbn[k]) c->rbs |= 1 << k;
        }
        if (rel < R_N + TRN1A_N + B_TEST) {
            if (a < c->b_min) c->b_min = a;
            if (a > c->b_max) c->b_max = a;
            if (rel + 1 == R_N + TRN1A_N + B_TEST) {
                /* TRN1B's levels span some 2:1; TRN1C's one level, not (spec K6) */
                c->trn1b = c->b_max * 10 > c->b_min * 14;
                c->trn1c_at = c->grid0 + (c->trn1b ? TRN1B_N : 0);
            }
            if (c->trn1b || c->trn1c_at < 0) return;
        }
        if (c->trn1c_at < 0 || c->s < c->trn1c_at) return;
        /* TRN1C and Js: the level (unrobbed places), even signs descrambled */
        k = (int)((c->s - c->grid0) % 6);
        if (!((c->rbs >> k) & 1)) { c->c_a += a; c->c_a2 += (int64_t)a * a; c->c_n++; }
        if (!((c->s - c->grid0) & 1)) {
            int bit = v90_descramble_gpa(&c->dscr, (oct & 0x80) ? 1 : 0);
            c->jw = (c->jw >> 1) | ((unsigned)bit << 15);
            if ((c->jw == J_WORD || c->jw == J_WORD4) && c->us == U_SIL) {
                c->p4_16 = c->jw == J_WORD;
                c->js_from = c->s - 30;             /* its first word's 16 even symbols */
                c->trn1c_n = c->js_from - c->trn1c_at;
                js_found(c); c->ds = D_SIL2; c->quiet = 0;
                return;
            }
        }
        if (c->now - c->r1_at > MS(T_JS_MS)) end(c, K56C_ERR_TRAIN);
        return;
    case D_SIL2:
        /* Js runs on (a real server's, until our S), then silence 2, then R2 */
        if (silent && c->sil == 1 && !c->js_words) c->js_words = (int)((c->s - c->js_from + 16) / 32);
        if (!silent && c->quiet >= SIL_ARM) {
            c->r2_at = c->s; c->r2_seen = 1; c->ds = D_TRAIN2;
            c->dscr2[0] = c->dscr2[1] = c->dscr;
            c->ones2[0] = c->ones2[1] = c->zeros2[0] = c->zeros2[1] = 0;
        }
        else if (c->js_at >= 0 && c->now - c->js_at > MS(T_R2_MS)) { end(c, K56C_ERR_R2); return; }
        c->quiet = silent ? c->quiet + 1 : 0;
        return;
    case D_TRAIN2:
        rel = c->s - c->r2_at;
        if (rel < R_N) return;
        /* TRN2A and MARK: their even signs, 16 ones then 16 zeros; the odd
         * ones watched alike, for an R2 found a symbol off */
        {
            int p = (int)((rel - R_N) & 1);
            int bit = v90_descramble_gpa(&c->dscr2[p], (oct & 0x80) ? 1 : 0);
            if (bit) { if (c->zeros2[p]) c->ones2[p] = 0; c->zeros2[p] = 0; if (c->ones2[p] < 64) c->ones2[p]++; }
            else if (c->ones2[p] >= 16 && ++c->zeros2[p] == 16) {
                c->dscr = c->dscr2[p];
                c->trn2b_at = c->s + 2;             /* MARK's last symbol is odd */
                c->ds = D_P4;
                memset(&c->sh, 0, sizeof c->sh); c->mpbn = 0;
                return;
            }
            else if (c->ones2[p] < 16) c->ones2[p] = 0;
        }
        if (c->now - c->r2_at > MS(T_MARK_MS)) end(c, K56C_ERR_MARK);
        return;
    case D_P4:
        if (c->s < c->trn2b_at) return;
        k = p4_value(c, a);
        p4_bit(c, v90_descramble_gpa(&c->dscr, k & 1));
        if (c->ds == D_P4 && c->state != K56CL_ENDED) p4_bit(c, v90_descramble_gpa(&c->dscr, (k >> 1) & 1));
        if (c->ds == D_DATA) { c->data_at = c->s + 1; data_start(c); return; }
        if (!c->got_mp && c->now - c->r2_at > MS(T_MP_MS + T_MARK_MS)) end(c, K56C_ERR_MP);
        else if (c->got_mp && !c->got_mpa && c->now - c->r2_at > MS(T_MP_MS + T_MARK_MS + T_E_MS)) end(c, K56C_ERR_E);
        return;
    default:    /* D_DATA */
        c->fr[c->fpos++] = oct;
        if (c->fpos == K56ENC_N) { c->fpos = 0; frame_in(c); }
        return;
    }
}

int16_t k56c_tick(k56c_t *c, int16_t rx)
{
    uint8_t oct = pcm_encode(c->cfg.alaw, rx);
    c->now = clk_sat_inc(c->now);
    c->t = clk_sat_inc(c->t);
    if (c->state == K56CL_ENDED) return 0;
    /* the downstream's level in data mode: 250 ms under RMS 64 is its loss */
    if (c->ds == D_DATA && c->data_at >= 0) {
        c->q_pw += (int32_t)rx * rx;
        if (++c->q_n == 80) {
            c->q_blocks = c->q_pw < (int64_t)80 * 64 * 64 ? c->q_blocks + 1 : 0;
            c->q_pw = 0; c->q_n = 0;
            if (c->q_blocks >= 25) { end(c, K56C_ERR_CARRIER); return 0; }
        }
    }
    symbol_in(c, oct, rx);
    c->s++;
    if (c->state == K56CL_ENDED) return 0;
    if (c->state == K56CL_START && c->dframes >= B1_FRAMES && c->tx_ready) {
        c->connected = 1;
        c->state = K56CL_DATA;
    }
    return tx_sample(c);
}
