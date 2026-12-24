/* The answering modem's V.90 and V.92 schemes (modem/ans_scheme.h): Phase 2
 * and the retrain's silence before it (ans_p2: ANS_P2, ANS_RETRAIN), V.90
 * Phases 3 and 4 and data mode (ans_v90: ANS_P3, ANS_V90), V.92 with PCM
 * upstream (ans_v92: ANS_P3X, ANS_V92), and the hand-off to V.34 when the
 * caller's INFO1a selects it. */
#include <string.h>
#include "ans_scheme.h"
#include "../v90/v90_pcm.h"

#define MS(ms) ((int32_t)(ms) * 8)
#define T_RD_FORGIVE_MS 60000   /* data this long: ANS_RD_SPENT (review M5), ANS_V92_SPENT are forgotten */
/* The CPd design of a V.92 start-up takes one step every so many samples:
 * at one per sample the unit's ARM926 fell behind the line by 0.3 s in the
 * first calls with a real V.92 modem (v92/README.md, reading 56). At four
 * the design took 4.5 to 7.5 s, and a U.S. Robotics 5686 waits 3.5 s for
 * CPd after its SUVu; at two it is done in 2 to 3 s and the line driver
 * counted no late block in a call (v90d's PROGRESS.md, 2026-11-16). */
#ifndef V92_DESIGN_PACE
#define V92_DESIGN_PACE 2
#endif

/* V.90 retrains in a row: the fourth due ends the call (checked before it
 * is counted); one is forgotten per minute of data mode. V.92's and V.34's
 * after a V.90 Phase 2 are these. */
const rt_policy_t ans_rt_v90 = { 3, 60000 };

/* Jd (V.90 Table 13, V.92 Table 21): the downstream rates the ceiling allows; 0 = all */
static uint32_t jd_rates(const answer_t *a)
{
    uint32_t m = 0;
    if (a->max_down > 0) {              /* Jd: bit r allows (r + 21) * 8000 / 6 bit/s */
        int r;
        for (r = 0; r < V90_NUM_RATES; r++)
            if ((long)(r + 21) * 8000 / 6 <= a->max_down) m |= 1u << r;
        if (!m) m = 1;                  /* the lowest rate at least */
    }
    return m;
}

/* INFO0d bits 33:37 bound the power of the caller's choice of downstream
 * constellation, and with it our echo in data mode: -0.5 dBm0 less half a
 * dB per step; 0 dBm0 is 15770 RMS on the 16-bit linear scale, and a step
 * of 0.5 dB a factor of 967 / 1024 */
static int down_rms(const answer_t *a)
{
    int k; uint32_t r = 15770;
    for (k = 0; k <= a->p2cfg.max_tx_code; k++) r = r * 967 / 1024;
    return (int)r;
}

/* V.8 selected V.90 (9.2.1.1.1), or short Phase 1 heard TONEq (9.2.4.3):
 * INFO0d after the 75 ms */
void ans_start_p2(answer_t *a)
{
    p2d_init(&a->p2, &a->p2cfg);
    /* 9.3/V.92: bit 27 of INFO0d; the rest follows from INFO0a */
    if (a->cfg.modes & ANS_MODE_V92) {
        p2d_offer_v92(&a->p2, a->pcm_up);
        /* 9.4: bit 26 too in a call that came through short Phase 1. INFO0d
         * goes out before INFO0a is heard, so whatever the caller asks for;
         * one that does not ask (INFO0a bit 27) has the full Phase 2 */
        if (a->v8.qc.flags & V8A_QC_TONEQ) p2d_offer_short(&a->p2);
    }
    ans_enter(a, ANS_P2); a->t = 0;
}

/* V.92 8.3.6: a call that had short Phase 1 keeps QTS's data frame grid
 * from there on, so every Phase 3 transmitter of it (V.90's, V.92's;
 * retrains included) starts on it. In a scheme's tick qc.grid is the
 * interval of this sample, and the transmitter's first tick is the next. */
static void qc_align(const answer_t *a, v90tx_t *t)
{
    if (a->v8.qc.flags & V8A_QC_GRID) (void)v90tx_align(t, a->v8.qc.grid == 5 ? 0 : a->v8.qc.grid + 1);
}

