/* The HST pump: what the answerer (modem/ans_hst.c, ANS_HST) and the caller
 * (modem/orig_hst.c, ORIG_HST; issue #66) share. Holding either channel,
 * channel reversal, rate changes, the watchdogs, retrain, cleardown and the
 * SNR, as ans_hst.c's header describes them for the answerer; the caller
 * runs the same rules from the other side (it holds the back channel
 * first). Not a header of its own: the body of the pump, which each of
 * those two files includes once, after defining
 *   HP_T                  the modem's type (answer_t, orig_t)
 *   HP_H(a)               its hst_t
 *   HP_RETRAINING(a)      its retraining flag (an lvalue)
 *   HP_RT_COUNT(a, why)   a retrain counted, begun by why (WHY_* of callev.h)
 *   HP_FAIL(a, end)       the call ended, end one of its codes
 *   HP_END_LOST, HP_END_HST_FAILED, HP_END_RETRAIN_FAILED,
 *   HP_END_CLEARDOWN_FAR, HP_END_CLEARDOWN_OURS
 *   HP_IN_PUMP(a)         1 while the modem is in the pump's phase
 *   HP_MOD_HST            the modulation number of HST
 *   HP_FULL_LEVEL(a)      V90M_OPT_HST_FULL_LEVEL's (0 or 1)
 *   HP_FWD_FULL(a)        V90M_OPT_HST_FWD_FULL's (0 or 1)
 *   HP_ADAPT              defined: V90M_OPT_HST_ADAPT's rules (tick_ad)
 * and MS(ms), samples in ms. Each file compiles the pump on its own modem,
 * with no indirection: the answerer's code is what it was before the
 * caller came, and its cost with it. Everything here is static: each file
 * has its own copy. The modem's fields used directly (both types have
 * them): connected, bitrate, rx_bitrate, modulation, t, cfg.level,
 * cfg.getbit, cfg.putbit, cfg.user. Without HP_T (make check-headers'
 * alone) it is empty; an includer that forgot the macros fails on the
 * pump's functions it calls. */
#ifdef HP_T

static int lane_bps(int lane) { return lane ? 300 : 450; }

/* the forward transmitter's bits: the host's while data moves, ones before
 * and through a retrain or a reversal's training (getbit is called only
 * then) */
static int fwd_getbit(void *u)
{
    HP_T *a = (HP_T *)u;
    hst_t *h = HP_H(a);
    int b;
    if (!a->connected || HP_RETRAINING(a) || h->rev == HST_REV_TRAIN || h->cut) { h->link.tx_break = 1; return 1; }
    b = a->cfg.getbit(a->cfg.user) & 1;
    /* a reversal granted, HST_REV_HOLD_MS over: from the endpoint's first bit
     * between frames on, ones until the switch (a symbol's bits seldom end
     * on an octet's boundary) */
    if (h->rev == HST_REV_GRANT && h->rt >= MS(HST_REV_HOLD_MS) && h->link.ep_idle) h->cut = 1;
    /* a rate change granted, our LNA gone: likewise, the change at the cut */
    if (h->rc == HST_RC_WAIT && h->link.ep_idle) h->cut = 1;
    return b;
}

/* the back transmitter's (holding the back channel): the host's once the
 * far end's training is in, ones before (its back receiver starts with its
 * training) */
static int back_getbit(void *u)
{
    HP_T *a = (HP_T *)u;
    if (HP_H(a)->rev == HST_REV_LISTEN) { HP_H(a)->link.tx_break = 1; return 1; }
    return a->cfg.getbit(a->cfg.user) & 1;
}

/* 0xC0's rates (bit n: code n, 2400n bit/s) for a ceiling in bit/s, 0 none */
static uint8_t rates_under(int bps)
{
    uint8_t m = 0;
    int n;
    for (n = 2; n <= 6; n++) if (bps <= 0 || 2400 * n <= bps) m = (uint8_t)(m | 1u << n);
    return m;
}

/* the highest code in a rate mask, 0 none */
static int best_code(unsigned rates)
{
    int n;
    for (n = 6; n >= 2; n--) if (rates & (1u << n)) return n;
    return 0;
}

/* our HST level and our forward channel's ceiling, a code: the
 * supervisor's rules (suphst.c), from HP_FULL_LEVEL (V90M_OPT_HST_FULL_LEVEL)
 * and HP_FWD_FULL (V90M_OPT_HST_FWD_FULL) */
static int hst_level(const HP_T *a)
{
    if (HP_H(a)->lvl) return HP_H(a)->lvl;           /* the level rule's (V90M_OPT_HST_ADAPT) */
    return suphst_level(a->cfg.level, HP_FULL_LEVEL(a));
}

static uint8_t fwd_cap(const HP_T *a)
{
    return suphst_fwd_cap(HP_FWD_FULL(a));
}

/* a short training of ours at code (a retrain, recovery, a rate change by
 * training, a reversal's): on a call started through the XID the
 * Courier's short form (hst_ftx_train_courier), the only one a Courier was
 * seen to send and take [REC]; else 0.7's short form */
static void short_train(hst_t *h, int code)
{
    if (h->xid) hst_ftx_train_courier(&h->ftx, code);
    else hst_ftx_train(&h->ftx, code, 0);
}

