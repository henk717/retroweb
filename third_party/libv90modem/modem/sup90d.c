/* The link supervisor's rules for the V.90 / V.92 digital modem's V.34
 * upstream (0.9.0, #23 stage 4, #27): what the engine (p34d.c) does when
 * its watches raise an alarm, when the caller renegotiates, and when the
 * line is good again for more. Until 0.8.0 they were the engine's own (line
 * E, as V.34's: sup34.c); they are the supervisor's now, unchanged, each
 * decision a note (supnote.h) that the API records as the supervisor's
 * (shadow 0). The engine carries them out (p34di.h): our Rd at the same
 * ceiling or a lower or higher one, a retrain, the end of the call. The
 * analogue modem's rules are in sup90a.c. See sup90.h. */
#ifdef P34D_XID_TRACE
#include <stdio.h>
#endif
#include "sup90.h"
#include "p34di.h"

static void retrain(p34d_t *p, int ours) { p34d__retrain(p, ours); }
static void fail(p34d_t *p, int err) { p34d__fail(p, err); }
static void start_rd(p34d_t *p) { p34d__start_rd(p); }

/* our upstream ceiling moved by our own hand (a drop, an up-step, a
 * restore): the grace runs from now (as v34dx's; 0.8.0 review C1) */
static void rate_moved(p34d_t *p) { p->t_rate = (uint16_t)(p->now >> 13); }
/* units of 1.024 s since t_rate (16 bits: wraps after 18.6 h, when an
 * old move reads young once: one raise waits a grace more) */
static uint32_t rate_age(p34d_t const *p) { return (uint16_t)((uint16_t)(p->now >> 13) - p->t_rate); }
static int grace_run(const p34d_t *p)
{
    uint32_t units = rate_age(p);
    return units * 1024u >= 1000u * p->up_grace;
}
static int may_raise(const p34d_t *p) { return (p->up_flags & P34_UP_LAST) || grace_run(p); }

/* out of step with the caller's frames (0.7.7's watch), or an error a slip
 * brought: our Rd at the same ceiling (9.6.1), whose B1 starts the decoder
 * in step again, nothing delivered until then (P34_HOLD); the ceiling one
 * step back towards a drop's when may_raise (as v34dx's frames_reneg) */
static void frames_reneg(p34d_t *p, int resync)
{
    if ((p->up_flags & P34_UP_DROPPED) && (p->up_flags >> 4) > p->mp.max_rate && may_raise(p)) {
        p->mp.max_rate++;
        p->up_flags |= P34_UP_LAST; rate_moved(p);
    }
    if (resync) p->up_flags2 = (uint8_t)((p->up_flags2 & 0x3Cu) | P34_RESYNC);
    else { p->up_flags |= P34_RN_FRAMES; p->up_flags2 = 0; }
    p->up_flags |= P34_HOLD; v34up_hold(&p->up);
    start_rd(p);
}

/* The receiver's error has been above what the rate needs for a second:
 * renegotiate with a lower ceiling in MP (9.6.1.1), or retrain when there
 * is nothing lower. */
/* one_step: when the measure leaves nothing, a step down (as v34dx's) */
static void rate_down(p34d_t *p, int one_step, int rule)
{
    int cause = rule == SUPR_DROP ? CEV_OF(WHY_RX_ERRORS) : CEV_B1;
    int32_t snr = v34up_snr_db10(v34up_mse_mean(&p->up)) - Q_MARGIN_DB10;    /* (its mean: 0.8.0 F20) */
    int drn = v34up_rate_n(snr, p->cfg.sym_rate), now = p->up_rate / 2400;
#ifdef P34D_XID_TRACE
    fprintf(stderr, "P34 rate_down: snr %d, now %d, wanted %d\n", (int)snr, now, drn);
#endif
    if (drn >= now) drn = now - 1;
    if (one_step && drn < 2) drn = (now < p->mp.max_rate ? now : p->mp.max_rate) - 1;   /* (as v34dx's) */
    if (drn < 2) { supnote(&p->note, rule, SUPA_RETRAIN, cause, 0); retrain(p, WHY_RX_ERRORS); return; }
    supnote(&p->note, rule, SUPA_RATE_DOWN, cause, drn * 2400);
    /* an up-step of ours that a drop followed within the grace: wait twice
     * as long before the next (60 s at most; t_rate: the up-step's) */
    if ((p->up_flags & P34_UP_LAST) && !grace_run(p))
        p->up_grace = (uint8_t)(p->up_grace >= 30 ? 60 : 2 * p->up_grace);
    if (!(p->up_flags & P34_UP_DROPPED) || now > (p->up_flags >> 4)) p->up_flags = (uint8_t)((now > 15 ? 15 : now) << 4);
    p->up_flags = (uint8_t)((p->up_flags & 0xF0u) | P34_UP_DROPPED);
    p->up_good = 0;
    p->mp.max_rate = (uint8_t)drn;
    rate_moved(p);
    p->rate_drops++;
    start_rd(p);
}