/* Phase 2 is done: INFO1a says how the caller will send */
static void start_p34(answer_t *a)
{
    p34d_cfg c;
    int sr = a->p2.info1a.up_sr, hi = (a->p2cfg.up_hi_carrier >> sr) & 1;
    /* after short Phase 2 there was no INFO1d to name the carrier: the
     * caller's INFO1a does (Table 19/V.92 bit 33) */
    if (a->p2.v92 & P2D_V92_SHORT_RAN) hi = a->p2.info1a.hi_carrier != 0;
    c.alaw = a->p2cfg.alaw;
    c.uinfo = a->p2.info1a.uinfo; c.md_len = a->p2.info1a.md_len; c.rtd = a->p2.rtd;
    c.echo_delay = a->echo_delay;
    c.max_up_rate = a->max_up;
    c.down_rates = jd_rates(a);
    c.down_rms = down_rms(a);           /* (0.8.0 F20: the start-up's rate from data mode's noise) */
    c.rx_linear = (uint8_t)(a->cfg.rx_linear != 0);
    c.noisy_rt = (int16_t)((a->cfg.v8_opts & ANS_V8_OPT_RETRAIN_CLEAN) != 0);     /* (0.9.0, #30) */
    c.getbit = a->cfg.getbit; c.putbit = a->cfg.putbit; c.user = a->cfg.user;
    /* V.34 Table 2: carrier as a ratio of the symbol rate (3429: 4/7 on
     * either carrier) */
    if (sr < 3 || sr > 5) sr = 0;
    c.sym_rate = v34_symbol_rate(sr);
    v34_carrier(sr, hi, &c.car_num, &c.car_den);
    /* a symbol rate we did not offer cannot be served: 3000 and 3200
     * always (as before 0.9.0), 3429 when our INFO0d said so (up_sr_mask,
     * not with V90M_OPT_V34_NO_3429) */
    if (sr == 0 || (sr == 5 && !((a->p2cfg.up_sr_mask >> 5) & 1))
        || p34d_init(&a->p34, &c) != 0) { ans_fail(a, ans_retrain_or(a, ANS_END_FAILED)); return; }
    if (a->rd_gone & ANS_RD_SPENT) a->p34.rd_unanswered = P34_RD_SPENT;
    qc_align(a, &a->p34.tx);
    ans_enter(a, ANS_P3); a->t = 0;
}

/* Phase 2 is done and INFO1a is the one of Table 18/V.92: the caller will
 * send PCM (9.3/V.92). Phases 3 and 4 of V.92 9.5.1 and 9.6.1 with what
 * INFO1a says of the caller's precoder and prefilter. */
static void start_v92(answer_t *a)
{
    v92d_cfg c;
    const info1a_t *i = &a->p2.info1a;
    memset(&c, 0, sizeof c);
    c.alaw = a->p2cfg.alaw;
    c.uinfo = i->uinfo; c.md_len = i->md_len; c.rtd = a->p2.rtd;
    c.sections = i->sections;
    c.ltot = 192 + 64 * i->ltot_code; c.lmax = 128 + 64 * i->lmax_code;     /* Table 18 bits 14:17 */
    /* the same figure p34d gets; like it, v92d measures when it is not known */
    c.echo_delay = a->echo_delay > V92D_MAX_ECHO_DELAY ? V92D_MAX_ECHO_DELAY : a->echo_delay;
    c.max_up_rate = a->max_up;
    c.down_rates = jd_rates(a);
    c.down_rms = down_rms(a);
    c.dsn_pace = V92_DESIGN_PACE;
    c.rx_linear = (uint8_t)(a->cfg.rx_linear != 0);
    c.rate_up = (uint8_t)((a->cfg.v8_opts & ANS_V8_OPT_V92_RATE_UP) != 0);     /* (0.9.0, #31) */
    c.up_slip = (uint8_t)((a->cfg.v8_opts & ANS_V8_OPT_UP_SLIP) != 0);        /* (0.9.0, #68) */
    c.up_lc_cap = (uint8_t)((a->cfg.v8_opts & ANS_V8_OPT_V92_UP_LC) != 0);    /* (0.8.12, #88) */
    c.getbit = a->cfg.getbit; c.putbit = a->cfg.putbit; c.user = a->cfg.user;
    a->v92_data &= ~ANS_V92_NOW;
    if (v92d_init(&a->u.v92, &c) != 0) { ans_fail(a, ans_retrain_or(a, ANS_END_FAILED)); return; }
    if (a->rd_gone & ANS_RD_SPENT) a->u.v92.rd_unanswered = V92D_RD_SPENT;
    qc_align(a, &a->u.v92.tx);
    ans_enter(a, ANS_P3X); a->t = 0;
}