/* the back receivers: the lane whose bits go on, and those bits */
static void back_rx(HP_T *a, int16_t rx)
{
    hst_t *h = HP_H(a);
    hst_brx_t *r;
    int pref = h->link.agreed && h->link.agreed_rates && h->link.back300 ? 1 : 0, k, n;
    hst_det_rx(&h->det, rx);
    if (hst_brx_locked(&h->det.rx[pref])) h->lane = pref;
    else if (hst_brx_locked(&h->det.rx[1 - pref])) h->lane = 1 - pref;
    r = &h->det.rx[h->lane];
    n = h->det.nb[h->lane];               /* locked, or the bits a lost lock releases */
    for (k = 0; k < n; k++) {
        if (a->connected) a->cfg.putbit(a->cfg.user, r->bits[k]);
        else (void)hst_pre_put(&h->link, r->bits[k]);
    }
}

/* ------------------------------------------------------------ rate changes
 * (spec "Rate changes"; hst.h HST_UP_MS ...; Task 22b) */

/* a change carried out with a training, not by marks: 0x2R; 0x3R under
 * HST_3R_TRAINS; code 2 on either side (no trellis to carry on) */
static int by_training(const hst_t *h, int order)
{
    return (order & 0xF0) == 0x20 || HST_3R_TRAINS || (order & 15) == 2 || h->code == 2;
}

/* nothing pending, at a switch of role: what the endpoint or the rules
 * left for the other role is stale */
static void rc_clear(hst_t *h)
{
    h->rc = HST_RC_NONE;
    h->rc_late = 0;                       /* an LNA still owed us belongs to the old role (m1) */
    h->link.rate_order = 0;
    h->link.ln_req = 0;
    h->link.ln_own = 0; h->own_order = 0;
    h->link.ln_acted = 0;
    h->link.recover = 0;
    h->fq = 0;
    suphst_role(h);
}

/* holding back, the rules' request: the endpoint sends it (ln_req) and
 * holds its LTs until the epoch. A training's: the receiver armed for it
 * at once, as the LNA may be lost where the training is not. A switch by
 * marks: armed once the endpoint has taken it (rate_back), data going on
 * at the code in force meanwhile */
static void ask(HP_T *a, int order, int why)
{
    hst_t *h = HP_H(a);
    int up = (order & 0xF0) == 0x30, r = order & 15;
    supnote(&h->note, SUPR_HST_ASK, up ? SUPA_RATE_UP : r < h->code ? SUPA_RATE_DOWN : SUPA_RETRAIN,
            up ? CEV_RATE_UP : CEV_OF(why), r * 2400);
    h->ask_why = why;
    h->link.ln_req = order;
    h->rc = HST_RC_ASK; h->rc_order = order; h->rct = 0; h->rc_left = 0; h->rc_counted = 0;
    h->rc_late = 0; h->rc_wait = 0;
    h->rc_st = hst_frx_state(&h->frx);
    if (by_training(h, order)) hst_frx_arm_train(&h->frx, order & 15);
    suphst_win_reset(h);
}

/* holding back, the supervisor's decision (suphst.c) carried out: a
 * request, or the end HP_END_RETRAIN_FAILED */
static void act(HP_T *a, int d)
{
    if (d == SUPHST_END) HP_FAIL(a, HP_END_RETRAIN_FAILED);
    else if (d) ask(a, SUPHST_ORDER(d), SUPHST_WHY(d));
}

/* holding back, a retrain at r failed: the rules say what follows */
static void failed(HP_T *a, int r)
{
    act(a, suphst_failed(HP_H(a), r));
}

/* holding back, no change pending any more: the receiver disarmed, not
 * retraining */
static void rc_settle(HP_T *a)
{
    hst_t *h = HP_H(a);
    h->rc = HST_RC_NONE;
    if (hst_frx_armed(&h->frx)) hst_frx_set_code(&h->frx, h->frx.code);
    HP_RETRAINING(a) = 0;
}

/* holding back, the change pending given up: the endpoint's LTs go again,
 * the receiver disarmed; data is not stopped meanwhile (our endpoint sends
 * the next request) */
static void rc_given_up(HP_T *a)
{
    hst_t *h = HP_H(a);
    int r = h->rc_order & 15;
    rc_settle(a);
    h->link.epoch++;
    failed(a, r);
}

/* holding back, our request untaken HST_RC_UNTAKEN_MS (hst.h): withdrawn,
 * the receiver disarmed; an 0x2R a failed retrain, an 0x3R dropped */
static void rc_untaken(HP_T *a)
{
    hst_t *h = HP_H(a);
    int order = h->rc_order;
    h->link.ln_req = 0;
    rc_settle(a);
    if ((order & 0xF0) == 0x20) failed(a, order & 15);
    else suphst_win_reset(h);
}

/* holding back, an 0x3R followed but never carried out: the receiver in
 * data at the code in force all along (BinModem's 0x3R asked in its
 * turnaround, binmodem-facts.md `Online fallback`; spec "Rate changes",
 * [OURS]). Nothing changed and nothing failed: disarmed, the code in force
 * kept, no probation, the endpoint's LTs go again. An 0x2R is not dropped
 * so: the step-down after failed retrains stands (hst.h HST_RC_FAILS) */
static void rc_not_made(HP_T *a)
{
    hst_t *h = HP_H(a);
    h->rc = HST_RC_NONE;
    h->link.epoch++;
    hst_frx_set_code(&h->frx, h->frx.code);
    h->code = h->frx.code;
    h->hold_t = 0;
    HP_RETRAINING(a) = 0;
    suphst_win_reset(h);
}

/* holding back, the holder's change (rate_order: its own 0x2R/0x3R, or
 * the LNA to ours): the forward receiver follows. A training stops data
 * until the receiver is in data again (decision 21) */
