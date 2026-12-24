/* The answering modem's HST scheme (modem/ans_scheme.h): ANS_HST_WAIT and
 * ANS_HST (spec "The answering sequence", "HST pump", "Retrain, watchdogs,
 * cleardown and end codes"; decisions 9, 18 to 21, 25).
 *
 * ANS_HST_WAIT (a caller sent neither CM nor AA during ANSam, HST offered
 * and an MNP endpoint linked): silence, the back channel's detector on
 * what we hear (u.hst.det). It fires: ANS_HST. Not by HST_W_MS (nor, while
 * its energy stage holds, by HST_W_MAX_MS): V.22bis or V.21 exactly as
 * without HST (ans_start_no_cm).
 *
 * ANS_HST, the point of no return, holding the forward channel:
 *  - our forward transmitter's long training at HST_OPEN_CODE, then data:
 *    scrambled ones for HST_ONES_N samples after each training (the far
 *    receiver enters data on them; without them it lost our first frame,
 *    the LR, and MNP took one T401 more), getbit's bits from then on;
 *  - both back receivers (the detector's, carrying on locked): the bits of
 *    the locked one go on, the agreed speed's when it is locked (before the
 *    agreement 450 first), into the mailbox's pre-connect ring until
 *    connected and to putbit from the sample connected comes up on (the
 *    pump contract, v42/hst_link.h: never both, and the mailbox is never
 *    zeroed within the call);
 *  - connected once our training has gone out (link.trained), with its
 *    ones, and a back receiver is locked: tx_bps the opening rate, rx_bps
 *    that receiver's;
 *  - the caller's confirming LA (link.la_rx, MNP up) with a rate agreed
 *    (agreed_rates): the short training at the best agreed code, a retrain
 *    at the API (retraining, retrains; decision 21), tx_bps the new rate
 *    when it is over. Plain MNP (no 0xC0 agreed) keeps the opening rate.
 *    The back channel's bits go on through it (the endpoint holds its
 *    timers between line_stopped and line_restored);
 *  - the backstop: no MNP link (la_rx) 15 s after ANS_HST began ends the
 *    call ANS_END_HST_FAILED; connected, no back carrier (neither back
 *    receiver locked) for 5 s, ANS_END_LOST.
 * Channel reversal (spec "Channel reversal", decision 13; Task 21), both
 * roles, `rev` (HST_REV_*):
 *  - holding forward, the endpoint's LNA granting the caller's 0x1R has
 *    drained (rev_lna_sent): GRANT, HST_REV_HOLD_MS of its flags, then from the
 *    endpoint's first bit between frames ones (`cut`; under the BinModem
 *    profile V.17's turn-off, HST_BM_TOFF_ONES symbols of them); the
 *    switch: our forward carrier stops; the back receivers' held bits go
 *    to putbit and the receivers are left; 8 ones to putbit (the
 *    endpoint's HDLC receiver aborts: reset for the new channel, [BM]);
 *    our back transmitter starts (preamble, then ones: getbit not called)
 *    at the agreed back speed; the forward receiver listens, from the
 *    equaliser kept from our last time on it (eq_fwd). LISTEN until it is
 *    in data: epoch (the endpoint's LTs go again, and it acknowledges
 *    anew), getbit's bits on the back channel. Not heard within
 *    HST_REV_BOUND_MS (or not in data 2 s later): the forward channel
 *    taken back with a short training, as a retrain;
 *  - holding back, our 0x1R's LNA (rev_lna_rx; a rate change pending,
 *    ours or the holder's, withdrawn: the far end has switched): our back
 *    transmitter stops at once, the forward equaliser kept, 8 ones to
 *    putbit, both back receivers afresh; GAP, HST_REV_GAP_MS; then TRAIN,
 *    our short training at R (the far receiver kept its equaliser) and its
 *    HST_ONES_N ones (getbit not called), then epoch.
 * At each switch tx and rx exchange (RATES) and data does not stop
 * (moving stays 1); `reversals` counts the agreed ones. The taking back is
 * a retrain only (data stops; the far end never switched).
 * Rate changes (spec "Rate changes", decision 15; Task 22b), `rc`
 * (HST_RC_*):
 *  - holding forward, the far end's 0x2R/0x3R once our granting LNA has
 *    gone (rate_order): from the endpoint's first bit between frames, the
 *    switch by marks (hst_ftx_marks_switch; under HST_3R_TRAINS, or with
 *    4800 either side, a training instead), or 20 ms of ones and the short
 *    training at R, a retrain; then epoch. Recovery: the endpoint's
 *    `recover` (nothing acknowledged for 2 x T401) with a back receiver
 *    locked: the short training at the rate in force, a retrain;
 *  - holding back, the supervisor's rules (suphst.c; hst.h HST_UP_MS ...)
 *    ask (ln_req): 0x3R up, 0x2R down or again; the holder's change (rate_order: the LNA to ours,
 *    or its own) is followed by the forward receiver, armed for the marks
 *    (hst_frx_arm_switch) or for a training (hst_frx_arm_train, armed at
 *    the request already, as the LNA may be lost); a training stops data
 *    (retraining) once under way, until the receiver is in data at R; then
 *    epoch. A change given up (not in data at R by HST_RC_BOUND_MS, the
 *    training failed) also bumps epoch, and counts as a failed retrain;
 *    an 0x3R followed that never came (the receiver in data at the code
 *    in force throughout) bumps epoch and is dropped, nothing failed.
 * Retrain, watchdogs, cleardown and end codes (spec "Retrain, watchdogs,
 * cleardown and end codes"; Task 23):
 *  - v90m_retrain: holding forward, the short training at the rate in
 *    force; holding back, our 0x2R at it (ask), data stopped once the
 *    holder's training is under way;
 *  - the watchdogs (hst.h HST_LOST_MS ...): holding forward, 5 s without a
 *    back receiver locked ends the call ANS_END_LOST; holding back, 1 s
 *    without the forward carrier asks 0x2R, 5 s takes the forward channel
 *    back (a retrain), and the first rule follows;
 *  - holding back, 3 failed retrains within 10 s at the lowest agreed
 *    rate, or the HST_CY_N-th retrain for a lost data mode within
 *    HST_CY_MS there, end the call ANS_END_RETRAIN_FAILED;
 *  - the far end's LD (link.far_ld): ANS_END_CLEARDOWN_FAR when its
 *    carrier goes, or 2 s on;
 *  - ours (v90m_cleardown, the host having released the endpoint first):
 *    with MNP up and data going out, the host's bits (the endpoint's idle
 *    flags after its LD) for HST_CLR_FWD_MS (holding forward) or
 *    HST_CLR_BACK_MS (holding back) so that the LD's end reaches the far
 *    end, then both carriers stop: ANS_END_CLEARDOWN_OURS;
 *  - after a reversal's cut, HST_REV_TAIL symbols of ones before the
 *    forward carrier stops (V.17's turn-off under the BinModem profile).
 * HST through the V.42 XID (ANS_MODE_HST_XID; the HST-XID spec, "The
 * switch"): at V.22bis CONNECTED the mailbox opens (ans_hst_xid_open:
 * zeroed, our offer and cap); the endpoint's commit (link.xid_commit) is
 * ans_start_hst_xid, the point of no return, `xs` (HST_XS_*):
 *  - CUT: V.22bis goes on until the endpoint is between frames (ep_idle),
 *    at most HST_XID_CUT_MS; then our carrier stops;
 *  - GAP: HST_XID_GAP_MS of silence from that sample;
 *  - WAIT: from its first symbol the Courier's training at 9600
 *    (hst_ftx_train_courier), the back receivers afresh, only the agreed
 *    lane (link.back300) heard; once the training and its HST_ONES_N ones
 *    are out and that lane is locked: HST at 9600, tx_bps / rx_bps,
 *    retraining 0 (DATA_MOVING; DATA_STOPPED came at the commit; no second
 *    CONNECTED). No lock HST_XID_BACK_MS after our first AB:
 *    ANS_END_HST_FAILED (no V.22bis to go back to).
 * From there as above, except that there is no post-LA retrain (the rates
 * are the XID's; la_seen preset) and the backstop counts from the commit.
 * The switch counts no retrain. */