/* A retrain is due: the 70 ms of silence, then Phase 2 again (V.90 9.5.1,
 * V.92 9.7.1). A line that needs too many in a row is no line (ans_rt_v90). */
void ans_v90_retrain(answer_t *a, int why)
{
    ans_rt_begin(a, &ans_rt_v90, why);
    if (a->phase == ANS_FAILED) return;
    ans_enter(a, ANS_RETRAIN); a->t = 0;
}

/* V.90 Phase 2 is done and INFO1a selects V.34 (bits 37:39 in 0..5; V.90
 * 9.2.1.1.8): we go on as the call modem of 11.3.1.1/V.34, silent until
 * the caller's S, which comes 70 ms after its INFO1a. Our carrier, filter
 * and power reduction are INFO1a's; the caller's carrier is the one our
 * INFO1d named for the symbol rate. Not served when V.34 is not offered as
 * a data mode here, or when INFO1a asks for what the V.34 engine does not do
 * (see v34_call_cfg_from_v90). */
static void start_v34_call(answer_t *a)
{
    v34ans_cfg c;
    int sr = a->p2.info1a.up_sr;
    /* a retrain's Phase 2 has no INFO0: what the caller's INFO0a said holds */
    if (a->p2.n_info0d > 0) a->info0a = a->p2.info0a;
    ans_v34_cfg(a, &c);
    /* 3429 served too, when up_sr_mask has it (0.9.0): our INFO0d's bits
     * 14 and 19 offer it in V.34 mode with bit 40, and our V.34 engine has
     * 3429 both ways (0.8.0 F19). One symbol rate both ways only: INFO0d's
     * bits 21:23 say 0, and v34_call_cfg_from_v90 refuses up_sr != down_sr */
    if (!(a->cfg.modes & V8_MOD_V34) || sr > 5 || !((a->p2cfg.up_sr_mask >> sr) & 1)
        || v34ans_init_call(&a->v34, &c, &a->p2.info1a, (a->p2cfg.up_hi_carrier >> sr) & 1,
                            a->info0a.c1664, a->p2.rtd) != 0) { ans_fail(a, ans_retrain_or(a, ANS_END_FAILED)); return; }
    ans_enter(a, ANS_V34); a->t = 0;
}

/* ---- ans_p2: ANS_P2, ANS_RETRAIN ---- */

static int16_t tick_p2(answer_t *a, int16_t rx)
{
    int16_t tx;
    if (a->phase == ANS_RETRAIN) {
        /* 9.5.1: silence for 70 +- 5 ms, then Tone B and Phase 2 from 9.2.1.1.3 */
        if (a->t >= MS(70)) {
            p2d_init_retrain(&a->p2, &a->p2cfg);
            /* the first Phase 2's INFO0a holds (INFO1d's 3429 entry, 0.9.0;
             * its cap of 28800 or 33600) */
            p2d_retrain_3429(&a->p2, (a->peer0a & ANS_PEER0A_3429) != 0);
            p2d_retrain_c1664(&a->p2, (a->peer0a & ANS_PEER0A_C1664) != 0);
            /* "any subsequent retrains shall use Phase 2 of ITU-T V.92" (9.3/V.92):
             * INFO1d of Table 17, its bit 70 saying whether PCM upstream is still on */
            if (a->v92_both) p2d_retrain_v92(&a->p2, a->pcm_up);
            a->phase = ANS_P2; a->t = 0;
        }
        return 0;
    }
    tx = p2d_tick(&a->p2, rx);
    if (a->p2.state == P2D_DONE) a->rd_gone &= (uint8_t)~ANS_RD_PENDING;   /* the caller is there */
    if (a->p2.state == P2D_DONE) {
        /* a retrain's Phase 2 has no INFO0: what the first one found holds */
        if (a->p2.n_info0d > 0) {
            a->v92_both = (a->p2.v92 & P2D_V92_ON) && a->p2.info0a.v92;
            a->peer0a = (uint8_t)((a->p2.info0a.sr3429 && a->p2.info0a.allow3429 ? ANS_PEER0A_3429 : 0)
                                  | (a->p2.info0a.c1664 ? ANS_PEER0A_C1664 : 0));
        }
        /* the record of short Phase 2 (9.4.1): run, or begun and gone to the full one */
        if (a->p2.v92 & P2D_V92_SHORT_RAN) a->v8.qc.flags |= V8A_QC_SHORT;
        if (a->p2.v92 & P2D_V92_SHORT_FULL) a->v8.qc.flags |= V8A_QC_SHORT_FULL;
        if (a->p2.mode == P2D_MODE_V92) start_v92(a);
        else if (a->p2.info1a.v90) start_p34(a);
        else start_v34_call(a);
    }
    /* the retrain an unanswered Rd of ours began: nobody answers its
     * Phase 2 either, the caller has gone (modem/p34d.h P34_RD_*) */
    else if (a->p2.state == P2D_FAILED)
        ans_fail(a, a->connected && (a->rd_gone & ANS_RD_PENDING) ? ANS_END_LOST : ans_retrain_or(a, ANS_END_FAILED));
    return tx;
}