static void follow(HP_T *a, int order)
{
    hst_t *h = HP_H(a);
    int r = order & 15, ours;
    if (h->rc == HST_RC_FOLLOW && h->rc_order == order) return;   /* the same again (an LNA repeated) */
    ours = h->rc == HST_RC_ASK && (h->rc_order & 15) == r;        /* the grant of ours */
    if (!ours) {
        h->rc_left = 0; h->rc_counted = 0;
        h->rc_st = hst_frx_state(&h->frx);
    }
    h->rc = HST_RC_FOLLOW; h->rc_order = order; h->rct = 0;
    h->code = r;
    if (by_training(h, order)) {
        if (hst_frx_state(&h->frx) != HST_FRX_DATA || hst_frx_armed(&h->frx) != r || !h->frx.sw_tonly)
            hst_frx_arm_train(&h->frx, r);
        HP_RETRAINING(a) = 1;
        if (!h->rc_counted) { h->rc_counted = 1; HP_RT_COUNT(a, ours ? h->ask_why : WHY_FAR); }
    } else {
        hst_frx_arm_switch(&h->frx, r);
    }
    suphst_win_reset(h);
}

/* holding back (we receive the forward channel), connected, no reversal
 * in progress, HST rates agreed: the change pending, else the
 * supervisor's rules (suphst.c) */
static void rate_back(HP_T *a)
{
    hst_t *h = HP_H(a);
    int st = hst_frx_state(&h->frx), r, d;
    uint32_t bad = (uint32_t)h->link.rx_bad;
    d = (int)(uint32_t)(bad - h->rx_bad);
    h->rx_bad = bad;
    suphst_clock(h);
    if (h->link.rate_order) {
        int order = h->link.rate_order;
        h->link.rate_order = 0;
        if (order == h->rc_late && h->rc == HST_RC_NONE) h->rc_late = 0;   /* done already */
        else follow(a, order);
    }
    if (h->rc != HST_RC_NONE) {
        r = h->rc_order & 15;
        if (h->rc == HST_RC_ASK && h->link.ln_req) {
            h->rct = 0;                                         /* not yet taken by the endpoint */
            if (++h->rc_wait > MS(HST_RC_UNTAKEN_MS)) { rc_untaken(a); return; }
        } else {
            /* our 0x3R by marks just taken: the receiver armed for it now.
             * A Courier holding forward switches 19 to 22 ms after our LN's
             * closing flag and sends no LNA for it; armed at its LNA, we
             * never followed, and every frame of its was lost until our
             * 0x2R's training (hst-facts `Rate changes`, [REC] hstcall2-4,
             * 2026-12-09). Data goes on at the code in force meanwhile */
            if (h->rct == 0 && h->rc == HST_RC_ASK && !by_training(h, h->rc_order)) hst_frx_arm_switch(&h->frx, r);
            if (h->rct < (1 << 30)) h->rct++;
        }
        if (st != HST_FRX_DATA) h->rc_left = 1;
        if (st == HST_FRX_TRAIN && !h->rc_counted) {
            /* the holder's training under way (its LNA may have been lost):
             * data stops now, not before, so that our request goes out;
             * the far end has our LN (the endpoint's supersede) */
            h->rc_counted = 1;
            if (h->rc == HST_RC_ASK) h->link.ln_acted = 1;   /* our own request's, not a follow's */
            HP_RT_COUNT(a, h->rc == HST_RC_ASK ? h->ask_why : WHY_FAR);
            HP_RETRAINING(a) = 1;
        }
        if (st == HST_FRX_DATA && !hst_frx_armed(&h->frx) && h->frx.code == r
            && (h->rc == HST_RC_FOLLOW || h->rc_left || (h->rc == HST_RC_ASK && !by_training(h, h->rc_order)))) {
            /* done: in data at R (asked, the LNA not yet in: it is late;
             * by marks, the far end has our LN: the endpoint is done with
             * it, as for a training seen) */
            h->rc_late = h->rc == HST_RC_ASK ? h->rc_order : 0;
            if (h->rc == HST_RC_ASK && !h->rc_left) h->link.ln_acted = 1;
            h->rc = HST_RC_NONE;
            h->link.epoch++;
            h->code = r;
            h->link.fwd_code = r;
            a->rx_bitrate = h->link.rx_bps = 2400 * r;
            h->hold_t = h->rc_left ? MS(HST_RC_HOLD_MS) : 0;
            HP_RETRAINING(a) = 0;
            suphst_win_reset(h);
        } else if (h->rct > MS(HST_RC_BOUND_MS) && h->rc == HST_RC_FOLLOW && (h->rc_order & 0xF0) == 0x30 && !h->rc_left) {
            rc_not_made(a);
        } else if (h->rct > MS(HST_RC_BOUND_MS) || ((h->rc_st == HST_FRX_TRAIN || h->rc_st == HST_FRX_DATA)
                   && (st == HST_FRX_TRAINFAIL || st == HST_FRX_UNLOCKED || st == HST_FRX_NOCARRIER))) {
            rc_given_up(a);
        } else {
            h->rc_st = st;
        }
        return;
    }
    /* no change pending: the supervisor's rules (suphst.c) */
    act(a, suphst_back(h, st, d));
}

/* holding forward, our short training at the code in force (a retrain;
 * why: WHY_*) */
static void fwd_retrain(HP_T *a, int why)
{
    hst_t *h = HP_H(a);
    h->next = h->code;
    h->ones = 0;
    short_train(h, h->code);
    HP_RETRAINING(a) = 1; HP_RT_COUNT(a, why);
}

/* holding forward, connected, no reversal in progress: the far end's
 * 0x2R or 0x3R we granted (rate_order, once our LNA has gone), carried
 * out between frames; and recovery */