#include <string.h>
#include "ans_scheme.h"
#include "suphst.h"

#define MS(ms) ((int32_t)(ms) * 8)

/* the pump (modem/hst_pump.h) on answer_t */
#define HP_T                     answer_t
#define HP_H(a)                  (&(a)->u.hst)
#define HP_RETRAINING(a)         ((a)->retraining)
#define HP_RT_COUNT(a, why)      ans_rt_count(a, why)
#define HP_FAIL(a, end)          ans_fail(a, end)
#define HP_END_LOST              ANS_END_LOST
#define HP_END_HST_FAILED        ANS_END_HST_FAILED
#define HP_END_RETRAIN_FAILED    ANS_END_RETRAIN_FAILED
#define HP_END_CLEARDOWN_FAR     ANS_END_CLEARDOWN_FAR
#define HP_END_CLEARDOWN_OURS    ANS_END_CLEARDOWN_OURS
#define HP_IN_PUMP(a)            ((a)->phase == ANS_HST)
#define HP_MOD_HST               ANS_MOD_HST
#define HP_FULL_LEVEL(a)         (((a)->cfg.v8_opts & ANS_OPT_HST_FULL_LEVEL) != 0)
#define HP_FWD_FULL(a)           (((a)->cfg.v8_opts & ANS_OPT_HST_FWD_FULL) != 0)
#define HP_ADAPT
#include "hst_pump.h"