/* The error watch's rules for a resync of ours, as v34dx's rs_worse (the
 * relapse within P34_RESYNC_MS, P34_RS_RUN alarms within P34_RS_GAP_MS) */
static int rs_worse(const p34d_t *p, unsigned *run, unsigned *byp, unsigned *bypl, int *relapse)
{
    int entry = (p->up_flags2 & P34_RS_ENTRY) != 0;
    int near = entry && (int64_t)p->t < MS(P34_RS_GAP_MS);
    *relapse = entry && (int64_t)p->t < MS(P34_RESYNC_MS);
    *run = near ? ((p->up_flags2 >> 2) & 3u) + 1u : 0u;
    if (*run > 3u) *run = 3u;               /* (two bits) */
    *byp = *relapse ? (p->up_flags2 >> 4) & 3u : 0u;
    *bypl = near ? (p->up_flags2 >> 4) & 3u : 0u;
    return *relapse || *run >= P34_RS_RUN;
}

static void rs_go(p34d_t *p, unsigned run, unsigned byp)
{
    p->slip_on = 0;
    p->up_flags2 = (uint8_t)((run << 2) | (byp << 4));
    frames_reneg(p, 1);
}

static int32_t rs_syms(const p34d_t *p, int32_t ms) { return (int32_t)((int64_t)ms * p->cfg.sym_rate / 1000); }

/* as v34dx's rs_bypass */
static int rs_bypass(p34d_t *p, unsigned byp)
{
    return byp < P34_RS_RUN && v34up_budget(p->now, &p->byp_at, &p->byp_used, (uint32_t)MS(P34_BYP_EVERY_MS), P34_BYP_BURST);
}

/* a slip's run, as v34dx's rs_slip: one that began at a hole in the
 * signal (a bearer's fill), or followed the host's report and lasted
 * P34_SLIP_HOST_MS from it */
static int rs_slip(const p34d_t *p)
{
    int32_t run = p->up.run;
    int32_t lead = run - p->up.since_hole - p->up.hole_len;   /* (its first bad symbol to the hole's start) */
    if (run >= V34UP_BAD_SYMS / 2 && p->up.since_hole < V34UP_NO_HOLE && lead >= -P34_HOLE_SLACK && lead <= P34_HOLE_LEAD) return 1;
    return p->slip_on && (int32_t)(p->now - p->slip_at) >= 0
        && run >= rs_syms(p, P34_SLIP_HOST_MS)
        && run <= (int32_t)((int64_t)(int32_t)(p->now - p->slip_at) * p->cfg.sym_rate / 8000) + P34_HOLE_SLACK;
}

/* The error watch's alarm (V34UP_SLOW, the frames not suspect): as
 * v34dx's resync_rule */
static void resync_rule(p34d_t *p, int32_t inrow)
{
    unsigned run, byp, bypl; int relapse;
    int rx = CEV_OF(WHY_RX_ERRORS);
    if (!rs_worse(p, &run, &byp, &bypl, &relapse)) { supnote(&p->note, SUPR_RESYNC, SUPA_RENEG_SAME, rx, 0); rs_go(p, run, bypl); }
    else if (rs_slip(p) && rs_bypass(p, byp)) { supnote(&p->note, SUPR_RESYNC_BYPASS, SUPA_RENEG_SAME, rx, 0); rs_go(p, run, byp + 1); }
    else if (!rs_slip(p) && inrow >= V34UP_BAD_SYMS / 2 && bypl < P34_RS_RUN) {
        supnote(&p->note, SUPR_RESYNC_F19, SUPA_RENEG_SAME, rx, 0); rs_go(p, run, bypl + 1);    /* (F19's rule) */
    }
    else { p->slip_on = 0; rate_down(p, 0, SUPR_DROP); }
}

/* the host's slip report (p34d_slip) on each data symbol: as v34dx's
 * rs_tick */
