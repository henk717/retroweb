/* The answering modem's V.34 scheme (modem/ans_scheme.h): ANS_V34, from
 * V.8 (Phase 2 to data mode and its retrains, modem/v34ans) or after a V.90
 * Phase 2 whose INFO1a selected V.34 (v34.from_v90: its retrains are
 * V.90's, ANS_RETRAIN). V.34's Phase 2 ends in the x2 and K56flex
 * start-ups too. */
#include "ans_scheme.h"

void ans_v34_cfg(const answer_t *a, v34ans_cfg *c)
{
    c->level = a->cfg.level;
    c->law = a->p2cfg.alaw ? 2 : 1;
    c->io_delay = a->echo_delay;
    c->max_tx_rate = a->max_down; c->max_rx_rate = a->max_up;
    c->getbit = a->cfg.getbit; c->putbit = a->cfg.putbit; c->user = a->cfg.user;
    /* (2: A-law x2, INFO0a bit 21 as well: spec X4) */
    c->x2 = v8ans_x2(&a->v8) ? (a->p2cfg.alaw ? 2 : 1) : 0;
    /* 3429 (0.8.0 F19) by default, x2 offered or not (0.8.2: p2ans), not
     * with ANS_MODE_V34_NO_3429 */
    c->sr_mask = (a->cfg.modes & ANS_MODE_V34_NO_3429) ? P2N_SR_2400 | P2N_SR_3000 | P2N_SR_3200 : 0;
    c->k56 = (uint8_t)(ANS_K56_AGREED_OF(a) ? (a->p2cfg.alaw ? 2 : 1) : 0);     /* 2: A-law (spec K7) */
    c->tx_cap = (a->cfg.modes & ANS_MODE_V34_TX_CAP) != 0;
    c->srch = NULL;         /* (ans_start_v34 gives the echo search its storage) */
    c->noisy_rt = (a->cfg.v8_opts & ANS_V8_OPT_RETRAIN_CLEAN) != 0;     /* (0.9.0, #30) */
}

void answer_v34_tx_cap(const answer_t *a, int *proj_bps, int *ask_bps, int *capped)
{
    const v34ans_t *v = &a->v34;
    const v34dx_cfg *d = &v->dx.cfg;
    int proj, ask, off, top, low;
    *proj_bps = *ask_bps = *capped = 0;
    if (d->sym_rate == 0) return;                   /* no V.34 training this call */
    if (a->modulation != 0 && a->modulation != ANS_MOD_V34) return;    /* the call went another way */
    if (v->from_v90) { proj = a->p2.info1a.max_rate; ask = v->dx.far_mp.max_ca; }   /* we are the call modem */
    else             { proj = v->p2.info1c.sr[v->p2.sym_idx].max_rate; ask = v->dx.far_mp.max_ac; }
    *proj_bps = 2400 * proj;
    /* live while an MP exchange stands; after a cleardown's (or during a
     * renegotiation's) the one data mode last began with */
    *ask_bps = 2400 * (v->dx.got_far_mp && !v->dx.far_clear ? ask : v->far_ask);
    /* our MP's offer without the cap: what set_mp_limits makes of max_tx_rate */
    top = d->peer_1664 ? 14 : 12; low = d->sym_rate == 2400 ? 1 : 2;
    off = v->cfg.max_tx_rate ? v->cfg.max_tx_rate / 2400 : 14;
    if (off > top) off = top;
    if (off < low) off = low;
    *capped = v->cfg.tx_cap && d->max_tx_rate > 0 && d->max_tx_rate / 2400 < off;
}

/* V.8 selected V.34 as the data mode: INFO0a starts right after the 75 ms
 * of silence that v8ans has just finished (V.34 11.2.1.2.1) */
void ans_start_v34(answer_t *a)
{
    v34ans_cfg c;
    ans_v34_cfg(a, &c);
    /* the echo search (0.9.0, #26): its state in u (answer.h) */
    c.srch = (a->cfg.v8_opts & ANS_V8_OPT_V34_ECHO_SEARCH) ? &a->u.v34w.srch : NULL;
    v34ans_init(&a->v34, &c);
    ans_enter(a, ANS_V34); a->t = 0;
}