static void take_watch(HP_T *a, int code);
static void rate_fwd(HP_T *a)
{
    hst_t *h = HP_H(a);
    int r = h->rc_order & 15;
    switch (h->rc) {
    case HST_RC_NONE:
        if (h->link.rate_order && !HP_RETRAINING(a)) {
            h->rc_order = h->link.rate_order;
            h->rc_own = h->own_order && h->link.rate_order == h->own_order;   /* ours (fwd_ceiling) */
            if (h->rc_own) h->own_order = 0;
            h->link.rate_order = 0;
            /* above our ceiling: at it (by marks, at the code in force, no
             * change; V90M_OPT_HST_FWD_FULL) */
            if ((h->rc_order & 15) > h->link.cap_fwd_code) h->rc_order = (h->rc_order & 0xF0) | h->link.cap_fwd_code;
            r = h->rc_order & 15;
            /* by marks (our carrier never trains on it): the far end may take
             * the grant for a reversal's (take_rx) */
            if (!by_training(h, h->rc_order)) take_watch(a, h->far_code ? h->far_code : HST_TAKE_CODE);
            if (!by_training(h, h->rc_order) && r == h->code) {        /* no change */
                suphst_same(h);                 /* the supervisor's windows go on (#66) */
                h->link.epoch++;
                break;
            }
            h->rc = HST_RC_WAIT; h->rct = 0;
        } else if (h->link.recover) {
            /* nothing acknowledged for 2 x T401, the far end's back channel
             * there: the short training at the code in force [OURS] */
            h->link.recover = 0;
            if (!HP_RETRAINING(a) && (hst_brx_locked(&h->det.rx[0]) || hst_brx_locked(&h->det.rx[1]))) fwd_retrain(a, WHY_OURS);
        }
        break;
    case HST_RC_WAIT:
        /* the endpoint's frame finishing: fwd_getbit's cut, at most 500 ms */
        if (!h->cut && ++h->rct < MS(500)) break;
        h->cut = 1;
        if (!by_training(h, h->rc_order)) {
            /* the marks from the next symbol (getbit is not called in them) */
            hst_ftx_marks_switch(&h->ftx, r);
            h->cut = 0;
            h->rc = HST_RC_MARKS;
        } else {
            h->rc = HST_RC_ONES; h->rct = 0;
        }
        break;
    case HST_RC_ONES:
        /* ones, so that the far decoder gives the LNA's end before the
         * training restarts it; the carrier goes on, so 20 ms do here
         * (a reversal, which stops it, holds HST_REV_HOLD_MS) */
        if (++h->rct >= MS(HST_REV_DRAIN_MS)) {
            h->next = r;
            h->ones = 0;
            short_train(h, r);
            HP_RETRAINING(a) = 1; HP_RT_COUNT(a, h->rc_own ? WHY_OURS : WHY_FAR);  /* the far end's 0x2R / 0x3R, or ours */
            h->cut = 0;
            h->rc = HST_RC_TRAIN;
        }
        break;
    case HST_RC_MARKS:
        if (!hst_ftx_marking(&h->ftx)) {
            h->code = r;
            a->bitrate = h->link.tx_bps = 2400 * r;
            h->link.fwd_code = r;
            h->link.epoch++;
            h->rc = HST_RC_NONE;
        }
        break;
    default:   /* HST_RC_TRAIN: the retrain's end below set the code */
        if (!HP_RETRAINING(a)) { h->link.epoch++; h->rc = HST_RC_NONE; }
        break;
    }
}

/* a reversal's switch: the endpoint's HDLC receiver reset (an abort: 8
 * ones) for the stream that follows, the far end's other channel [BM] */
static void rx_abort(HP_T *a)
{
    int k;
    for (k = 0; k < 8; k++) a->cfg.putbit(a->cfg.user, 1);
}

/* the back channel's speed agreed (the one we send at) */
static int back_bps(const hst_t *h) { return h->link.back300 ? 300 : 450; }

/* holding forward, our LNA granting a 0x1R drained 20 ms ago, between
 * frames: the forward carrier stops; the back receivers' held bits are
 * given and the receivers left (the far end stops its back channel on our
 * LNA, by which time we send there ourselves: what it sends between our
 * switch and its stop, control frames only while the reversal is pending,
 * is lost, which is why the endpoint acknowledges anew at the epoch; both
 * back channels share one band, and listening on would be under our own
 * back channel's echo; Task 21 review M2); our back transmitter
 * starts (its preamble), and the forward receiver, from the equaliser
 * kept from our last time on it (spec "Channel reversal", steps 2 and 4).
 * `took`: the far end took the forward channel unasked (take_rx), the
 * forward receiver already in data on its training at its code */
static void to_back(HP_T *a, int took)
{
    hst_t *h = HP_H(a);
    uint8_t bits[HST_BRX_FLUSH];
    int k, n;
    hst_ftx_stop(&h->ftx);
    h->link.tx_break = 1;                 /* the endpoint's bits go on on the other channel */
    n = hst_brx_flush(&h->det.rx[h->lane], bits);
    for (k = 0; k < n; k++) a->cfg.putbit(a->cfg.user, bits[k]);
    (void)hst_brx_flush(&h->det.rx[1 - h->lane], bits);
    rx_abort(a);
    h->code = took ? h->frx.code : h->link.rev_code;
    h->far_code = h->code;
    h->tw = 0;
    hst_btx_init(&h->btx, back_bps(h), hst_level(a), back_getbit, a);
    /* our back channel once the far end's training is heard (reversal()'s
     * HST_REV_LISTEN): a Courier that missed our LNA takes the forward
     * channel when the line from us goes quiet, never while our back
     * channel is on (hst-facts `Reversal`, [REC] 2026-12-05) */
    if (took) hst_btx_preamble(&h->btx);
    if (!took) {
        hst_frx_init(&h->frx);
        hst_frx_restore(&h->frx, &h->eq_fwd);
        hst_frx_set_code(&h->frx, h->code);
    }
    h->link.role = HST_ROLE_BACK;
    h->link.fwd_code = h->code;
    a->bitrate = h->link.tx_bps = back_bps(h);
    a->rx_bitrate = h->link.rx_bps = 2400 * h->code;
    h->reversals++;
    h->ones = 0;
    h->cut = 0;
    rc_clear(h);
    h->rev = HST_REV_LISTEN; h->rt = 0;
}