/* between engines: the echo delay is the modulation's */
const ans_scheme_t ans_p2 = { tick_p2, NULL, NULL, NULL, NULL, NULL, ans_mod_echo_delay, NULL, NULL, 0 };

/* ---- ans_v90: ANS_P3, ANS_V90 ---- */

static int16_t tick_v90(answer_t *a, int16_t rx)
{
    int16_t tx;
    /* (0.9.0, #68) the upstream slip watch (answer.h u.slip): not in a
     * retrain of a V.92 or V.34 call's, whose figures between engines are
     * still read from its engine (mod_scheme) */
    a->pcm = p34d_tick_slip(&a->p34, rx, (a->cfg.v8_opts & ANS_V8_OPT_UP_SLIP)
                                         && (a->modulation == ANS_MOD_NONE || a->modulation == ANS_MOD_V90) ? &a->u.slip : NULL);
    tx = (int16_t)v90_octet_linear(a->p2cfg.alaw, a->pcm);
    if (a->p34.state == P34_RETRAIN) {
        if (a->p34.rd_unanswered == P34_RD_RETRAIN) a->rd_gone |= ANS_RD_PENDING | ANS_RD_SPENT;
        ans_v90_retrain(a, a->p34.retrain_ours); tx = 0;
    } else if (a->p34.state == P34_FAILED) {
        ans_fail(a, a->p34.error == P34_ERR_CLEARDOWN ? ANS_END_CLEARDOWN_FAR
                    : a->p34.error == P34_ERR_HANGUP ? ANS_END_CLEARDOWN_OURS : ans_retrain_or(a, ANS_END_FAILED));
        tx = 0;
    } else if (a->p34.state == P34_DATA) {
        /* also after a rate renegotiation */
        a->connected = 1; a->modulation = ANS_MOD_V90;
        a->bitrate = a->p34.down_rate; a->rx_bitrate = a->p34.up_rate;
        a->phase = ANS_V90; a->retraining = 0;
        /* a minute of data since the last start-up or renegotiation: the
         * caller is plainly there, and the next unanswered Rd gets its
         * retrain again (review M5) */
        if ((a->rd_gone & ANS_RD_SPENT) && a->p34.t > (uint32_t)MS(T_RD_FORGIVE_MS)) {
            a->rd_gone &= (uint8_t)~ANS_RD_SPENT; a->p34.rd_unanswered = 0;
        }
        ans_rt_data_tick(a, &ans_rt_v90);
    }
    return tx;
}

static int v90_cleardown(answer_t *a) { return a->phase == ANS_V90 ? p34d_cleardown(&a->p34) : -1; }
static int v90_retrain(answer_t *a)
{
    return a->phase == ANS_V90 && !ans_rt_full(a, &ans_rt_v90) ? p34d_retrain(&a->p34) : -1;
}
static int v90_moving(const answer_t *a) { return a->phase == ANS_V90 ? a->p34.tx_ready && a->p34.up.rx_ready : 1; }
static int v90_snr_den(const answer_t *a, int64_t *num, int64_t *den)
{
    *num = 65536; *den = a->p34.up.rx.mse;          /* |e|^2 / |d|^2 in Q16 */
    return 0;
}
static int p2_rtd(const answer_t *a) { return a->p2.rtd; }
static int v90_echo_delay(const answer_t *a) { return a->p34.ecd.delay; }

