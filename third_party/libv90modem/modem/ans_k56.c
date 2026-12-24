/* The answering modem's K56flex schemes (modem/ans_scheme.h): V.8bis
 * before V.8 (ans_v8bis: ANS_V8BIS), K56flex from our flagged INFO1a on
 * (ans_k56: ANS_K56, modem/k56d) and the client's retrain (ans_k56rt:
 * ANS_K56RT). We never retrain K56flex (k56 design, decision 14). */
#include <string.h>
#include "ans_scheme.h"
#include "../v90/v90_pcm.h"

#define MS(ms) ((int32_t)(ms) * 8)
#define K56_MAX_RETRAINS 3   /* the client's third retrain in a row ends the call ... */
#define K56_RT_DATA_MS  2000 /* ... and data mode this long: its retrains are not "in a row" */
#define K56_RT_MS       9000 /* the client's retrain to our Phase 2's end */

/* ---- ans_v8bis: ANS_V8BIS ---- */

static int16_t tick_v8bis(answer_t *a, int16_t rx)
{
    int16_t tx = 0;
    /* K56flex's V.8bis; V.8 follows from its own silence, whatever came
     * of it (a version 1 declined with NAK(3) as well). An agreement turns
     * x2 off for the call (k56 design, decision 5): no x2 JM, no x2
     * INFO0a; and Quick Connect. */
    const v8bis_t *b = &a->u.v8b;
    int res, k = 0;
    if (v8bis_tick(&a->u.v8b, rx, &tx) != V8B_DONE) return tx;
    /* what came of it, for the report (v90m_get_k56): u.v8b is gone after
     * this sample */
    res = v8bis_result(b);
    if (b->cl_sent) k |= ANS_K56_CL;
    if (b->ms_ver >= 0) k |= ANS_K56_MS | (v8bis_version_of(b->ms_ver) << ANS_K56_VER_SHIFT);
    if (res == V8B_RES_AGREED) k |= ANS_K56_AGREED;
    if (res == V8B_RES_DECLINED) k |= ANS_K56_DECLINED;
    /* an MS that left the modulation to V.8 and had its ACK(1): V.8 and
     * Quick Connect go on as without V.8bis (V.92 9.2.4.1) */
    if (res == V8B_RES_V8 && b->ms_v8 == 2) k |= ANS_K56_MS_V8;
    a->k56 = (uint8_t)k;
    /* nor V.92's Quick Connect: a K56flex client is not a V.92 caller
     * (qc-facts.md "Readings" 1) */
    if (ANS_K56_AGREED_OF(a)) { a->v8.x2_offer = 0; v8ans_offer_qc(&a->v8, 0); }
    /* V.92 9.2.4.2: a QC2a during our CRe, our short Phase 1 with QCA2d
     * (u.qc takes u.v8b's place: the values go by copy) */
    if (res == V8B_RES_QC2A) { ans_start_qc2(a, b->qc_wxyz, b->qc_lapm); return tx; }
    ans_enter(a, ANS_V8); a->t = 0;
    return tx;
}

const ans_scheme_t ans_v8bis = { tick_v8bis, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, 0 };

/* ---- ans_k56: ANS_K56 ---- */

/* Our flagged INFO1a ended Phase 2 (p2ans P2N_K56): no way back to V.34.
 * The upstream's carrier (our choice in INFO1a) and the round trip from
 * there; a configuration k56d cannot serve ends the call, said as
 * K56flex's. */
void ans_start_k56(answer_t *a)
{
    k56d_cfg c;
    memset(&c, 0, sizeof c);
    c.rtd = a->v34.p2.rtd;
    c.echo_delay = a->echo_delay;
    c.hi_carrier = a->v34.p2.info1a.hi_carrier;
    c.max_up_rate = a->max_up; c.max_down_rate = a->max_down;
    c.shift = a->cfg.k56_shift;
    c.alaw = a->p2cfg.alaw;
    c.md_ms = a->v34.p2.md_len * 35;
    c.real = (a->cfg.k56_opts & ANS_K56_OPT_REAL) != 0;
    c.ours58_60 = (a->cfg.k56_opts & ANS_K56_OPT_58_60) != 0;
    /* spec K6: no TRN1B when the MS selected version 1, with both options */
    c.no_trn1b = (a->cfg.modes & ANS_MODE_K56_V1) && (a->cfg.k56_opts & ANS_K56_OPT_V1_NO_TRN1B)
                 && ((a->k56 & ANS_K56_VER_MASK) >> ANS_K56_VER_SHIFT) == 1;
    c.getbit = a->cfg.getbit; c.putbit = a->cfg.putbit; c.user = a->cfg.user;
    ans_enter(a, ANS_K56); a->t = 0; a->pcm = 0xff;
    if (a->v34.p2.sym_rate != 3200 || k56d_init(&a->u.k56, &c) != 0) ans_fail(a, ANS_END_K56_FAILED);
}