/* holding forward, an 0x3R we granted to be carried out by marks: the
 * forward receiver, idle while we hold forward, listens HST_TAKE_MS for
 * the far end's own training, from the equaliser kept from our last time on
 * it, at `code`: the code the far end last sent forward at (HST_TAKE_CODE if
 * it never has). A Courier V.Everything took the LNA to its 0x36 for a
 * reversal's: its back channel stopped and it trained forward at 9600 with
 * no 0x1R (hst-facts `Reversal`, [REC] 2026-12-04). Likewise from a
 * reversal's grant (HST_REV_GRANT), at its R: the requester may train
 * before our switch (the next bench call: within our HST_REV_HOLD_MS) */
static void take_watch(HP_T *a, int code)
{
    hst_t *h = HP_H(a);
    hst_frx_init(&h->frx);
    hst_frx_restore(&h->frx, &h->eq_fwd);
    hst_frx_set_code(&h->frx, code);
    h->tw = MS(HST_TAKE_MS);
}

/* the watch has the far end's training under way (AB heard, or on) */
static int take_heard(const hst_t *h)
{
    int st = hst_frx_state(&h->frx);
    return h->tw && (st == HST_FRX_AB || st == HST_FRX_TRAIN || st == HST_FRX_DATA);
}

/* the watch's sample: only while our forward transmitter is in data, so that
 * no AB of ours is on the line (its echo is our data, which no receiver
 * takes for AB); a training of ours, a reversal past its grant (HST_REV_GRANT
 * goes on watching: its switch keeps a training heard) or the end of the
 * window ends it. The far end's training under way (hst_frx's acquisition: AB
 * for HST_FRX_AB_MS, or HST_FRX_AB_MIN_MS and then its end, and the
 * training begun; never the line's power alone): the far end holds forward,
 * and so we hold back, as at a reversal's switch, the forward receiver
 * going on (its bits from this sample on). At once, not at its data mode:
 * our carrier on its training, our echo 15 dB down in the simulation, kept
 * its receiver out of data at 9600. Taken wrongly, the switch's
 * HST_REV_BOUND_MS takes the forward channel back, as a retrain [OURS] */
static void take_rx(HP_T *a, int16_t rx)
{
    hst_t *h = HP_H(a);
    int k, n;
    if (!a->connected || HP_RETRAINING(a) || (h->rev != HST_REV_NONE && h->rev != HST_REV_GRANT) || !hst_ftx_in_data(&h->ftx)) { h->tw = 0; return; }
    h->tw--;
    n = hst_frx_tick(&h->frx, rx);
    if (hst_frx_state(&h->frx) != HST_FRX_TRAIN && hst_frx_state(&h->frx) != HST_FRX_DATA) return;
    to_back(a, 1);
    for (k = 0; k < n; k++) a->cfg.putbit(a->cfg.user, h->frx.bits[k]);
}

/* holding back, to the forward channel: our back transmitter stops at
 * once, the forward receiver's equaliser kept, the back receivers start
 * afresh (the far end's back channel begins at its switch). Our training
 * follows (`rev`: GAP, 200 ms, then the short one; TRAIN at once, taking
 * the forward channel back unasked). The endpoint's HDLC transmitter is
 * not reset (spec step 4): a frame the stop cut goes on, after our
 * training, without its opening flag, and the far receiver drops it; the
 * endpoint resends what it carried (Task 21 review M4) */
static void to_fwd(HP_T *a, int rev)
{
    hst_t *h = HP_H(a);
    hst_btx_stop(&h->btx);
    h->link.tx_break = 1;                 /* the endpoint's bits go on on the other channel */
    h->far_code = h->frx.code;            /* the far end's forward rate, as last received */
    h->tw = 0;
    if (hst_frx_state(&h->frx) == HST_FRX_DATA) hst_frx_store(&h->frx, &h->eq_fwd);
    rx_abort(a);
    hst_brx_init(&h->det.rx[0], 450);
    hst_brx_init(&h->det.rx[1], 300);
    h->lane = h->link.back300 ? 1 : 0;
    h->quiet = 0;
    h->link.role = HST_ROLE_FWD;
    h->link.fwd_code = h->code;
    a->bitrate = h->link.tx_bps = 2400 * h->code;
    a->rx_bitrate = h->link.rx_bps = lane_bps(h->lane);
    rc_clear(h);
    if (rev == HST_REV_GAP) h->reversals++;   /* taking it back unasked is a retrain only: the
                                                 far end never switched (Task 21 review M1) */
    h->rev = rev; h->rt = 0;
    if (rev == HST_REV_TRAIN) {
        h->next = h->code; h->ones = 0;
        short_train(h, h->code);
    }
}

