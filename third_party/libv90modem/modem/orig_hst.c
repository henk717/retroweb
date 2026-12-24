/* HST calling (0.9.0, #66): see orig.h, "HST", and modem/hst_pump.h.
 *
 * Clean room: the calling side's sequence comes from George's own USR
 * Courier recordings (a Courier calling: its XID with the USR set, its DM
 * 01 0F some 70 ms after the response, its V.22bis carrier off 113 ms
 * after the DM's end, its back channel 969 ms after that, 75 ms after the
 * answerer's AB at the tap, 110 to 120 ms of scrambled ones and 190 ms of
 * flags before its first MNP frame, the LA; hst-facts `Call start`
 * [REC]) and from this library's own HST answerer (modem/ans_hst.c),
 * whose pump this side shares, holding the back channel from the start:
 * the forward channel is the answerer's, at HST_XID_OPEN_CODE (9600)
 * until the rules of hst_pump.h change it.
 *
 * The switch (`xs`, HST_XS_*), from the commit:
 *  - CUT: V.22bis on, the endpoint's bits (the DM) until it is between
 *    frames (link.ep_idle, at most HST_XID_CUT_MS), then ones for
 *    HST_XID_DM_OFF_MS (cut 2), then our carrier off;
 *  - GAP: our forward receiver listens for the answerer's AB, at the
 *    opening code, from its matched filter (no equaliser kept); our back
 *    transmitter's preamble starts once AB is under way (as a reversal's
 *    HST_REV_LISTEN does), or HST_XID_CALL_BACK_MS after our carrier went;
 *  - done once the receiver is in data and the back transmitter past its
 *    preamble: data moves (retraining 0), link.trained lets MNP's first
 *    frame go, and the pump's own tick takes over. Not done within
 *    HST_XID_CALL_FAIL_MS of the commit: ORIG_END_HST_FAILED. */
#include <string.h>
#include "orig.h"
#include "suphst.h"
#define MS(ms) ((int32_t)(ms) * 8)

static void hst_fail(orig_t *o, int why) { o->phase = ORIG_FAILED; o->connected = 0; o->end = why; o->t = 0; }

/* the pump (modem/hst_pump.h) on orig_t, holding the back channel from the
 * start; the answerer's HST options (orig_cfg.hst_opts: the level, the
 * forward ceiling, V90M_OPT_HST_ADAPT's rules, which apply holding forward
 * after a reversal) as the answerer has them */
#define HP_T                     orig_t
#define HP_H(a)                  (&(a)->e.hst.h)
#define HP_RETRAINING(a)         ((a)->e.hst.retraining)
#define HP_RT_COUNT(a, why)      ((a)->e.hst.retrains++, callev_retrain(&(a)->ev, why))
#define HP_FAIL(a, end)          hst_fail(a, end)
#define HP_END_LOST              ORIG_END_LOST
#define HP_END_HST_FAILED        ORIG_END_HST_FAILED
#define HP_END_RETRAIN_FAILED    ORIG_END_RETRAIN
#define HP_END_CLEARDOWN_FAR     ORIG_END_CLEARDOWN
#define HP_END_CLEARDOWN_OURS    ORIG_END_HANGUP
#define HP_IN_PUMP(a)            ((a)->phase == ORIG_HST)
#define HP_MOD_HST               ORIG_MOD_HST
#define HP_FULL_LEVEL(a)         (((a)->cfg.hst_opts & ORIG_HST_OPT_FULL_LEVEL) != 0)
#define HP_FWD_FULL(a)           (((a)->cfg.hst_opts & ORIG_HST_OPT_FWD_FULL) != 0)
#define HP_ADAPT
#include "hst_pump.h"

void orig_hst_xid_open(orig_t *o)
{
    hst_t *h = &o->e.hst.h;
    int cap = best_code(rates_under(o->cfg.max_rx_bps)), up = best_code(rates_under(o->cfg.max_tx_bps));
    uint8_t fwd = fwd_cap(o);
    /* a new call for the mailbox (hst_link.h): zeroed here, never again in
     * it. The forward channel is the one we receive: our offer, and our
     * cap on it, from max_rx_bps; after a reversal we send there, under
     * the pump's ceiling and max_tx_bps */
    memset(h, 0, sizeof *h);
    o->e.hst.retraining = o->e.hst.retrains = 0;
    h->link.offer_rates = rates_under(o->cfg.max_rx_bps);
    h->link.cap_up_code = (uint8_t)(cap ? cap : 2);
    h->link.cap_fwd_code = (uint8_t)(up && up < fwd ? up : fwd);
    h->link.role = HST_ROLE_BACK;
    h->link.fwd_code = HST_XID_OPEN_CODE;
    o->hst_xid = 1;
}

hst_link_t *orig_hst_link(orig_t *o, int *state)
{
    if (o->phase == ORIG_HST) { *state = HST_LINK_ON; return &o->e.hst.h.link; }
    /* a V.22bis call that may become HST through the XID, until declined */
    if (o->phase == ORIG_V22 && o->hst_xid && !o->e.hst.h.link.xid_declined) {
        *state = HST_LINK_XID;
        return &o->e.hst.h.link;
    }
    *state = o->connected || o->phase == ORIG_FAILED ? HST_LINK_NONE : HST_LINK_UNDECIDED;
    return NULL;
}

/* CUT: V.22bis's bits, the endpoint's until it is between frames (its DM
 * and closing flag out: ep_idle is read after each), then ones */