/* (0.9.0, #68) the slip watch's storage (answer.h u.v34w.slip), or NULL */
static v34slip_t *slip_watch(answer_t *a)
{
    if (!(a->cfg.v8_opts & ANS_V8_OPT_UP_SLIP)) return NULL;
    return a->modulation == ANS_MOD_NONE || a->modulation == ANS_MOD_V34 || a->modulation == ANS_MOD_V90 ? &a->u.v34w.slip : NULL;
}

static int16_t tick(answer_t *a, int16_t rx)
{
    int16_t tx = v34ans_tick_slip(&a->v34, rx, slip_watch(a));
    if (a->v34.from_v90) {
        /* the caller chose V.34 in INFO1a: a retrain is Phase 2 of V.90
         * again, whoever began it (V.90 9.2.1.1.8), with the silence and
         * the limit of the V.90 retrain */
        if (a->v34.state == V34A_RETRAIN) { ans_v90_retrain(a, a->v34.dx.retrain_ours); return 0; }
        if (a->v34.state == V34A_DATA) ans_rt_data_tick(a, &ans_rt_v90);
    }
    if (a->v34.state == V34A_X2) {           /* the client's x2 marker */
        ans_start_x2(a);
        return 0;
    }
    if (a->v34.state == V34A_K56) {          /* our flagged INFO1a: no way back to V.34 */
        ans_start_k56(a);
        return 0;
    }
    if (a->v34.state == V34A_ENDED) {
        ans_fail(a, a->v34.error == V34A_ERR_CLEARDOWN ? ANS_END_CLEARDOWN_FAR
                    : a->v34.error == V34A_ERR_HANGUP ? ANS_END_CLEARDOWN_OURS
                    : a->v34.error == V34A_ERR_RETRAINS && a->connected ? ANS_END_RETRAIN_FAILED
                    : ans_retrain_or(a, ANS_END_FAILED));
        tx = 0;
    } else if (a->v34.state == V34A_DATA) {
        /* also after a rate renegotiation or a retrain */
        a->connected = 1; a->modulation = ANS_MOD_V34;
        a->bitrate = v34ans_tx_rate(&a->v34); a->rx_bitrate = v34ans_rx_rate(&a->v34);
        a->retraining = 0;
    } else if (a->connected) {
        /* no data moves: a retrain, or a rate renegotiation (not a retrain) */
        a->retraining = a->v34.state != V34A_RENEG;
    }
    if (!a->v34.from_v90 && a->v34.retrains != a->retrains) {
        /* the engine's new ones (v90m_get_restarts): its data mode's
         * retrain, the far end's or ours as v34dx says, or Phase 2's own
         * (p2ans's, ours), which come with the engine started anew */
        int why = (a->v34.state == V34A_RETRAIN || a->v34.state == V34A_ENDED) && a->v34.dx.state == DX_RETRAIN
                  ? a->v34.dx.retrain_ours : WHY_OURS;
        while (a->retrains < a->v34.retrains) { a->retrains++; callev_retrain(&a->ev, why); }
        a->retrains = a->v34.retrains;
    }
    return tx;
}

static int cleardown(answer_t *a) { return v34ans_cleardown(&a->v34); }
/* refused when the retrain would be past the limit (the call kept, as on
 * the calling side): V.90's after a V.90 Phase 2, else V.34's own (the 5th
 * in a row, without data mode between, ends the call: modem/v34ans.c) */
static int retrain(answer_t *a)
{
    if (a->v34.from_v90 ? ans_rt_full(a, &ans_rt_v90) : a->v34.retrains_now >= V34A_MAX_RETRAINS) return -1;
    return v34ans_retrain(&a->v34);
}
static int moving(const answer_t *a) { return a->v34.state == V34A_DATA; }
static int snr_den(const answer_t *a, int64_t *num, int64_t *den)
{
    *num = 65536; *den = a->v34.dx.up.rx.mse;
    return 0;
}
/* V.34 after V.90 Phase 2 has that Phase 2's figure */
static int rtd(const answer_t *a) { return a->v8.selected == V8_SEL_V90 ? a->p2.rtd : a->v34.p2.rtd; }

static int renegotiate(answer_t *a) { return v34ans_renegotiate(&a->v34, 0); }
/* the caller's S heard (DX_RN_S), else ours: rate_down's */
static int reneg_cev(const answer_t *a) { return v34dx_reneg_cev(&a->v34.dx); }
const ans_scheme_t ans_v34 = { tick, cleardown, retrain, moving, snr_den, rtd, NULL, renegotiate, reneg_cev, 0 };
