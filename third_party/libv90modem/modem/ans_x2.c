/* The answering modem's x2 scheme (modem/ans_scheme.h): ANS_X2, from the
 * client's marker on (modem/x2d: PCM downstream, V.34 upstream). x2d
 * answers the client's retrain and runs ours (spec X1): each one begun is
 * counted here, and a call that ends in one is a retrain that failed. */
#include <string.h>
#include "ans_scheme.h"
#include "../v90/v90_pcm.h"

/* The x2 client's marker ended Phase 2 (p2ans P2N_X2): its symbol rate and
 * carrier, and the round trip, from there; silent until its J. A marker x2d
 * cannot serve ends the call, said as x2's. */
void ans_start_x2(answer_t *a)
{
    x2d_cfg c;
    memset(&c, 0, sizeof c);
    c.marker = a->v34.p2.x2_marker;
    c.rtd = a->v34.p2.rtd;
    c.echo_delay = a->echo_delay;
    c.max_up_rate = a->max_up; c.max_down_rate = a->max_down;
    c.level = a->v34.cfg.level;
    c.alaw = a->p2cfg.alaw;
    c.up31200 = (a->x2_offered & ANS_X2_UP31200) != 0;
    c.server_rt = (a->cfg.modes & ANS_MODE_X2_SERVER_RT) != 0;
    c.getbit = a->cfg.getbit; c.putbit = a->cfg.putbit; c.user = a->cfg.user;
    ans_enter(a, ANS_X2); a->t = 0; a->pcm = a->p2cfg.alaw ? 0x55 : 0x7f;
    a->x2_offered |= ANS_X2_STARTED;           /* u.x2 is x2d's from here on (v90m_get_x2) */
    if (x2d_init(&a->u.x2, &c) != 0) ans_fail(a, ANS_END_X2_FAILED);
}

static int16_t tick(answer_t *a, int16_t rx)
{
    x2d_t *d = &a->u.x2;
    int16_t tx;
    a->pcm = x2d_tick(d, rx);
    tx = (int16_t)v90_octet_linear(d->cfg.alaw, a->pcm);
    /* a retrain begun, the client's or ours (v90m_get_restarts) */
    if (d->rt_new) { ans_rt_count(a, d->rt_new - 1); d->rt_new = 0; }
    if (d->state == X2D_ENDED) {
        /* there is no way back to V.34 once the marker came (design
         * "Calls made in the design"): a start-up that did not reach
         * data mode, or a rate change of the client's that did not
         * complete, is said as x2's; in data mode the line's loss and
         * our cleardown end the call, and a retrain that failed, or one
         * due past X2D_RT_MAX, is said as such */
        if (d->error == X2D_ERR_HANGUP) ans_fail(a, ANS_END_CLEARDOWN_OURS);
        else if (d->error == X2D_ERR_RETRAINS || d->in_rt) ans_fail(a, ANS_END_RETRAIN_FAILED);
        else if (!a->connected || d->error != X2D_ERR_CARRIER) ans_fail(a, ANS_END_X2_FAILED);
        else ans_fail(a, ANS_END_LOST);
        tx = 0;
    } else if (d->state == X2D_DATA) {
        a->connected = 1; a->modulation = ANS_MOD_X2;
        a->bitrate = x2d_down_rate(d); a->rx_bitrate = x2d_up_rate(d);
        a->retraining = 0;
    } else if (a->connected) {
        /* a retrain (x2rt, then Phase 3 and 4 afresh), or the client's
         * rate change (X2D_RENEG): no data moves */
        a->retraining = d->in_rt;
    }
    return tx;
}

static int cleardown(answer_t *a) { return x2d_cleardown(&a->u.x2); }
static int moving(const answer_t *a) { return a->u.x2.state == X2D_DATA; }
static int snr_den(const answer_t *a, int64_t *num, int64_t *den)
{
    *num = 65536; *den = a->u.x2.up.rx.mse;          /* the V.34 upstream */
    return 0;
}
static int rtd(const answer_t *a) { return a->v34.p2.rtd; }
static int echo_delay(const answer_t *a) { return a->u.x2.ecd.delay; }

/* only the client renegotiates */
static int far_cev(const answer_t *a) { (void)a; return CEV_FAR; }
const ans_scheme_t ans_x2 = { tick, cleardown, NULL, moving, snr_den, rtd, echo_delay, NULL, far_cev, 1 };