/* the reversal in progress, if any (spec "Channel reversal") */
static void reversal(HP_T *a)
{
    hst_t *h = HP_H(a);
    if (h->rev != HST_REV_NONE) h->rt++;
    switch (h->rev) {
    case HST_REV_NONE:
        if (h->link.role == HST_ROLE_FWD && h->link.rev_lna_sent && !HP_RETRAINING(a) && h->rc == HST_RC_NONE) {
            h->link.rev_lna_sent = 0;
            h->rev = HST_REV_GRANT; h->rt = 0;
            /* the requester's training listened for from here (take_rx); a
             * watch whose AB is under way goes on at its code */
            if (!take_heard(h)) take_watch(a, h->link.rev_code);
        } else if (h->link.role == HST_ROLE_BACK && h->link.rev_lna_sent) {
            /* an LNA granting a 0x1R that went out once we held back (the
             * far end took the forward channel first, take_rx, its LN
             * still in hand): moot, and not to be carried out the next
             * time we hold forward */
            h->link.rev_lna_sent = 0;
        } else if (h->link.role == HST_ROLE_BACK && h->link.rev_lna_rx) {
            /* our 0x1R granted: the far end has stopped its forward
             * carrier for our training, so a change of ours or the
             * holder's still pending is moot; withdrawn (to_fwd's
             * rc_clear), data no longer stopped for it (audit 2 HST-B2:
             * it blocked the switch until the 5 s watchdog took the
             * forward channel back) */
            if (h->rc != HST_RC_NONE && hst_frx_armed(&h->frx)) hst_frx_set_code(&h->frx, h->frx.code);
            HP_RETRAINING(a) = 0;
            h->code = h->link.rev_code;
            to_fwd(a, HST_REV_GAP);
            /* cleared once the switch is made: to_fwd's rx_abort gives the
             * endpoint 8 bits, each a poll of the link, before its role and
             * rc_clear; with the LNA no longer marked the endpoint took an
             * ask of ours still pending and sent it holding forward, then
             * back at 9600 (hstringD-D5, 2026-12-09, [REC]) */
            h->link.rev_lna_rx = 0;
        }
        break;
    case HST_REV_GRANT:
        /* HST_REV_HOLD_MS [OURS], and the frame that began in them out (fwd_getbit's
         * cut; at most 0.5 s), then HST_REV_TAIL symbols of ones so that
         * the far decoder gives that frame's end (Task 23). Under the
         * BinModem profile V.17's turn-off ends the burst instead:
         * HST_BM_TOFF_ONES symbols of ones (the cut's), then the forward
         * carrier's silence from the switch, which is longer than its
         * HST_BM_TOFF_QUIET symbols (Task 15's ruling) */
        if (h->cut > (HST_LONG_V17 ? HST_BM_TOFF_ONES : HST_REV_TAIL) || h->rt >= MS(500)) to_back(a, take_heard(h));
        break;
    case HST_REV_LISTEN:
        if (h->btx.mode == HST_BTX_SILENT && hst_frx_state(&h->frx) >= HST_FRX_AB
            && hst_frx_state(&h->frx) <= HST_FRX_DATA) hst_btx_preamble(&h->btx);
        /* the far end's training: in data, LTs go again (epoch). Not heard
         * within HST_REV_BOUND_MS (nor training by then, nor in data within
         * HST_REV_BOUND_MS + 2 s): the forward channel taken back, as a
         * retrain [OURS] (Task 23: the watchdogs after it) */
        if (hst_frx_state(&h->frx) == HST_FRX_DATA) { h->link.epoch++; h->rev = HST_REV_NONE; }
        else if ((h->rt >= MS(HST_REV_BOUND_MS) && hst_frx_state(&h->frx) != HST_FRX_TRAIN)
                 || h->rt >= MS(HST_REV_BOUND_MS + 2000)) {
            HP_RETRAINING(a) = 1; HP_RT_COUNT(a, WHY_OURS);
            to_fwd(a, HST_REV_TRAIN);
        }
        break;
    case HST_REV_GAP:
        if (h->rt >= MS(HST_REV_GAP_MS)) {
            h->next = h->code; h->ones = 0;
            short_train(h, h->code);   /* short: the far receiver kept its equaliser */
            h->rev = HST_REV_TRAIN; h->rt = 0;
        }
        break;
    default:   /* HST_REV_TRAIN: done with its ones */
        if (h->ones >= HST_ONES_N) { h->link.epoch++; h->rev = HST_REV_NONE; }
        break;
    }
}

/* holding the back channel: the forward receiver's bits */
static void fwd_rx(HP_T *a, int16_t rx)
{
    hst_t *h = HP_H(a);
    int k, n = hst_frx_tick(&h->frx, rx);
    for (k = 0; k < n; k++) a->cfg.putbit(a->cfg.user, h->frx.bits[k]);
}

/* the far end's carrier: holding forward a back receiver locked (our own
 * echo holds their carrier detect on), holding back the forward receiver
 * hearing AB, training or in data (hst_frx_alive: not the line's power,
 * which a reorder tone or noise after the far end went keeps up) */
static int far_carrier(const hst_t *h)
{
    if (h->link.role == HST_ROLE_FWD) return hst_brx_locked(&h->det.rx[0]) || hst_brx_locked(&h->det.rx[1]);
    return hst_frx_alive(&h->frx);
}

/* holding back, no reversal in progress: the forward carrier's watchdog
 * (hst.h HST_SILENT_ASK_MS, HST_SILENT_BACK_MS), on hst_frx_alive (audit 2
 * HST-B1) */