static void rs_tick(p34d_t *p)
{
    int32_t d;
    if (!p->slip_on) return;
    if (p->state != P34_DATA || p->in_reneg || p->clearing) { p->slip_on = 0; return; }
    d = (int32_t)(p->now - p->slip_at);
    if (d < 0) return;
    if (rs_slip(p)) {
        unsigned run, byp, bypl; int relapse, worse = rs_worse(p, &run, &byp, &bypl, &relapse);
        p->slip_on = 0;
        if (relapse || !v34up_budget(p->now, &p->host_at, &p->host_used, (uint32_t)MS(P34_HOST_EVERY_MS), P34_HOST_BURST)) {
            supnote(&p->note, SUPR_HOST_SLIP_REFUSED, SUPA_NONE, CEV_FRAMES, 0);
            return;
        }
        if (!worse) { supnote(&p->note, SUPR_HOST_SLIP, SUPA_RENEG_SAME, CEV_FRAMES, 0); rs_go(p, run, bypl); }
        else if (rs_bypass(p, byp)) { supnote(&p->note, SUPR_HOST_SLIP_BYPASS, SUPA_RENEG_SAME, CEV_FRAMES, 0); rs_go(p, run, byp + 1); }
        else supnote(&p->note, SUPR_HOST_SLIP_REFUSED, SUPA_NONE, CEV_FRAMES, 0);
    } else if (d > MS(P34_SLIP_WAIT_MS + P34_SLIP_HOST_MS)) p->slip_on = 0;
}

int p34d_slip(p34d_t *p, int32_t rel)
{
    if (p->state != P34_DATA || p->in_reneg || p->clearing || !p->up.rx_ready) return -1;
    p->slip_at = p->now + (uint32_t)rel;
    p->slip_on = 1;
    return 0;
}

/* In data mode, a symbol with no event: is the line good again for a
 * higher upstream rate than a drop of ours left (p34d.h, P34_UP_*)? */
static void up_watch(p34d_t *p)
{
    int cur = p->up_rate / 2400, from = p->up_flags >> 4, n;
    if (!(p->up_flags & P34_UP_DROPPED) || p->clearing) return;
    /* an up-step the caller did not take: nothing more to ask for */
    if ((p->up_flags & P34_UP_LAST) && cur < p->mp.max_rate) {
        from = cur; p->up_flags = (uint8_t)((from << 4) | P34_UP_DROPPED);
    }
    if (p->cfg.max_up_rate && from > p->cfg.max_up_rate / 2400) from = p->cfg.max_up_rate / 2400;
    if (from > 14) from = 14;
    /* the grace runs from our last drop; an up-step since leaves the next
     * to the 5 s of good error alone */
    if (cur >= from || !may_raise(p)) {
        p->up_good = 0; return;
    }
    n = v34up_rate_n(v34up_snr_db10(p->up.rx.mse), p->cfg.sym_rate);  /* TRN2d's own rule */
    if (n <= cur) { p->up_good = 0; return; }
    if (++p->up_good < P34_UP_SYMS(p->cfg.sym_rate)) return;
    p->up_good = 0;
    p->mp.max_rate = (uint8_t)(n > from ? from : n);
    p->up_flags = (uint8_t)((from << 4) | P34_UP_DROPPED | P34_UP_LAST);
    supnote(&p->note, SUPR_UP_STEP, SUPA_RATE_UP, CEV_RATE_UP, p->mp.max_rate * 2400);
    rate_moved(p);
    start_rd(p);
}

/* A rate renegotiation's MP: our upstream ceiling no higher than what our
 * receiver makes of the caller's own signal there (4-point, as TRN2d's
 * measure), when our receiver is on it by the end of our TRN2d (always when
 * the caller began it, as we answer its S-bar; when we did, on a short round
 * trip only). Only ever lowered here: as v34dx's (modem/v34dx.c reneg_limits),
 * a caller whose B1 comes at a rate our receiver can no longer decode
 * would otherwise lose the call. */
void sup90d_reneg_limit(p34d_t *p)
{
    int drn;
    if (p->rxmode != RX_SEQ) return;
    if ((p->up_flags & P34_RN_FRAMES) || (p->up_flags2 & P34_RESYNC)) return;     /* (as v34dx's reneg_limits) */
    drn = v34up_rate_n(v34up_snr_db10(p->up.rx.mse), p->cfg.sym_rate);
    if (drn < 2) drn = 2;
    if (drn < p->mp.max_rate) {
        /* an up-step of ours that our own measure turns down (as v34dx's
         * reneg_limits; line E review I2): gaining nothing, a flap; the grace
         * doubles and the next up-step waits it out */
        if ((p->up_flags & P34_UP_LAST) && drn <= p->up_rate / 2400) {
            p->up_grace = (uint8_t)(p->up_grace >= 30 ? 60 : 2 * p->up_grace);
            p->up_flags = (uint8_t)(p->up_flags & ~P34_UP_LAST);
            supnote(&p->note, SUPR_UP_REFUSED, SUPA_NONE, CEV_RATE_UP, 0);
        }
        p->mp.max_rate = (uint8_t)drn;
    }
}