static int v90_renegotiate(answer_t *a) { return a->phase == ANS_V90 ? p34d_renegotiate(&a->p34) : -1; }
/* the caller's S heard, else our Rd: rate_down's */
static int v90_reneg_cev(const answer_t *a) { return a->phase == ANS_V90 ? p34d_reneg_cev(&a->p34) : CEV_OF(WHY_OURS); }
const ans_scheme_t ans_v90 = { tick_v90, v90_cleardown, v90_retrain, v90_moving, v90_snr_den, p2_rtd, v90_echo_delay, v90_renegotiate, v90_reneg_cev, 1 };

/* ---- ans_v92: ANS_P3X, ANS_V92 ---- */

/* A failure that a fault of a moment on the line can cause (tick_v92): 1 to
 * keep PCM upstream on offer in the retrain, the one more try of a call that
 * has had V.92 data, a renegotiation's and a start-up's alike. Once, then
 * again after a minute of V.92 data in one stretch, not as soon as data mode
 * is back: a line that reaches it and fails over and over would spend its
 * retrains (ans_rt_v90) on V.92 and the call would end, where V.90 may hold.
 * For the same reason not when V.90 would have no retrain left. */
static int v92_again(answer_t *a)
{
    if (!(a->v92_data & ANS_V92_HAD) || (a->v92_data & ANS_V92_SPENT) || a->rt_recent + 2 > ans_rt_v90.limit) return 0;
    a->v92_data |= ANS_V92_SPENT;
    return 1;
}

static int16_t tick_v92(answer_t *a, int16_t rx)
{
    v92d_t *m = &a->u.v92;
    int16_t tx;
    int again = 0;
    a->pcm = v92d_tick(m, rx);
    tx = (int16_t)v90_octet_linear(a->p2cfg.alaw, a->pcm);
    if (m->state == V92D_FAILED && (m->error == V92D_ERR_CLEARDOWN || m->error == V92D_ERR_HANGUP
                                    || m->error == V92D_ERR_CARRIER)) {
        ans_fail(a, m->error == V92D_ERR_CLEARDOWN ? ANS_END_CLEARDOWN_FAR      /* 9.11 */
                    : m->error == V92D_ERR_HANGUP ? ANS_END_CLEARDOWN_OURS
                    : ans_retrain_or(a, ANS_END_FAILED));           /* or the caller is gone */
        tx = 0;
    } else if (m->state == V92D_FAILED || m->state == V92D_RETRAIN) {
        /* 9.5.1.2 and 9.6.1.2: what recovers a start-up that went wrong
         * is a retrain; so does the caller's Tone A (9.7.1.2) and our
         * own wish, asked for or v92d's (a rate renegotiation that
         * stalled, 9.8). Phase 2 of that retrain is V.92's (9.3), and
         * it measures the line again: PCM upstream is offered in it
         * again, except when
         *   - v92d retrains because the upstream did not hold even the
         *     lowest PCM rate in data mode, or a start-up's design found
         *     no rate at all, or v92d failed in a rate renegotiation it
         *     began for data gone bad (a slip in the caller's path does
         *     that, and the next one garbles V.92's data unseen): the line
         *     does not carry PCM upstream, or
         *   - this start-up never reached data mode, whoever gave up, or
         *     v92d failed in any other rate renegotiation (its design, the
         *     caller's CPu, B1u), in a call without V.92 data so far or
         *     with its one more try spent (v92_again). A line that has
         *     carried V.92 data is not the likely cause of the first such
         *     failure: 20 or 40 ms lost at the wrong moment do it:
         * then bit 70 of INFO1d says "no PCM upstream" for the rest of
         * the call and the caller is left with V.34 upstream (V.90).
         * One exception (qc-facts.md, Readings 9): the call's first
         * start-up after short Phase 1 (TONEq heard, no retrain yet). Its
         * caller may have started from parameters it stored in an earlier
         * call, and these, not the line, are then the likely cause of a
         * start-up that never reached data mode: that failure keeps PCM
         * upstream on offer (and sets V8A_QCX_SPENT). A QC fallback to V.8,
         * and every later start-up, measured the line itself: the rule
         * above. */
        if ((a->v8.qc.flags & V8A_QC_TONEQ) && !(a->v8.qc.aux & V8A_QCX_SPENT)
            && a->retrains == 0 && !(a->v92_data & ANS_V92_NOW))
            a->v8.qc.aux |= V8A_QCX_SPENT;
        else if (m->up_floor || (m->state == V92D_FAILED
                                 && ((a->v92_data & ANS_V92_NOW) ? m->reneg_ours == V92D_OURS_DROP : m->dsn_state == 3))) a->pcm_up = 0;
        else if (!(a->v92_data & ANS_V92_NOW) || m->state == V92D_FAILED) again = a->pcm_up = v92_again(a);
        /* (0.8.12, #88) a design that carries no rate the caller's Ja allows
         * (V.92 Table 30: CPd names an enabled rate or none, so there is no
         * lower one to offer it): PCM upstream given up as above, and said
         * so in a decision record (api/v90modem.c, v92_no_rate) */
        if (m->state == V92D_FAILED && m->dsn_state == 3 && !again) a->v92_norate = 1;
        if (m->state == V92D_RETRAIN && m->rd_unanswered == V92D_RD_RETRAIN) a->rd_gone |= ANS_RD_PENDING | ANS_RD_SPENT;
        ans_v90_retrain(a, m->state == V92D_FAILED ? WHY_OURS : m->retrain_ours); tx = 0;
    } else if (m->state == V92D_DATA) {
        /* also after a rate renegotiation */
        a->connected = 1; a->modulation = ANS_MOD_V92;
        a->bitrate = m->down_rate; a->rx_bitrate = m->up_rate;
        a->phase = ANS_V92; a->retraining = 0; a->v92_data |= ANS_V92_NOW | ANS_V92_HAD;
        if ((a->v92_data & ANS_V92_SPENT) && m->t > (uint32_t)MS(T_RD_FORGIVE_MS)) a->v92_data &= ~ANS_V92_SPENT;
        if ((a->rd_gone & ANS_RD_SPENT) && m->t > (uint32_t)MS(T_RD_FORGIVE_MS)) {   /* (as V.90, review M5) */
            a->rd_gone &= (uint8_t)~ANS_RD_SPENT; m->rd_unanswered = 0;
        }
        ans_rt_data_tick(a, &ans_rt_v90);
    }
    return tx;
}

