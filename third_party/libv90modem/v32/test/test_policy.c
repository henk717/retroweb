/* The supervisor's V.32 rules alone (modem/sup32.c: sup32_rules), driven
 * with made-up measurements every 10 ms as the modem would give them: what
 * it asks for and when.
 *  - a poor error for 2 s: a renegotiation down to a rate both ends have,
 *    never below the lowest of them; none lower: a retrain;
 *  - renegotiations of ours that end in retrains (V32_PEV_RN_FAILED, 8
 *    Note 3) count as those retrains: the fourth with no good minute
 *    between gives the call up, and a bad line cannot loop;
 *  - a refused renegotiation down (V32_PEV_REFUSED) becomes a retrain;
 *  - a raise undone within 30 s (a far drop, a retrain, ours failed)
 *    doubles the hold-off; one that holds 30 s halves it. */
#include <string.h>
#include "test.h"
#include "../v32.h"
#include "sup32.h"

static v32pol_t P;
static v32_meas X;

/* one 10 ms tick; the measurement's clock moves on */
static v32_act tick(void)
{
    v32_act a = sup32_rules(&P, &X);
    X.ms += 10;
    X.ev = V32_PEV_NONE;
    return a;
}

/* ticks until the policy asks for something (or n ticks went by); the
 * number of ticks it took in *t */
static v32_act until_act(long n, long *t)
{
    long i;
    v32_act a;
    a.op = V32_ACT_NONE; a.rate = -1; a.why = 0;
    for (i = 0; i < n; i++) { a = tick(); if (a.op != V32_ACT_NONE) break; }
    if (t) *t = i + 1;
    return a;
}

static void meas(int rate, unsigned rates, unsigned up, int margin, int fit, int fit3)
{
    X.rate = rate; X.rates = rates; X.rates_up = up;
    X.margin_db10 = margin; X.fit = fit; X.fit3 = fit3;
    X.mse = X.mse_avg = 1000; X.can_reneg = 1;
}

/* data moves again after something of kind ev, from the rate `from` */
static void event(int ev, int from, int far, int why)
{
    X.ev = ev; X.ev_from = from; X.ev_far = far; X.ev_why = why;
}

static void reset(void)
{
    memset(&X, 0, sizeof X);
    sup32_init(&P);
}