/* The caller's S in data mode (s_heard): the caller renegotiating after a
 * drop of ours (as v34dx's s_heard): the ceiling the drop came from, capped
 * by reneg_limit's measure of the caller's TRN; as an up-step */
void sup90d_far_reneg(p34d_t *p)
{
    if (p->state == P34_DATA && (p->up_flags & P34_UP_DROPPED) && (p->up_flags >> 4) > p->mp.max_rate) {
        p->mp.max_rate = (uint8_t)(p->up_flags >> 4);
        p->up_flags |= P34_UP_LAST; rate_moved(p);
        supnote(&p->note, SUPR_FAR_RESTORE, SUPA_RATE_UP, CEV_FAR, p->mp.max_rate * 2400);
    }
}

/* A data-mode symbol's event (the watches are off during a renegotiation) */
void sup90d_rules(p34d_t *p, int ev, int32_t inrow)
{
    switch (ev) {
    /* in a renegotiation the call was up: not its end */
    case V34UP_B1_BAD:
        /* the B1 of our renegotiation undecodable (a worse line, or a slip
         * in it; not an up-step's, nor the caller's): the drop a step under
         * it, which renegotiates again (as v34dx's; a
         * retrain, as before, was the far more fragile answer on a slipping
         * bearer: 0.8.0 line E with PR #22) */
        if (p->in_reneg && !(p->stop_note & P34_NOTE_FAR) && (!(p->up_flags & P34_UP_LAST) || (p->up_flags & P34_RN_FRAMES) || (p->up_flags2 & P34_RESYNC))) {
            p->in_reneg = 0; p->up_flags2 = 0; rate_down(p, 1, SUPR_B1_OURS_STEP); p->up_flags |= P34_HOLD; v34up_hold(&p->up);
        }
        else if (p->in_reneg) {     /* (the caller's, or our up-step's) */
            supnote(&p->note, SUPR_B1_FAR_RETRAIN, SUPA_RETRAIN, CEV_B1, 0); retrain(p, WHY_RX_ERRORS);
        }
        /* the start-up's: the step failed, and the start-up is tried again,
         * as when no B1 has come in 9.4.1's time (0.8.2 ended the call: a
         * Courier's B1 now and then comes wrong on a clean line, after a late
         * E: test/fixtures usrb1). The retrains in a row are counted above us.
         * Recorded as the start-up's B1 rule, its action a retrain */
        else { supnote(&p->note, SUPR_B1_FAIL, SUPA_RETRAIN, CEV_B1, 0); retrain(p, WHY_OURS); }
        break;
    case V34UP_DEAD:   supnote(&p->note, SUPR_DEAD, SUPA_RETRAIN, CEV_OF(WHY_RX_LOST), 0); retrain(p, WHY_RX_LOST); break;
    /* the error watch: first our Rd at the same ceiling, as for the
     * frames (a slip of the bearer gives this error a second or so
     * before the frame watch can tell, if it ever does); the drop when
     * that did not help (as v34dx; 0.8.0 review C1) */
    case V34UP_SLOW:
        if (v34_rx_frames_suspect(&p->up.vrx)) { supnote(&p->note, SUPR_SLOW_FRAMES, SUPA_RENEG_SAME, CEV_FRAMES, 0); frames_reneg(p, 0); }
        else resync_rule(p, inrow);
        break;
    case V34UP_LOST:   supnote(&p->note, SUPR_LOST, SUPA_GIVE_UP, CEV_OF(WHY_RX_LOST), 0); fail(p, P34_ERR_CARRIER); break;
    /* out of step with the caller's frames (0.7.7's watch) */
    case V34UP_FRAMES: supnote(&p->note, SUPR_FRAMES, SUPA_RENEG_SAME, CEV_FRAMES, 0); frames_reneg(p, 0); break;
    /* nothing wrong: is the line good again for more? (0.8.0) */
    case V34UP_NONE:
        rs_tick(p);
        if (p->state == P34_DATA && !p->in_reneg) up_watch(p);
        break;
    default: break;
    }
}