static int v92_cleardown(answer_t *a) { return a->phase == ANS_V92 ? v92d_cleardown(&a->u.v92) : -1; }
static int v92_retrain(answer_t *a)
{
    return a->phase == ANS_V92 && !ans_rt_full(a, &ans_rt_v90) ? v92d_retrain(&a->u.v92) : -1;
}
static int v92_moving(const answer_t *a) { return a->phase == ANS_V92 ? a->u.v92.tx_ready && a->u.v92.rx_ready : 1; }
static int v92_snr_den(const answer_t *a, int64_t *num, int64_t *den)
{
    /* the decoder's noise estimate against the mean square of the points
     * of CPd, over the six constellation frame intervals; only while that
     * decoder runs. Each constellation summed once, however many of the
     * intervals use it */
    const v92_map_t *mp = &a->u.v92.cpd.map;
    int c, j, k, n = 0;
    if (a->phase != ANS_V92 || !a->u.v92.rx_ready) return -1;
    *num = 0;
    for (c = 0; c < V92_NCONST; c++) {
        int uses = 0;
        int64_t sum = 0;
        for (j = 0; j < V92_CFRAME; j++) uses += mp->cidx[j] == c;
        if (!uses) continue;
        for (k = 0; k < mp->lc[c]; k++) sum += (int64_t)mp->pt[c][k] * mp->pt[c][k];
        *num += uses * sum; n += uses * mp->lc[c];
    }
    if (!n) return -1;
    *num /= n; *den = v92_dec_quality(&a->u.v92.dec);
    return 0;
}
static int v92_echo_delay(const answer_t *a) { return a->u.v92.ecd.delay; }

static int v92_renegotiate(answer_t *a) { return a->phase == ANS_V92 ? v92d_renegotiate(&a->u.v92) : -1; }
/* its Ru, our Rd asked for, or ours to drop the upstream */
static int v92_reneg_cev(const answer_t *a)
{
    if (a->phase != ANS_V92) return CEV_OF(WHY_OURS);
    return a->u.v92.reneg_ours == 0 ? CEV_FAR
           : a->u.v92.reneg_ours == V92D_OURS_DROP ? CEV_OF(WHY_RX_ERRORS) : CEV_OF(WHY_OURS);
}
const ans_scheme_t ans_v92 = { tick_v92, v92_cleardown, v92_retrain, v92_moving, v92_snr_den, p2_rtd, v92_echo_delay, v92_renegotiate, v92_reneg_cev, 1 };