int main(void)
{
    v32_act a;
    long t;
    int i;
    printf("V.32bis data mode's default policy, made-up measurements\n");

    /* down: to fit when both ends have it */
    reset();
    meas(4, V32_RALL, V32_RALL, -10, 2, 2);
    a = until_act(1000, &t);
    printf("  poor error at 14400, fit 9600: op %d rate %d why %d after %ld ms\n", a.op, a.rate, a.why, t * 10);
    CHECK_EQ_I(a.op, V32_ACT_RENEG); CHECK_EQ_I(a.rate, 2); CHECK_EQ_I(a.why, V32_WHY_RX_ERRORS);
    CHECK(t > 200 && t <= 202);

    /* the caller has 14400 alone (rates: the rate in use only): a retrain,
     * never a renegotiation into nothing in common (8 Note 2) */
    reset();
    meas(4, V32_R14400, V32_R14400, -10, 4, 4);
    a = until_act(1000, &t);
    printf("  poor error at 14400, both ends 14400 alone: op %d after %ld ms\n", a.op, t * 10);
    CHECK_EQ_I(a.op, V32_ACT_RETRAIN); CHECK_EQ_I(a.why, V32_WHY_RX_ERRORS);

    /* sparse: both have 4800, 12000, 14400; the error allows 9600 at most,
     * so fit (over those three) is 4800 */
    reset();
    meas(4, V32_R4800 | V32_R12000 | V32_R14400, V32_RALL, -10, 0, 0);
    a = until_act(1000, &t);
    printf("  poor error at 14400, both ends 4800 / 12000 / 14400: op %d rate %d\n", a.op, a.rate);
    CHECK_EQ_I(a.op, V32_ACT_RENEG); CHECK_EQ_I(a.rate, 0);

    /* fit no lower than the rate in use (the average lags): one lower that both have */
    reset();
    meas(4, V32_R7200 | V32_R14400, V32_RALL, -10, 4, 4);
    a = until_act(1000, &t);
    CHECK_EQ_I(a.op, V32_ACT_RENEG); CHECK_EQ_I(a.rate, 1);

    /* a refused renegotiation down becomes a retrain at once */
    reset();
    meas(4, V32_RALL, V32_RALL, -10, 2, 2);
    a = until_act(1000, &t);
    CHECK_EQ_I(a.op, V32_ACT_RENEG);
    event(V32_PEV_REFUSED, 4, 0, V32_WHY_RX_ERRORS);
    a = tick();
    printf("  that renegotiation refused: op %d at the next tick, retrains counted %d\n", a.op, P.auto_rt);
    CHECK_EQ_I(a.op, V32_ACT_RETRAIN); CHECK_EQ_I(P.auto_rt, 1);

    /* renegotiations down that end in retrains (the far end hears our
     * preamble and never completes): each counts as a retrain; with
     * can_reneg 0 after the first, the next poor spells retrain; the
     * fourth poor spell gives up. No loop of renegotiations. */
    reset();
    meas(4, V32_RALL, V32_RALL, -10, 2, 2);
    a = until_act(1000, &t);
    CHECK_EQ_I(a.op, V32_ACT_RENEG);
    event(V32_PEV_RN_FAILED, 4, 0, V32_WHY_RX_ERRORS);
    X.can_reneg = 0;
    {
        int reneg = 0, rt = 0, ended = 0;
        for (i = 0; i < 10 && !ended; i++) {
            a = until_act(1000, &t);
            if (a.op == V32_ACT_RENEG) reneg++;
            if (a.op == V32_ACT_RETRAIN) { rt++; event(V32_PEV_RETRAIN, 4, 0, V32_WHY_RX_ERRORS); }
            if (a.op == V32_ACT_GIVE_UP) ended = 1;
        }
        printf("  ours failed into a retrain, the line still poor: %d renegotiations more, %d retrains, then %s\n",
               reneg, rt, ended ? "given up" : "still going");
        CHECK_EQ_I(reneg, 0); CHECK_EQ_I(rt, 2); CHECK_EQ_I(ended, 1);
    }

    /* the same with can_reneg left at 1 (a custom modem that would let it
     * renegotiate again): still capped, each failure a strike */
    reset();
    meas(4, V32_RALL, V32_RALL, -10, 2, 2);
    {
        int n = 0, ended = 0;
        for (i = 0; i < 10 && !ended; i++) {
            a = until_act(1000, &t);
            if (a.op == V32_ACT_RENEG) { n++; event(V32_PEV_RN_FAILED, 4, 0, V32_WHY_RX_ERRORS); }
            else if (a.op == V32_ACT_GIVE_UP) ended = 1;
        }
        printf("  every renegotiation down fails into a retrain: %d asked, then %s\n", n, ended ? "given up" : "still going");
        CHECK_EQ_I(n, 3); CHECK_EQ_I(ended, 1);
    }

    /* a good minute forgives one */
    reset();
    meas(4, V32_RALL, V32_RALL, -10, 2, 2);
    a = until_act(1000, &t);
    event(V32_PEV_RN_FAILED, 4, 0, V32_WHY_RX_ERRORS);
    tick();
    CHECK_EQ_I(P.auto_rt, 1);
    X.margin_db10 = 50;
    for (i = 0; i < 6002; i++) tick();
    CHECK_EQ_I(P.auto_rt, 0);

    /* raises: the first after the hold-off (1 min) and 10 s of room */
    reset();
    meas(2, V32_RALL, V32_RALL, 50, 2, 4);
    a = until_act(10000, &t);
    printf("  room for 14400 at 9600: raise asked at %ld ms\n", t * 10);
    CHECK_EQ_I(a.op, V32_ACT_RENEG); CHECK_EQ_I(a.rate, 4);
    CHECK_EQ_I(t * 10, 70000);
    /* granted; a retrain 10 s later undoes it: the hold-off doubles */
    event(V32_PEV_RENEG, 2, 0, V32_WHY_OURS); X.rate = 4; X.fit3 = 4;
    tick();
    for (i = 0; i < 1000; i++) tick();
    event(V32_PEV_RETRAIN, 4, 1, V32_WHY_FAR); X.rate = 2; X.fit3 = 4;
    tick();
    printf("  that raise undone by a retrain 10 s on: hold-off %u s\n", P.hold_ms / 1000);
    CHECK_EQ_I((int)P.hold_ms, 120000);
    a = until_act(20000, &t);
    CHECK_EQ_I(a.op, V32_ACT_RENEG);
    CHECK(t * 10 >= 129980 && t * 10 <= 130020);          /* 2 min held, then 10 s of room */
    /* granted again; the far end drops it 20 s on (its renegotiation): doubles */
    event(V32_PEV_RENEG, 2, 0, V32_WHY_OURS); X.rate = 4; X.fit3 = 4;
    tick();
    for (i = 0; i < 2000; i++) tick();
    event(V32_PEV_RENEG, 4, 1, V32_WHY_FAR); X.rate = 2;
    tick();
    printf("  the next undone by the far end's renegotiation down 20 s on: hold-off %u s\n", P.hold_ms / 1000);
    CHECK_EQ_I((int)P.hold_ms, 240000);
    /* granted again; holds 30 s: halves; a drop after that is not its fault */
    a = until_act(40000, &t);
    CHECK_EQ_I(a.op, V32_ACT_RENEG);
    event(V32_PEV_RENEG, 2, 0, V32_WHY_OURS); X.rate = 4;
    tick();
    for (i = 0; i < 3001; i++) tick();
    printf("  the next held 30 s: hold-off %u s\n", P.hold_ms / 1000);
    CHECK_EQ_I((int)P.hold_ms, 120000);
    event(V32_PEV_RETRAIN, 4, 1, V32_WHY_FAR); X.rate = 2;
    tick();
    CHECK_EQ_I((int)P.hold_ms, 120000);
    /* a raise that ends in a retrain (ours failed): doubles */
    a = until_act(40000, &t);
    CHECK_EQ_I(a.op, V32_ACT_RENEG);
    event(V32_PEV_RN_FAILED, 2, 0, V32_WHY_OURS);
    tick();
    printf("  a raise of ours ending in a retrain: hold-off %u s, retrains counted %d\n", P.hold_ms / 1000, P.auto_rt);
    CHECK_EQ_I((int)P.hold_ms, 240000); CHECK_EQ_I(P.auto_rt, 0);
    /* refused by R5 (8 Note 1: the rate came back the same): doubles */
    a = until_act(40000, &t);
    CHECK_EQ_I(a.op, V32_ACT_RENEG);
    event(V32_PEV_RENEG, 2, 0, V32_WHY_OURS);
    tick();
    CHECK_EQ_I((int)P.hold_ms, 480000);
    /* to 16 min at most */
    for (i = 0; i < 4; i++) {
        a = until_act(200000, &t);
        CHECK_EQ_I(a.op, V32_ACT_RENEG);
        event(V32_PEV_RENEG, 2, 0, V32_WHY_OURS);
        tick();
    }
    CHECK_EQ_I((int)P.hold_ms, (int)V32POL_HOLD_MAX_MS);
    /* no raise without can_reneg */
    reset();
    meas(2, V32_RALL, V32_RALL, 50, 2, 4);
    X.can_reneg = 0;
    a = until_act(20000, &t);
    CHECK_EQ_I(a.op, V32_ACT_NONE);

    /* V.32terbo's rates (5, 6) go through the same rules: down from 19200
     * to fit (16800), and up from 16800 to 19200 after the hold-off. What
     * keeps a terbo answerer from raising toward a V.32bis caller is the
     * modem's rates_up (no B13 / B14 in R2: test_caller), not the policy */
    reset();
    meas(6, V32_RALL | V32_RTERBO, V32_RALL | V32_RTERBO, -10, 5, 5);
    a = until_act(1000, &t);
    printf("  V.32terbo: poor error at 19200, fit 16800: op %d rate %d after %ld ms\n", a.op, a.rate, t * 10);
    CHECK_EQ_I(a.op, V32_ACT_RENEG); CHECK_EQ_I(a.rate, 5); CHECK_EQ_I(a.why, V32_WHY_RX_ERRORS);
    reset();
    meas(5, V32_RALL | V32_RTERBO, V32_RALL | V32_RTERBO, 50, 5, 6);
    a = until_act(10000, &t);
    printf("  V.32terbo: room for 19200 at 16800: op %d rate %d at %ld ms\n", a.op, a.rate, t * 10);
    CHECK_EQ_I(a.op, V32_ACT_RENEG); CHECK_EQ_I(a.rate, 6);
    CHECK_EQ_I(t * 10, 70000);
    T_REPORT("test_policy");
}