void ans_start_hst_wait(answer_t *a)
{
    hst_t *h = &a->u.hst;
    /* a new call: the mailbox zeroed here, never again until the next one */
    memset(h, 0, sizeof *h);
    hst_det_init(&h->det);
    ans_enter(a, ANS_HST_WAIT); a->t = 0;
    ans_step(a, ANS_MOD_HST);       /* (after V.8 with nothing in common: used_v8, no step) */
}

void ans_hst_xid_open(answer_t *a)
{
    hst_t *h = &a->u.hst;
    int cap;
    /* a new call for the mailbox (hst_link.h): zeroed here, never again in it */
    memset(h, 0, sizeof *h);
    h->link.offer_rates = rates_under(a->max_down);
    cap = best_code(rates_under(a->max_up));
    h->link.cap_up_code = (uint8_t)(cap ? cap : 2);
    h->link.cap_fwd_code = fwd_cap(a);
    h->link.role = HST_ROLE_FWD;
    h->link.fwd_code = HST_XID_OPEN_CODE;
}

/* CUT: V.22bis's bits, the endpoint's until it is between frames (its
 * bits come 4 to a symbol: ep_idle is read after each), then marks */
static int cut_getbit(void *u)
{
    answer_t *a = (answer_t *)u;
    hst_t *h = &a->u.hst;
    int b;
    if (h->cut) return 1;
    b = a->cfg.getbit(a->cfg.user) & 1;
    if (h->link.ep_idle) h->cut = 1;
    return b;
}

/* hst_t.ad (HST_AD_*): with ANS_OPT_HST_ADAPT, the forward ceiling's rule
 * unless ANS_OPT_HST_FWD_FULL, the level's unless ANS_OPT_HST_FULL_LEVEL */
static int ad_rules(const answer_t *a)
{
    unsigned o = a->cfg.v8_opts;
    if (!(o & ANS_OPT_HST_ADAPT)) return 0;
    return (o & ANS_OPT_HST_FWD_FULL ? 0 : HST_AD_CAP) | (o & ANS_OPT_HST_FULL_LEVEL ? 0 : HST_AD_LVL);
}

void ans_start_hst_xid(answer_t *a)
{
    hst_t *h = &a->u.hst;
    h->xid = 1;
    h->xs = HST_XS_CUT; h->xt = 0;
    h->code = h->next = HST_XID_OPEN_CODE;
    h->lane = h->link.back300 ? 1 : 0;
    h->ad = ad_rules(a);
    suphst_start(h);                      /* the rules' state (suphst.c) */
    h->la_seen = 1;                       /* no post-LA retrain: the XID agreed the rates */
    h->cut = 0;
    a->v22.tx.getbit = cut_getbit; a->v22.tx.user = a;
    a->retraining = 1;                    /* DATA_STOPPED; connected stays */
    ans_enter(a, ANS_HST); a->t = 0;
    a->s = &ans_hst_switch;                 /* ANS_HST's scheme for the switch: tick_hst tests nothing for it */
}

void ans_start_hst(answer_t *a, int det)
{
    hst_t *h = &a->u.hst;
    int cap;
    h->code = h->next = HST_OPEN_CODE;
    h->lane = det == HST_DET_300 ? 1 : 0;
    h->ad = ad_rules(a);
    suphst_start(h);                      /* the rules' state (suphst.c) */
    h->link.offer_rates = rates_under(a->max_down);       /* decision 20 */
    cap = best_code(rates_under(a->max_up));
    h->link.cap_up_code = (uint8_t)(cap ? cap : 2);
    h->link.cap_fwd_code = fwd_cap(a);
    h->link.role = HST_ROLE_FWD;
    h->link.fwd_code = h->code;
    h->link.tx_bps = 2400 * h->code;
    h->link.rx_bps = lane_bps(h->lane);
    hst_ftx_init(&h->ftx, hst_level(a), fwd_getbit, a);
    hst_ftx_train(&h->ftx, h->code, 1);
    ans_enter(a, ANS_HST); a->t = 0;
    if (h->ad) a->s = &ans_hst_ad;        /* V90M_OPT_HST_ADAPT's rules: their own tick (tick_ad) */
}

