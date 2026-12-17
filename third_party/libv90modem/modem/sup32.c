/* The link supervisor's rules for V.32bis and V.32terbo (0.9.0, #23 stage
 * 5, #28): every 10 ms of data mode, from what the engine measures
 * (v32_meas), whether to renegotiate down or up (8.1), retrain (7) or give
 * up. Until stage 5 they were the engine's default policy
 * (v32_policy_default, v32_rn.c); they are the supervisor's now, unchanged,
 * and the API no longer shadows V.32bis with the general policy (sup.c).
 * The engine keeps the mechanics, the far end's requests (8.2, 7), which
 * are followed whatever the rules say, and the decision notes. V.32terbo's
 * rates (16800, 19200) are two more rungs of the same ladder: fit, fit3,
 * rates and rates_up carry them, and a step crosses 19200, 16800 and the
 * V.32bis rates as any other.
 *
 *  - the error over the rate's limit (margin_db10 < 0) for 2 s, counted
 *    leakily: renegotiate down to `fit`, a rate both ends have (one lower
 *    at least); with none lower, or no renegotiation possible, retrain. A
 *    renegotiation down that ends in a retrain counts as that retrain; a
 *    fourth such retrain with no minute of good reception between them
 *    gives up;
 *  - room for a higher rate with 3 dB to spare (fit3 > rate) for 10 s in a
 *    row, past the hold-off: renegotiate up to fit3. The hold-off is 1 min
 *    from the start of data mode and after any drop or retrain; a raise
 *    that the far end's R5 refused (8 Note 1), that ended in a retrain, or
 *    that is followed within 30 s by a drop or a retrain (either end's)
 *    doubles it, up to 16 min; a raise that holds 30 s halves it, to 1 min
 *    at least. */
#include "sup32.h"

void sup32_init(v32pol_t *p)
{
    p->bad = 0; p->up_run = 0; p->good = 0; p->auto_rt = 0;
    p->hold_ms = V32POL_HOLD0_MS; p->hold_until = V32POL_HOLD0_MS;
    p->raised_at = 0; p->asked = -1;
}

/* no raise for the hold-off from now */
static void hold(v32pol_t *p, uint32_t ms)
{
    if ((int32_t)(ms + p->hold_ms - p->hold_until) > 0) p->hold_until = ms + p->hold_ms;
}

/* a raise of ours that did not hold: the hold-off doubles */
static void raise_failed(v32pol_t *p, uint32_t ms)
{
    p->hold_ms = p->hold_ms * 2 > V32POL_HOLD_MAX_MS ? V32POL_HOLD_MAX_MS : p->hold_ms * 2;
    p->hold_until = ms + p->hold_ms;
    p->raised_at = 0;
}

/* reception too poor and no renegotiation down to make: a retrain (7), or,
 * the fourth of ours with no good minute between, the end */
static v32_act retrain_or_end(v32pol_t *p)
{
    v32_act a;
    a.rate = -1; a.why = V32_WHY_RX_ERRORS;
    if (p->auto_rt >= V32POL_RT_MAX) { a.op = V32_ACT_GIVE_UP; return a; }
    p->auto_rt++; p->good = 0;
    a.op = V32_ACT_RETRAIN;
    return a;
}

v32_act sup32_rules(v32pol_t *p, const v32_meas *x)
{
    v32_act a;
    int k;
    a.op = V32_ACT_NONE; a.rate = -1; a.why = V32_WHY_OURS;
    if (x->ev != V32_PEV_NONE) {
        /* a raise of ours still being judged (30 s) that this undoes */
        int judged = p->raised_at && x->ms - p->raised_at < V32POL_JUDGE_MS;
        int raising = p->asked >= 0;
        p->bad = 0; p->up_run = 0; p->asked = -1;
        if (raising && x->ev == V32_PEV_RENEG && !x->ev_far) {
            /* our raise: refused by the far R5 (8 Note 1) is a failed one */
            if (x->rate <= x->ev_from) raise_failed(p, x->ms);
            else { p->raised_at = x->ms ? x->ms : 1; p->hold_until = x->ms + p->hold_ms; }
        } else if (x->ev == V32_PEV_RN_FAILED) {
            /* ours ended in a retrain (8 Note 3; can_reneg is 0 from now):
             * a raise failed; a drop is counted as the retrain it became */
            if (raising || judged) raise_failed(p, x->ms); else { p->raised_at = 0; hold(p, x->ms); }
            if (x->ev_why == V32_WHY_RX_ERRORS) { p->auto_rt++; p->good = 0; }
        } else if (x->ev == V32_PEV_REFUSED) {
            /* not begun: a raise as a failed one; a drop becomes a retrain */
            if (raising) raise_failed(p, x->ms);
            else if (x->ev_why == V32_WHY_RX_ERRORS) return retrain_or_end(p);
        } else if (x->ev == V32_PEV_RETRAIN || x->rate < x->ev_from) {
            /* a drop, or a retrain (either end's): no raise for a while; a
             * raise of ours undone within 30 s failed */
            if (judged) raise_failed(p, x->ms); else { p->raised_at = 0; hold(p, x->ms); }
        }
    }
    /* a raise that has held: the hold-off halves */
    if (p->raised_at && x->ms - p->raised_at >= V32POL_JUDGE_MS) {
        p->raised_at = 0;
        p->hold_ms = p->hold_ms / 2 < V32POL_HOLD0_MS ? V32POL_HOLD0_MS : p->hold_ms / 2;
    }
    /* reception too poor for the rate (leaky, as long as it lasts) */
    if (x->margin_db10 < 0) p->bad++;
    else {
        if (p->bad > 0) p->bad--;
        if (p->auto_rt > 0 && ++p->good > V32POL_FORGIVE) { p->auto_rt--; p->good = 0; }
    }
    if (p->bad > V32POL_BAD_TICKS) {
        p->bad = 0; p->up_run = 0;
        if (p->raised_at && x->ms - p->raised_at < V32POL_JUDGE_MS) raise_failed(p, x->ms);
        else hold(p, x->ms);
        /* three retrains of ours already (renegotiations down that ended in
         * one included) with no good minute between: the line is given up,
         * even with a lower rate left to try */
        if (p->auto_rt >= V32POL_RT_MAX) { a.op = V32_ACT_GIVE_UP; a.why = V32_WHY_RX_ERRORS; return a; }
        /* down to what the line carries now, a rate both ends have, one
         * lower at least */
        k = x->fit;
        if (k >= x->rate) for (k = x->rate - 1; k >= 0 && !(x->rates & (1u << k)); k--) ;
        if (x->can_reneg && k >= 0 && k < x->rate && (x->rates & (1u << k))) {
            a.op = V32_ACT_RENEG; a.rate = k; a.why = V32_WHY_RX_ERRORS;
            return a;
        }
        /* none lower in common, or the far end does not renegotiate */
        return retrain_or_end(p);
    }
    /* room for a higher rate, 3 dB to spare, for 10 s, past the hold-off */
    if (x->can_reneg && x->fit3 > x->rate && (int32_t)(x->ms - p->hold_until) >= 0) {
        if (++p->up_run >= V32POL_UP_TICKS) {
            p->up_run = 0;
            p->asked = x->fit3;
            a.op = V32_ACT_RENEG; a.rate = x->fit3;
            return a;
        }
    } else p->up_run = 0;
    return a;
}
