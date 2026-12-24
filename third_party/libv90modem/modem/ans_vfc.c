/* ans_vfc: ANS_VFC, V.FC (Rockwell V.Fast Class), 14400 to 28800 bit/s
 * (issues #43, #72): the engine of vfc/vfc_ans, from the caller's 800 Hz
 * heard under our answer tone (answer.c tick_v8, ANS_V8_OPT_VFC) to data
 * mode, one rate both ways under the lower of the host's ceilings (as
 * V.32bis's), our echo's delay as configured (-1: measured). Connected
 * once both directions are in data mode; any failure of the start-up ends
 * the call (ANS_END_FAILED), a lost connection ANS_END_LOST, the caller's
 * cleardown (vfc_rx_data) ANS_END_CLEARDOWN_FAR. (0.9.0) The caller's
 * retrain request in data mode is answered (vfc/vfc_ans.h VFCA_RN): a
 * retrain of the far end's (retraining, data stopped) until data moves
 * again, its rate the caller's new E; one that does not complete ends the
 * call ANS_END_RETRAIN_FAILED, as does a fourth in a row. We never ask for
 * one, and never change the rate ourselves. */
#include "ans_scheme.h"

/* the caller's retrain requests: three in a row at most, one forgotten a
 * minute of data mode (V.90's) */
static const rt_policy_t ans_rt_vfc = { 3, 60000 };

/* the engine's gain: our answer tone is at the configured level, and the
 * ID under it and everything after it sit under the tone as the spec's
 * (vfc/vfc.h VFC_ANS_RMS) */
int ans_vfc_gain(const answer_t *a) { return vfc_gain_of_level(a->cfg.level); }

void ans_start_vfc(answer_t *a)
{
    vfc_ans_t *v = &a->u.vfc;
    /* the watch's and the ID's state carry over: the engine goes on timing
     * the tone, and the ID under it goes on */
    vfc_tone_t keep = v->t800;
    vfc_id_t id = v->id;
    int cap = a->max_down;
    if (a->max_up > 0 && (cap <= 0 || a->max_up < cap)) cap = a->max_up;
    vfc_ans_init(v, ans_vfc_gain(a), a->cfg.getbit, a->cfg.putbit, a->cfg.user);
    vfc_ans_line(v, a->echo_delay, cap);
    vfc_ans_webtv(v, !(a->cfg.v8_opts & ANS_V8_OPT_NO_VFC_WEBTV_T1));
    v->t800 = keep;
    v->id = id;
    vfc_ans_start(v, &a->v8.ansam);
    ans_enter(a, ANS_VFC); a->t = 0;
    ans_step_at(a, ANS_MOD_VFC, a->ev.now);      /* its scheme runs on this sample (answer.c tick_v8) */
}

static int16_t tick(answer_t *a, int16_t rx)
{
    vfc_ans_t *v = &a->u.vfc;
    int16_t tx = vfc_ans_tick(v, rx);
    /* our cleardown (vfc.h VFC_CD_*) gone, or the engine stopped: the end */
    if (v->clr && (vfc_ans_cleared(v) || v->state == VFCA_FAILED)) { ans_fail(a, ANS_END_CLEARDOWN_OURS); return 0; }
    if (v->state == VFCA_FAILED) {
        ans_fail(a, v->err == VFCA_ERR_CLEARDOWN ? ANS_END_CLEARDOWN_FAR : ans_retrain_or(a, ANS_END_FAILED));
        return 0;
    }
    if (!a->connected && vfc_ans_data(v)) {
        a->connected = 1; a->modulation = ANS_MOD_VFC; a->bitrate = v->rate->bps;
    } else if (a->connected) {
        /* (0.9.0) the caller's retrain request answered: data stopped until
         * both ways move again, at its new E's rate (not while our
         * cleardown, which the host asked for meanwhile, goes out) */
        if (v->state == VFCA_RN && !a->retraining) {
            ans_rt_begin(a, &ans_rt_vfc, WHY_FAR);
            if (a->phase == ANS_FAILED) return 0;
        } else if (a->retraining && vfc_ans_data(v) && !v->clr) {
            /* A completed short rate exchange stays in the public count
             * but returns its slot. Full training retains its charge. */
            if (v->short_r && a->rt_recent > 0) a->rt_recent--;
            a->retraining = 0; a->bitrate = v->rate->bps;
        } else if (!a->retraining && vfc_ans_data(v)) ans_rt_data_tick(a, &ans_rt_vfc);
    }
    return tx;
}

/* in data mode: 80 ms more of the host's bits (V.42's UA reaches the far
 * modem), then our cleardown as a Courier sends its own (vfc.h VFC_CD_*),
 * 451 ms in all (more while the far's, heard, goes on: VFC_HOLD_MS), then
 * ANS_END_CLEARDOWN_OURS. Once the far's has been heard first, nothing
 * changes: our carrier is held until its has gone and VFC_HOLD_TAIL_MS
 * more, then
 * ANS_END_CLEARDOWN_FAR. Before data mode, -1 */
static int cleardown(answer_t *a)
{
    vfc_ans_t *v = &a->u.vfc;
    if (a->phase != ANS_VFC || !a->connected) return -1;
    vfc_ans_cleardown(v);
    return 0;
}

/* the receiver's error: data mode's from the decoded path, the training's
 * from the equaliser before */
static int snr_den(const answer_t *a, int64_t *num, int64_t *den)
{
    const vfc_ans_t *v = &a->u.vfc;
    if (!v->synced) return -1;
    if (v->rx_data_at >= 0) {
        *num = v->rx.sig_avg > 0 ? v->rx.sig_avg : 1; *den = v->rx.err_avg > 0 ? v->rx.err_avg : 1;
    } else {
        *num = 65536; *den = v->rx.q.mse > 0 ? v->rx.q.mse : 1;
    }
    return 0;
}

static int echo_delay(const answer_t *a) { return a->u.vfc.ecd.delay; }

const ans_scheme_t ans_vfc = { tick, cleardown, NULL, NULL, snr_den, NULL, echo_delay, NULL, NULL, 0 };