static int16_t tick_wait(answer_t *a, int16_t rx)
{
    hst_t *h = &a->u.hst;
    int det = hst_det_tick(&h->det, rx);
    if (det) { ans_start_hst(a, det); return 0; }
    /* W; past it only while the band's energy holds, up to HST_W_MAX_MS */
    if (a->t >= MS(HST_W_MS) && (a->t >= MS(HST_W_MAX_MS) || !hst_det_energy(&h->det))) {
        /* a caller that sent V.8 CM with nothing in common (tick_v8): no common mode, as before 0.9.0 */
        if (h->v8_nocommon) ans_fail(a, ANS_END_NO_COMMON);
        else ans_start_no_cm(a);
    }
    return 0;
}

/* the switch from V.22bis (ans_start_hst_xid): CUT, GAP, WAIT */
static int16_t tick_xid(answer_t *a, int16_t rx)
{
    hst_t *h = &a->u.hst;
    int16_t tx;
    int k, n;
    switch (h->xs) {
    case HST_XS_CUT:
        /* the octet in hand (the endpoint's flags) finished, then off */
        if (h->cut || h->xt >= MS(HST_XID_CUT_MS)) {
            h->cut = 0;
            h->xs = HST_XS_GAP; h->xt = 0;
            /* committed by the carrier's loss (the DM lost): the gap counts
             * from where the DM would have ended, as after a DM: the
             * caller's carrier off after it, our carrier detect's release
             * and cd_run (frozen since the commit) earlier */
            if (h->link.xid_by == HST_XID_BY_CARRIER) {
                int32_t late = a->cd_run + MS(HST_XID_CD_REL_MS + HST_XID_DM_OFF_MS);
                h->xt = late < MS(HST_XID_GAP_MS) ? late : MS(HST_XID_GAP_MS) - 1;
            }
            return 0;
        }
        h->xt++;
        return v22m_tick(&a->v22, rx);
    case HST_XS_GAP:
        if (++h->xt < MS(HST_XID_GAP_MS)) return 0;
        /* our first AB symbol begins with this sample */
        hst_ftx_init(&h->ftx, hst_level(a), fwd_getbit, a);
        hst_ftx_train_courier(&h->ftx, HST_XID_OPEN_CODE);
        hst_det_init(&h->det);
        h->ones = 0; h->quiet = 0;
        h->xs = HST_XS_WAIT; h->xt = 0;
        break;
    default:   /* HST_XS_WAIT */
        if (a->t > MS(HST_FAIL_MS) || ++h->xt > MS(HST_XID_BACK_MS)) { ans_fail(a, ANS_END_HST_FAILED); return 0; }
        break;
    }
    /* the agreed lane alone */
    hst_det_rx(&h->det, rx);
    n = h->det.nb[h->lane];
    for (k = 0; k < n; k++) a->cfg.putbit(a->cfg.user, h->det.rx[h->lane].bits[k]);
    tx = hst_ftx_tick(&h->ftx);
    if (!hst_ftx_in_data(&h->ftx)) h->ones = 0;
    else {
        h->link.trained = 1;
        if (h->ones < HST_ONES_N) h->ones++;
    }
    if (h->ones >= HST_ONES_N && hst_brx_locked(&h->det.rx[h->lane])) {
        a->modulation = ANS_MOD_HST;
        a->bitrate = h->link.tx_bps = 2400 * h->code;
        a->rx_bitrate = h->link.rx_bps = lane_bps(h->lane);
        h->link.fwd_code = h->code;
        a->retraining = 0;                /* RATES, then DATA_MOVING */
        h->xs = HST_XS_NONE;
        a->s = h->ad ? &ans_hst_ad : &ans_hst;   /* the switch done: ANS_HST's own scheme */
    }
    return tx;
}

static int16_t tick(answer_t *a, int16_t rx)
{
    return a->phase == ANS_HST_WAIT ? tick_wait(a, rx) : tick_hst(a, rx);
}

const ans_scheme_t ans_hst = { tick, cleardown, retrain, NULL, snr_den, NULL, NULL, NULL, NULL, 0 };
/* ANS_HST from the XID commit until the back lane is locked (ans_start_hst_xid,
 * tick_xid): the same scheme but its tick, so that tick_hst, at every sample
 * of every HST call, tests nothing for the switch */
const ans_scheme_t ans_hst_switch = { tick_xid, cleardown, retrain, NULL, snr_den, NULL, NULL, NULL, NULL, 0 };
/* ANS_HST with V90M_OPT_HST_ADAPT: the same scheme but its tick (tick_ad) */
const ans_scheme_t ans_hst_ad = { tick_ad, cleardown, retrain, NULL, snr_den, NULL, NULL, NULL, NULL, 0 };