static void back_watch(HP_T *a)
{
    hst_t *h = HP_H(a);
    if (hst_frx_alive(&h->frx)) { h->fq = 0; return; }
    if (++h->fq >= MS(HST_SILENT_BACK_MS)) {
        /* the forward channel taken back, as a retrain (the far end never
         * switched); the watchdog of holding forward from here */
        HP_RETRAINING(a) = 1; HP_RT_COUNT(a, WHY_RX_LOST);
        to_fwd(a, HST_REV_TRAIN);
    } else if (h->fq == MS(HST_SILENT_ASK_MS) && h->link.agreed_rates
               && h->rc == HST_RC_NONE && !h->link.ln_req && !h->link.rate_order) {
        /* only with nothing pending: a change asked or followed is not
         * replaced (the carrier may be back within HST_SILENT_BACK_MS) */
        ask(a, 0x20 | h->code, WHY_RX_LOST);
    }
}

static int16_t sat16(int32_t v) { return (int16_t)(v > 32767 ? 32767 : v < -32768 ? -32768 : v); }

#ifdef HP_ADAPT
/* holding forward, connected, no reversal in progress, with
 * V90M_OPT_HST_ADAPT: our ceiling the supervisor's (suphst_fwd), noted.
 * A far end's 0x2R or 0x3R above it is carried out at it (rate_fwd) */
static void fwd_ceiling(HP_T *a)
{
    hst_t *h = HP_H(a);
    int d = suphst_fwd(h);
    if (d == SUPHST_LIFT) supnote(&h->note, SUPR_HST_CAP, SUPA_RATE_UP, CEV_RATE_UP, 2400 * 6);
    else if (d == SUPHST_FALL) {
        int r = best_code(h->link.agreed_rates & ((1u << (HST_FWD_MAX_CODE + 1)) - 1));
        supnote(&h->note, SUPR_HST_CAP, SUPA_RATE_DOWN, CEV_TX_AGAIN, 2400 * HST_FWD_MAX_CODE);
        /* above it now: our own 0x2R at it, as holder (the endpoint carries
         * it out once its LN is out: rate_order, rate_fwd) */
        if (h->code > HST_FWD_MAX_CODE && r && h->rc == HST_RC_NONE && !HP_RETRAINING(a) && !h->link.ln_req) {
            h->link.ln_req = h->link.ln_own = h->own_order = 0x20 | r;
        }
    }
}

/* holding forward, connected, no reversal in progress, with
 * V90M_OPT_HST_ADAPT: our level the supervisor's (suphst_lvl), noted (both
 * transmitters, the back one for after a reversal). Our short training at
 * the rate in force carries it, as a receiver that set its gain on our
 * training would take a step in data for noise (one in simulation stopped
 * taking our frames at all): the rule waits while a change of ours or the
 * far end's is under way. Holding back, the rule does not run and the
 * level stays as it is (untried there) */
static void level_watch(HP_T *a)
{
    hst_t *h = HP_H(a);
    int d;
    if (h->link.role != HST_ROLE_FWD || h->rc != HST_RC_NONE || HP_RETRAINING(a) || h->own_order || h->link.rate_order) return;
    d = suphst_lvl(h);
    if (!d) return;
    h->lvl = suphst_level_db(a->cfg.level, h->lv_db);
    hst_ftx_set_level(&h->ftx, h->lvl);
    hst_btx_set_level(&h->btx, h->lvl);
    supnote(&h->note, d == SUPHST_QUIETER ? SUPR_HST_QUIETER : SUPR_HST_LOUDER, SUPA_REPAIR, CEV_TX_AGAIN, 0);
    fwd_retrain(a, WHY_OURS);
}

#endif

static int16_t tick_hst(HP_T *a, int16_t rx)
{
    hst_t *h = HP_H(a);
    int32_t tx;
    if (h->clr) {
        /* our cleardown: the host's bits a while more, then both carriers stop */
        tx = hst_ftx_tick(&h->ftx);
        if (h->btx.mode != HST_BTX_SILENT) tx += hst_btx_tick(&h->btx);
        if (--h->clr == 0) {
            hst_ftx_stop(&h->ftx);
            hst_btx_stop(&h->btx);
            HP_FAIL(a, HP_END_CLEARDOWN_OURS);
            return 0;
        }
        return sat16(tx);
    }
    if (h->link.role == HST_ROLE_FWD) {
        back_rx(a, rx);
        if (h->tw) take_rx(a, rx);
    }
    else fwd_rx(a, rx);
    /* both transmitters: the one stopped rings out */
    tx = hst_ftx_tick(&h->ftx);
    if (h->cut && h->ftx.tx.newsym) h->cut++;
    if (h->btx.mode != HST_BTX_SILENT || h->link.role == HST_ROLE_BACK || h->rev == HST_REV_GAP) tx += hst_btx_tick(&h->btx);
    if (!hst_ftx_in_data(&h->ftx)) h->ones = 0;
    else {
        h->link.trained = 1;
        if (h->ones < HST_ONES_N) h->ones++;
    }
    if (!a->connected) {
        if (h->ones >= HST_ONES_N && hst_brx_locked(&h->det.rx[h->lane])) {
            a->connected = 1; a->modulation = HP_MOD_HST;
            a->bitrate = 2400 * h->code;
        }
    }
    if (a->connected) {
        if (h->link.far_ld) {
            /* the far end's LD: the end when its carrier goes, or 2 s on */
            if (++h->ld_t >= MS(HST_FAR_LD_MS) || !far_carrier(h)) { HP_FAIL(a, HP_END_CLEARDOWN_FAR); return 0; }
        }
        reversal(a);
        if (h->link.role == HST_ROLE_FWD) {
            /* the receive rate is the bits' (RATES when it changes) */
            a->rx_bitrate = h->link.rx_bps = lane_bps(h->lane);
            /* MNP up: the post-agreement retrain at the best agreed code */
            if (h->link.la_rx && !h->la_seen) {
                int best = best_code(h->link.agreed_rates & h->link.offer_rates);
                h->la_seen = 1;
                if (best) {
                    h->next = best;
                    h->ones = 0;
                    short_train(h, best);
                    HP_RETRAINING(a) = 1; HP_RT_COUNT(a, WHY_OURS);
                }
            }
            if (HP_RETRAINING(a) && h->ones >= HST_ONES_N) {
                HP_RETRAINING(a) = 0;
                h->code = h->next;
                a->bitrate = h->link.tx_bps = 2400 * h->code;
                h->link.fwd_code = h->code;
            }
            if (h->rev == HST_REV_NONE && h->link.agreed_rates) rate_fwd(a);
            /* the back channel is continuous: 5 s without it is a caller gone.
             * Its carrier is a receiver's lock, not the carrier detect: the
             * echo of our forward channel (or line noise) holds that on with no
             * back channel at all (the Task 13 review), and never locks one */
            if (hst_brx_locked(&h->det.rx[0]) || hst_brx_locked(&h->det.rx[1])) h->quiet = 0;
            else if (++h->quiet > MS(HST_LOST_MS)) { HP_FAIL(a, HP_END_LOST); return 0; }
        } else if (h->rev == HST_REV_NONE) {
            back_watch(a);
            if (h->link.role == HST_ROLE_BACK && h->link.agreed_rates) rate_back(a);
            if (!HP_IN_PUMP(a)) return 0;      /* HP_END_RETRAIN_FAILED */
        }
        if (h->link.role == HST_ROLE_FWD || h->rev != HST_REV_NONE) {
            /* the frame errors and the upshift count holding back alone */
            h->rx_bad = (uint32_t)h->link.rx_bad;
            suphst_win_reset(h);
        }
    }
    /* the backstop (spec "Retrain, watchdogs, cleardown and end codes") */
    if (!h->link.la_rx && a->t > MS(HST_FAIL_MS)) { HP_FAIL(a, HP_END_HST_FAILED); return 0; }
    return sat16(tx);
}