static int16_t tick_k56(answer_t *a, int16_t rx)
{
    k56d_t *d = &a->u.k56;
    int16_t tx;
    a->pcm = k56d_tick(d, rx);
    tx = (int16_t)v90_octet_linear(a->p2cfg.alaw, a->pcm);
    if (d->state == K56D_ENDED) {
        /* past the point of no return (k56 design, decision 7): a
         * start-up or a renegotiation that did not reach data mode is
         * said as K56flex's; in data mode the upstream's loss, our
         * cleardown and the client's (an MP with rate 0) end it */
        ans_fail(a, d->error == K56D_ERR_HANGUP ? ANS_END_CLEARDOWN_OURS
                    : d->error == K56D_ERR_CLEARDOWN ? ANS_END_CLEARDOWN_FAR     /* its renegotiation MP, rate 0 */
                    : a->connected && (d->error == K56D_ERR_CARRIER || d->error == K56D_ERR_FRAMES || d->error == K56D_ERR_DEAF) ? ANS_END_LOST
                    : ANS_END_K56_FAILED);
        tx = 0;
    } else if (d->state == K56D_RETRAIN) {
        /* its tone B in data mode or in its renegotiation (decision 14):
         * retrains in a row, the third ends the call as K56flex's.
         * K56flex's own counting, not an rt_policy_t: the retrain is
         * counted (retrains too) and the clock restarted before the limit
         * is checked, the end is K56flex's, and data mode forgets them all
         * at once after K56_RT_DATA_MS on a clock that runs only while
         * there are any */
        ans_rt_count(a, WHY_FAR); a->retraining = 1; a->rt_clock = 0;
        if (++a->rt_recent >= K56_MAX_RETRAINS) { ans_fail(a, ANS_END_K56_FAILED); return 0; }
        ans_enter(a, ANS_K56RT); a->t = 0; tx = 0;
    } else if (d->state == K56D_DATA) {
        a->connected = 1; a->modulation = ANS_MOD_K56;
        a->bitrate = k56d_down_rate(d); a->rx_bitrate = k56d_up_rate(d);
        a->retraining = 0;
        /* data again: once it holds, the retrains before it are not in a row */
        if (a->rt_recent && ++a->rt_clock >= MS(K56_RT_DATA_MS)) { a->rt_clock = 0; a->rt_recent = 0; }
    } else if (a->connected) {
        /* no data moves: the client's renegotiation, or its retrain (from ANS_K56RT) */
        a->retraining = d->state != K56D_RENEG;
    }
    return tx;
}

static int k56_cleardown(answer_t *a) { return k56d_cleardown(&a->u.k56); }
static int k56_moving(const answer_t *a) { return a->u.k56.state == K56D_DATA; }
static int k56_snr_den(const answer_t *a, int64_t *num, int64_t *den)
{
    *num = 65536; *den = a->u.k56.up.rx.mse;         /* the V.34 upstream */
    return 0;
}
static int k56_rtd(const answer_t *a) { return a->v34.p2.rtd; }
static int k56_echo_delay(const answer_t *a) { return a->u.k56.ecd.delay; }

/* only the client renegotiates */
static int far_cev(const answer_t *a) { (void)a; return CEV_FAR; }
const ans_scheme_t ans_k56 = { tick_k56, k56_cleardown, NULL, k56_moving, k56_snr_den, k56_rtd, k56_echo_delay, NULL, far_cev, 1 };

/* ---- ans_k56rt: ANS_K56RT ---- */

static int16_t tick_k56rt(answer_t *a, int16_t rx)
{
    int16_t tx;
    /* the client's retrain (k56 design, decision 14; V.34 11.5): 70 ms
     * of silence, then Phase 2 of a retrain with INFO1a flagged again
     * (no INFO0: its INFO0c of the first holds); our flagged INFO1a
     * starts K56flex afresh. Anything else (INFO1c 0x200, Phase 2
     * failed, too long) ends the call: no way back to V.34. */
    if (a->t <= MS(70)) {
        if (a->t == MS(70)) {
            p2ans_cfg c;
            memset(&c, 0, sizeof c);
            c.level = a->v34.cfg.level;
            c.io_delay = a->v34.cfg.io_delay > 0 ? a->v34.cfg.io_delay : 0;
            c.sr_mask = a->v34.cfg.sr_mask;
            c.max_rate = a->v34.cfg.max_rx_rate;
            c.k56 = (a->p2cfg.alaw ? 2 : 1)         /* 2: A-law (spec K7) */
                    | P2N_K56_KEEP;                 /* 3200 baud when it asks for K56flex again */
            p2ans_init_retrain(&a->v34.p2, &c, &a->v34.info0c);
        }
        return 0;
    }
    tx = p2ans_tick(&a->v34.p2, rx);
    if (a->v34.p2.state == P2N_K56) {
        ans_start_k56(a); tx = 0;
    } else if (a->v34.p2.state == P2N_DONE || a->v34.p2.state == P2N_FAILED || a->v34.p2.state == P2N_X2
               || a->t > MS(K56_RT_MS)) {
        ans_fail(a, ANS_END_K56_FAILED); tx = 0;
    }
    return tx;
}

/* between engines: the echo delay is the modulation's */
const ans_scheme_t ans_k56rt = { tick_k56rt, NULL, NULL, NULL, NULL, NULL, ans_mod_echo_delay, NULL, NULL, 0 };