static int cut_getbit(void *u)
{
    orig_t *o = (orig_t *)u;
    hst_t *h = &o->e.hst.h;
    int b;
    if (h->cut) return 1;
    b = o->cfg.getbit(o->cfg.user) & 1;
    if (h->link.ep_idle) h->cut = 1;
    return b;
}

/* hst_t.ad (HST_AD_*), as the answerer's ad_rules: with V90M_OPT_HST_ADAPT
 * the forward ceiling's rule unless V90M_OPT_HST_FWD_FULL, the level's
 * unless V90M_OPT_HST_FULL_LEVEL */
static int ad_rules(const orig_t *o)
{
    unsigned x = o->cfg.hst_opts;
    if (!(x & ORIG_HST_OPT_ADAPT)) return 0;
    return (x & ORIG_HST_OPT_FWD_FULL ? 0 : HST_AD_CAP) | (x & ORIG_HST_OPT_FULL_LEVEL ? 0 : HST_AD_LVL);
}

void orig_start_hst_xid(orig_t *o)
{
    hst_t *h = &o->e.hst.h;
    h->xid = 1;
    h->xs = HST_XS_CUT; h->xt = 0;
    h->code = h->next = HST_XID_OPEN_CODE;
    h->lane = h->link.back300 ? 1 : 0;
    h->ad = ad_rules(o);
    suphst_start(h);                      /* the rules' state (suphst.c) */
    h->la_seen = 1;                       /* no post-LA retrain: the XID agreed the rates */
    h->cut = 0;
    o->e.leg.v22.tx.getbit = cut_getbit; o->e.leg.v22.tx.user = o;
    o->e.hst.retraining = 1;              /* DATA_STOPPED; connected stays */
    o->phase = ORIG_HST; o->t = 0;
}

/* the switch from V.22bis (orig_start_hst_xid): CUT, GAP; done */
static int16_t tick_switch(orig_t *o, int16_t rx)
{
    hst_t *h = &o->e.hst.h;
    int16_t tx = 0;
    if (o->t > MS(HST_XID_CALL_FAIL_MS)) { hst_fail(o, ORIG_END_HST_FAILED); return 0; }
    if (h->xs == HST_XS_CUT) {
        h->xt++;
        /* the DM out (or HST_XID_CUT_MS gone): ones from here, xt counting them */
        if (h->cut == 1 || (!h->cut && h->xt >= MS(HST_XID_CUT_MS))) { h->cut = 2; h->xt = 0; }
        if (h->cut != 2 || h->xt < MS(HST_XID_DM_OFF_MS)) return v22m_tick(&o->e.leg.v22, rx);
        /* our carrier off: the forward receiver listens; the back
         * transmitter waits silent, ones from the endpoint's place while
         * the answerer's training is awaited (back_getbit); the forward
         * transmitter silent and the back receivers ready, for a reversal */
        h->cut = 0;
        hst_frx_init(&h->frx);
        hst_frx_set_code(&h->frx, h->code);
        hst_btx_init(&h->btx, back_bps(h), hst_level(o), back_getbit, o);
        hst_ftx_init(&h->ftx, hst_level(o), fwd_getbit, o);
        hst_det_init(&h->det);
        h->rev = HST_REV_LISTEN;
        h->xs = HST_XS_GAP; h->xt = 0;
        return 0;
    }
    /* GAP */
    h->xt++;
    fwd_rx(o, rx);
    if (h->btx.mode == HST_BTX_SILENT
        && ((hst_frx_state(&h->frx) >= HST_FRX_AB && hst_frx_state(&h->frx) <= HST_FRX_DATA)
            || h->xt >= MS(HST_XID_CALL_BACK_MS)))
        hst_btx_preamble(&h->btx);
    if (h->btx.mode != HST_BTX_SILENT) tx = hst_btx_tick(&h->btx);
    if (hst_frx_state(&h->frx) == HST_FRX_DATA && h->btx.mode == HST_BTX_DATA) {
        h->rev = HST_REV_NONE;
        h->xs = HST_XS_NONE;
        h->link.trained = 1;              /* MNP's first frame may go (v42ec's HST window) */
        h->link.fwd_code = h->code;
        o->modulation = ORIG_MOD_HST;
        o->bitrate = h->link.tx_bps = back_bps(h);
        o->rx_bitrate = h->link.rx_bps = 2400 * h->code;
        o->e.hst.retraining = 0;          /* RATES, then DATA_MOVING */
    }
    return tx;
}

/* the switch's tick, then the pump's: V90M_OPT_HST_ADAPT's (tick_ad, which
 * acts holding forward only, after a reversal) or the plain one */
int16_t orig_hst_tick(orig_t *o, int16_t rx)
{
    const hst_t *h = &o->e.hst.h;
    if (h->xs != HST_XS_NONE) return tick_switch(o, rx);
    return h->ad ? tick_ad(o, rx) : tick_hst(o, rx);
}

int orig_hst_cleardown(orig_t *o)
{
    /* the switch: no carrier of ours worth a tail yet */
    if (o->phase == ORIG_HST && o->e.hst.h.xs != HST_XS_NONE) {
        hst_fail(o, ORIG_END_HANGUP);
        return 0;
    }
    return cleardown(o);
}

int orig_hst_retrain(orig_t *o)
{
    if (o->e.hst.h.xs != HST_XS_NONE) return -1;
    return retrain(o);
}

int orig_hst_snr(const orig_t *o, int64_t *num, int64_t *den)
{
    if (o->e.hst.h.xs != HST_XS_NONE) return -1;
    return snr_den(o, num, den);
}

unsigned orig_hst_reversals(const orig_t *o)
{
    return o->modulation == ORIG_MOD_HST ? (unsigned)o->e.hst.h.reversals : 0u;
}