#ifdef HP_ADAPT
/* the pump's tick with V90M_OPT_HST_ADAPT (hst_t.ad; the answerer's scheme
 * ans_hst_ad, which ans_start_hst and the XID switch set in place of the
 * phase's own): the sample as without the option, then, holding forward,
 * connected, no reversal in progress, the ceiling's rule and the level's
 * (which waits while a change of ours or the far end's is under way).
 * Without the option tick_hst tests nothing for them: a test there, each
 * sample, cost more than main's +0.1 % allows */
static int16_t tick_ad(HP_T *a, int16_t rx)
{
    hst_t *h = HP_H(a);
    int16_t tx = tick_hst(a, rx);
    if (HP_IN_PUMP(a) && a->connected && h->link.role == HST_ROLE_FWD && h->rev == HST_REV_NONE
        && h->link.agreed_rates) {
        if (h->ad & HST_AD_CAP) fwd_ceiling(a);
        if (h->ad & HST_AD_LVL) level_watch(a);
    }
    return tx;
}

#endif

/* ours (the host has had the endpoint release first and waited for its
 * tx_busy 0, docs/error-control.md): with MNP up and data going out, the
 * host's bits HST_CLR_FWD_MS or HST_CLR_BACK_MS more (the LD's end through
 * our transmitter and the far decoder; the closing flag itself is out when
 * tx_busy reads 0), then both carriers stop; else at once */
static int cleardown(HP_T *a)
{
    hst_t *h = HP_H(a);
    if (!HP_IN_PUMP(a)) return -1;
    if (h->clr) return 0;
    if (a->connected && h->link.la_rx) {
        if (h->link.role == HST_ROLE_FWD && hst_ftx_in_data(&h->ftx)) { h->clr = MS(HST_CLR_FWD_MS); return 0; }
        if (h->link.role == HST_ROLE_BACK && h->btx.mode == HST_BTX_DATA) { h->clr = MS(HST_CLR_BACK_MS); return 0; }
    }
    hst_ftx_stop(&h->ftx);
    hst_btx_stop(&h->btx);
    HP_FAIL(a, HP_END_CLEARDOWN_OURS);
    return 0;
}

/* holding the forward channel: the short training at the rate in force;
 * holding back, our 0x2R at it (the receiver armed for the holder's
 * training; data stops once it is under way). Not during a reversal, a
 * rate change or retrain, or our cleardown */
static int retrain(HP_T *a)
{
    hst_t *h = HP_H(a);
    if (!HP_IN_PUMP(a) || !a->connected || HP_RETRAINING(a) || h->clr
        || h->rev != HST_REV_NONE || h->rc != HST_RC_NONE) return -1;
    if (h->link.role == HST_ROLE_BACK) {
        if (!h->link.agreed_rates) return -1;
        ask(a, 0x20 | h->code, WHY_OURS);              /* the host's (v90m_get_restarts) */
        return 0;
    }
    fwd_retrain(a, WHY_OURS);                       /* the host's (v90m_get_restarts) */
    return 0;
}

/* holding the forward channel, the back receiver's, the one we take bits
 * from; holding the back channel, the forward receiver's */
static int snr_den(const HP_T *a, int64_t *num, int64_t *den)
{
    const hst_t *h = HP_H(a);
    if (!HP_IN_PUMP(a)) return -1;
    if (h->link.role == HST_ROLE_BACK) return hst_frx_snr(&h->frx, num, den) ? 0 : -1;
    return hst_brx_snr(&h->det.rx[h->lane], num, den) ? 0 : -1;
}

#endif /* HP_T */
