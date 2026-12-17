/* The link supervisor's rules for V.34 (0.9.0, #23 stage 3, #26): what the
 * engine (v34dx.c) does when its watches raise an alarm, when the far end
 * renegotiates, and when the line is good again for more. Until 0.8.0 they
 * were the engine's own (line E); they are the supervisor's now, unchanged,
 * each decision a note (supnote.h) that the API records as the supervisor's
 * (shadow 0). The engine carries them out (v34dxi.h): a renegotiation at the
 * same ceilings or lower or higher ones, a retrain, the end of the call.
 * With V90M_OPT_ECHO_SEARCH, two rungs under those: the echo search's
 * coast and repair (below, "the echo search"). See sup34.h. */
#include <string.h>
#ifdef P34D_TRACE
#include <stdio.h>
#include "probe.h"
#endif
#include "sup34.h"
#include "v34dxi.h"
#include "sintab.h"
#include "clock.h"

static void retrain(v34dx_t *p, int ours) { v34dx__retrain(p, ours); }
static void fail(v34dx_t *p, int err) { v34dx__fail(p, err); }
static void set_mp_limits(v34dx_t *p, int measure) { v34dx__set_mp_limits(p, measure); }
static void start_reneg_tx(v34dx_t *p) { v34dx__start_reneg_tx(p); }

/* our receive ceiling moved by our own hand (a drop, an up-step, a
 * restore): the grace runs from now (t_rate, units of 8192 samples) */
static void rate_moved(v34dx_t *p) { p->t_rate = (uint16_t)(p->now >> 13); }
/* units of 1.024 s since t_rate (16 bits: wraps after 18.6 h, when an
 * old move reads young once: one raise waits a grace more) */
static uint32_t rate_age(v34dx_t const *p) { return (uint16_t)((uint16_t)(p->now >> 13) - p->t_rate); }

/* may our ceiling go up again: an up-step or restore since our last drop
 * (the next one needs no grace), or the grace run since our ceiling last
 * moved (grace_run). A renegotiation for the frames does not restart it: slips some
 * seconds apart would hold the rate down for the rest of the call (0.8.0
 * review C1) */
static int grace_run(const v34dx_t *p)
{
    uint32_t units = rate_age(p);
    return units * 1024u >= 1000u * p->up_grace;
}
static int may_raise(const v34dx_t *p) { return (p->up_flags & DX_UP_LAST) || grace_run(p); }

/* Does the echo search leave a renegotiation's measure out (#26)? While it
 * runs on trouble of our receiver's that is new: the error may be of a move
 * or a slip it is looking at, ours or what we receive, as when the far
 * end's TX_SLIP renegotiation answers a jump our receiver had too. Measured
 * all the same: a search the far end's S began (nothing wrong here before
 * it: an up-step of the far end's), and trouble that outlasted a resync of
 * ours (DX_RS_ENTRY), the line's. Unmeasured, in noise that stays, the far
 * end's B1 came at a rate our receiver could not decode, and a retrain
 * followed */
static int search_unmeasured(const v34dx_t *p)
{
    const v34srch_t *s = p->cfg.srch;
    return s && s->find.on && s->find_trouble && !(p->up_flags2 & DX_RS_ENTRY);
}

/* A rate renegotiation's MP: our receive ceiling no higher than what our
 * receiver makes of the far end's own TRN and MP there (4-point, as Phase
 * 4's measure), when our receiver is on them by the end of our TRN (always
 * when the far end began it, as we answer its S-bar; when we did, on a short
 * round trip only). Only ever lowered here. A far end may renegotiate because its
 * receiver had trouble, and ours with it: a caller asked us down to 26400
 * while our receiver was at 28 dB, and sent B1 at the 28800 our MP still
 * offered from Phase 4, which nothing could decode (2026-11-28). */
void sup34_reneg_limits(v34dx_t *p)
{
    /* not in our renegotiation at the same ceilings (for the frames, or the
     * error watch's first answer): the receiver's smoothed error still holds
     * the slipped decoder's, and would lower the rate the slip never
     * touched; a line really worse shows as its B1 undecodable or the error
     * watch again, the drop (review: C1 / I2). Nor where the echo search
     * leaves it out (search_unmeasured) */
    if (p->rxmode == RX_SEQ && !(p->up_flags & DX_RN_FRAMES) && !(p->up_flags2 & DX_RESYNC)
        && !search_unmeasured(p)) {
        int n = v34up_rate_n(v34up_snr_db10(p->up.rx.mse), p->cfg.sym_rate);
        if (n < p->line_n) {
            /* an up-step of ours that our own measure turns down: the line
             * was not as good as data mode said. A flap, as an up-step a drop
             * follows, when it gains nothing (a partial one is progress): the
             * grace doubles (to 60 s) and the next up-step waits
             * it out (line E review I2: it was asked again every few seconds) */
            if ((p->up_flags & DX_UP_LAST) && n <= p->rx_rate / 2400) {
                p->up_grace = (uint8_t)(p->up_grace >= 30 ? 60 : 2 * p->up_grace);
                p->up_flags = (uint8_t)(p->up_flags & ~DX_UP_LAST);
                supnote(&p->note, SUPR_UP_REFUSED, SUPA_NONE, CEV_RATE_UP, 0);
            }
            p->line_n = n;
        }
    }
    set_mp_limits(p, 0);
}

/* the receiver's error has been above what the rate needs for a second */
/* one_step: when the measure leaves nothing, a step down, not a retrain (the B1 of a renegotiation
 * undecodable: the receiver's error may be a slip's, not the line's) */
static void rate_down(v34dx_t *p, int one_step, int rule)
{
    int cause = rule == SUPR_DROP ? CEV_OF(WHY_RX_ERRORS) : CEV_B1;
    /* (the error's mean, v34up_mse_mean: 0.8.0 F20) */
    int n = v34up_rate_n(v34up_snr_db10(v34up_mse_mean(&p->up)) - Q_MARGIN_DB10, p->cfg.sym_rate), cur = p->rx_rate / 2400;
    if (n >= cur) n = cur - 1;
    /* (one_step: the measure says nothing is left, the error a slip's, it
     * may be: a step under the B1 that failed, not a retrain) */
    if (one_step && n < (p->cfg.sym_rate == 2400 ? 1 : 2)) n = (cur < p->line_n ? cur : p->line_n) - 1;
    if (n < (p->cfg.sym_rate == 2400 ? 1 : 2)) { supnote(&p->note, rule, SUPA_RETRAIN, cause, 0); retrain(p, WHY_RX_ERRORS); return; }
    supnote(&p->note, rule, SUPA_RATE_DOWN, cause, n * 2400);
    /* an up-step of ours that a drop followed within the grace: the line
     * sits on the edge; wait twice as long before the next one (60 s at
     * most). t_rate is the up-step's or restore's */
    if ((p->up_flags & DX_UP_LAST) && !grace_run(p))
        p->up_grace = (uint8_t)(p->up_grace >= 30 ? 60 : 2 * p->up_grace);
    /* the rate this drop came from: up-steps go no higher (bits 4:7) */
    if (!(p->up_flags & DX_UP_DROPPED) || cur > (p->up_flags >> 4)) p->up_flags = (uint8_t)((cur > 15 ? 15 : cur) << 4);
    p->up_flags = (uint8_t)((p->up_flags & 0xF0u) | DX_UP_DROPPED);
    p->up_good = 0;
    p->line_n = n;
    set_mp_limits(p, 0);
    p->rate_drops++;
    rate_moved(p);
    start_reneg_tx(p);
}

/* In data mode, a symbol with no event: is the line good again for a
 * higher receive rate than a drop of ours left (v34dx.h, V34DX_UP_SYMS)? */
static void up_watch(v34dx_t *p)
{
    int cur = p->rx_rate / 2400, from = p->up_flags >> 4, n;
    int top = p->cfg.peer_1664 ? 14 : 12;
    if (!(p->up_flags & DX_UP_DROPPED) || p->clearing || p->far_clear) return;
    /* an up-step the far end did not take (its MP, or the renegotiation's
     * own measure): nothing more to ask for */
    if ((p->up_flags & DX_UP_LAST) && cur < p->line_n) {
        from = cur; p->up_flags = (uint8_t)((from << 4) | DX_UP_DROPPED);
    }
    if (p->cfg.max_rx_rate && from > p->cfg.max_rx_rate / 2400) from = p->cfg.max_rx_rate / 2400;
    if (from > top) from = top;
    /* the grace runs from our last drop (t_rate); an up-step since leaves the next to
     * the 5 s of good error alone */
    if (cur >= from || !may_raise(p)) {
        p->up_good = 0; return;
    }
    n = v34up_rate_n(v34up_snr_db10(p->up.rx.mse), p->cfg.sym_rate);   /* Phase 4's own rule */
    if (n <= cur) { p->up_good = 0; return; }
    if (++p->up_good < V34DX_UP_SYMS(p->cfg.sym_rate)) return;
    p->up_good = 0;
    p->line_n = n > from ? from : n;
    p->up_flags = (uint8_t)((from << 4) | DX_UP_DROPPED | DX_UP_LAST);
    supnote(&p->note, SUPR_UP_STEP, SUPA_RATE_UP, CEV_RATE_UP, p->line_n * 2400);
    rate_moved(p);
    set_mp_limits(p, 0);
    start_reneg_tx(p);
}

/* The far end's S in data mode (s_heard): the far end renegotiating after
 * a drop of ours: often the same
 * event, a bearer's shift its frame watch caught some seconds after
 * our error watch dropped (0.7.7 retrained there, back to Phase 4's
 * rate): the ceiling the drop came from, which reneg_limits caps by
 * what our receiver makes of the far end's TRN (always measured when
 * the far end began it). As an up-step: one our measure turns down, or
 * a drop soon after, doubles the grace (as 0.7.8; the controller's
 * ruling, line E: 0.8.0 not worse than 0.7.8). Not where the echo search
 * leaves that measure out (search_unmeasured): nothing would cap it, and
 * on a bearer that slips at a steady rate (impair drift-100) the far end's
 * B1 came at the restored rate our receiver could not decode (#26) */
void sup34_far_reneg(v34dx_t *p)
{
    if (p->state == DX_DATA && (p->up_flags & DX_UP_DROPPED) && (p->up_flags >> 4) > p->line_n
        && !search_unmeasured(p)) {
        p->line_n = p->up_flags >> 4; set_mp_limits(p, 0);
        p->up_flags |= DX_UP_LAST; rate_moved(p);
        supnote(&p->note, SUPR_FAR_RESTORE, SUPA_RATE_UP, CEV_FAR, p->line_n * 2400);
    }
}

/* Out of step with the far end's frames (0.7.7's watch, V34UP_FRAMES), or
 * an error a slip brought (V34UP_SLOW with v34_rx_frames_suspect): a
 * renegotiation of ours at the same ceilings (11.6), whose B1 starts the
 * decoder in step again (0.7.7 retrained, 11.5: several seconds without
 * data where this costs about half of one). Nothing the decoder makes
 * until that B1 is delivered (DX_HOLD). And, as a retrain's Phase 4 would,
 * our ceiling back towards the rate a drop of ours came from: one step
 * (0.8.0 review I2: nothing measures it here unless the round trip is
 * short; the far end's renegotiation, which is measured, may restore it
 * whole, s_heard), and as an up-step would, only once the grace since our
 * ceiling last moved has run, or after an up-step or restore since the
 * drop (may_raise; review C1: the grace from t_rate, not from the last
 * renegotiation, which every slip would restart). A restore counts as an
 * up-step: a drop within the grace after it doubles the grace. */
static void frames_reneg(v34dx_t *p, int resync)
{
    if ((p->up_flags & DX_UP_DROPPED) && (p->up_flags >> 4) > p->line_n && may_raise(p)) {
        p->line_n++; set_mp_limits(p, 0);
        p->up_flags |= DX_UP_LAST; rate_moved(p);
    }
    if (resync) p->up_flags2 = (uint8_t)((p->up_flags2 & 0x3Cu) | DX_RESYNC);
    else { p->up_flags |= DX_RN_FRAMES; p->up_flags2 = 0; }
    p->up_flags |= DX_HOLD; v34up_hold(&p->up);
    start_reneg_tx(p);
}

/* The error watch's rules for a resync of ours, as they stand: after data
 * mode came back from a resync of ours, an alarm within DX_RESYNC_MS says
 * it did not help (a relapse); within DX_RS_GAP_MS, DX_RS_RUN times
 * running, alarms that keep coming back. Either is a worse line: 1, the
 * drop. Otherwise (after a start-up, a retrain, a renegotiation for the
 * frames or a far one, or long after a resync) 0: the resync first, what a
 * slip needs (the drop would be read off a slipped decoder). run and byp:
 * up_flags2's bits for the resync if one begins (byp: the slips' bypasses
 * in a row, below; a resync left quiet for DX_RESYNC_MS starts it afresh;
 * bypl: the same bits as F19 counts them for runs of no slip's, afresh only
 * when the streak of alarms ends) */
static int rs_worse(const v34dx_t *p, unsigned *run, unsigned *byp, unsigned *bypl, int *relapse)
{
    int entry = (p->up_flags2 & DX_RS_ENTRY) != 0;
    int near = entry && (int64_t)p->t < MS(DX_RS_GAP_MS);
    *relapse = entry && (int64_t)p->t < MS(DX_RESYNC_MS);
    *run = near ? ((p->up_flags2 >> 2) & 3u) + 1u : 0u;
    if (*run > 3u) *run = 3u;               /* (two bits) */
    *byp = *relapse ? (p->up_flags2 >> 4) & 3u : 0u;
    *bypl = near ? (p->up_flags2 >> 4) & 3u : 0u;
    return *relapse || *run >= DX_RS_RUN;
}

static void rs_go(v34dx_t *p, unsigned run, unsigned byp)
{
    p->up_spare = 0;
    p->up_flags2 = (uint8_t)((run << 2) | (byp << 4));
    frames_reneg(p, 1);
}

/* symbols of ms at our receive symbol rate */
static int32_t rs_syms(const v34dx_t *p, int32_t ms) { return (int32_t)((int64_t)ms * p->cfg.sym_rate / 1000); }

/* Where the rules drop, a slip's run gets the resync instead (a bypass):
 * DX_RS_RUN in a row at most (each after a resync that relapsed), and
 * DX_BYP_BURST, one more back every DX_BYP_EVERY_MS (a backstop) */
static int rs_bypass(v34dx_t *p, unsigned byp)
{
    return byp < DX_RS_RUN && v34up_budget(p->now, &p->byp_at, &p->byp_used, (uint32_t)MS(DX_BYP_EVERY_MS), DX_BYP_BURST);
}

/* Is the error watch's run (v34up_t.run, its bad symbols) a slip's? A
 * receiver the bearer slipped (160 samples are 68 4/7 symbols at 3429: out
 * of lock, unseen by the frame watch; 0.8.0 F19 review) and one a burst of
 * noise threw off look alike: the same unbroken run, an error 2 to 3 times
 * the limit that stays until a resync (measured: 1 s bursts 15 dB down and
 * 20 ms late packets, both at 31200), so neither the run's length nor its
 * level tells them apart. What does: a late or lost packet is played as
 * fill, so a slip's run begins at a hole in the signal (v34up_t.since_hole,
 * hole_len: the hole's start within DX_HOLE_SLACK after, DX_HOLE_LEAD
 * before, the run's first bad symbol), and a burst's does not, nor one
 * with a hole somewhere inside it (0.8.0 follow-up review: taken for slips
 * on length alone, 1 s bursts every 3 to 5 s were resynced for ever at a
 * rate they garble). Or the host reported a slip that this run followed
 * (DX_SLIP_ON) and it has lasted DX_SLIP_HOST_MS from it. The limit, by
 * design (an owner's decision, 0.8.0 follow-up's default ruling): a burst
 * that a hole of fill happens to open, every 4 to 5 s, is a slip every 4
 * to 5 s as far as anything here can tell, and is resynced at its rate as
 * a slip is, up to the budget (DX_BYP_*: 15 a minute); past the budget,
 * or closer together, it drops */
static int rs_slip(const v34dx_t *p)
{
    int32_t run = p->up.run;
    int32_t lead = run - p->up.since_hole - p->up.hole_len;   /* (its first bad symbol to the hole's start) */
    if (run >= V34UP_BAD_SYMS / 2 && p->up.since_hole < V34UP_NO_HOLE && lead >= -DX_HOLE_SLACK && lead <= DX_HOLE_LEAD) return 1;
    return (p->up_spare & DX_SLIP_ON) && (int32_t)(p->now - p->slip_at) >= 0
        && run >= rs_syms(p, DX_SLIP_HOST_MS)
        && run <= (int32_t)((int64_t)(int32_t)(p->now - p->slip_at) * p->cfg.sym_rate / 8000) + DX_HOLE_SLACK;
}

/* The error watch's alarm (V34UP_SLOW, the frames not suspect; inrow: its
 * bad symbols in a row). The resync; where the rules drop, the resync all
 * the same for a slip's run (rs_slip, rs_bypass: the count starts afresh
 * after a resync that held, under a budget in time). A run of no slip's
 * but one unbroken (inrow half the watch's count or more) keeps F19's
 * rule: DX_RS_RUN such resyncs in a streak of alarms, never started afresh
 * within it, then the drop; a line that keeps making long bad runs steps
 * down, and retrains below the lowest rate */
static void resync_rule(v34dx_t *p, int32_t inrow)
{
    unsigned run, byp, bypl; int relapse;
    int rx = CEV_OF(WHY_RX_ERRORS);
    if (!rs_worse(p, &run, &byp, &bypl, &relapse)) { supnote(&p->note, SUPR_RESYNC, SUPA_RENEG_SAME, rx, 0); rs_go(p, run, bypl); }
    else if (rs_slip(p) && rs_bypass(p, byp)) { supnote(&p->note, SUPR_RESYNC_BYPASS, SUPA_RENEG_SAME, rx, 0); rs_go(p, run, byp + 1); }
    else if (!rs_slip(p) && inrow >= V34UP_BAD_SYMS / 2 && bypl < DX_RS_RUN) {
        supnote(&p->note, SUPR_RESYNC_F19, SUPA_RENEG_SAME, rx, 0); rs_go(p, run, bypl + 1);    /* (F19's rule) */
    }
    else { p->up_spare = 0; rate_down(p, 0, SUPR_DROP); }
}

/* On each data symbol with nothing from the watches: the host's slip
 * report (DX_SLIP_ON, v34dx_slip). A run that follows it and lasts
 * DX_SLIP_HOST_MS unbroken (rs_slip) brings, sooner, the resync the
 * alarm would: never after a relapse (the watch's own verdict is due),
 * never a bypass the rules would not give a slip, and DX_HOST_BURST at
 * most, one more back every DX_HOST_EVERY_MS. A report whose run does not
 * come within DX_SLIP_WAIT_MS lapses: a false one costs nothing */
static void rs_tick(v34dx_t *p)
{
    int32_t d;
    if (!(p->up_spare & DX_SLIP_ON)) return;
    if (p->state != DX_DATA || p->in_reneg || p->clearing || p->far_clear) { p->up_spare = 0; return; }
    d = (int32_t)(p->now - p->slip_at);
    if (d < 0) return;
    if (rs_slip(p)) {
        unsigned run, byp, bypl; int relapse, worse = rs_worse(p, &run, &byp, &bypl, &relapse);
        p->up_spare = 0;
        if (relapse || !v34up_budget(p->now, &p->host_at, &p->host_used, (uint32_t)MS(DX_HOST_EVERY_MS), DX_HOST_BURST)) {
            supnote(&p->note, SUPR_HOST_SLIP_REFUSED, SUPA_NONE, CEV_FRAMES, 0);
            return;
        }
        if (!worse) { supnote(&p->note, SUPR_HOST_SLIP, SUPA_RENEG_SAME, CEV_FRAMES, 0); rs_go(p, run, bypl); }
        else if (rs_bypass(p, byp)) { supnote(&p->note, SUPR_HOST_SLIP_BYPASS, SUPA_RENEG_SAME, CEV_FRAMES, 0); rs_go(p, run, byp + 1); }
        else supnote(&p->note, SUPR_HOST_SLIP_REFUSED, SUPA_NONE, CEV_FRAMES, 0);
    } else if (d > MS(DX_SLIP_WAIT_MS + DX_SLIP_HOST_MS)) p->up_spare = 0;
}

int v34dx_slip(v34dx_t *p, int32_t rel)
{
    if (p->state != DX_DATA || p->in_reneg || p->clearing || p->far_clear || !p->up.rx_ready) return -1;
    /* (reported after it: at_sample in the past, rs_slip's run measured from it) */
    p->slip_at = p->now + (uint32_t)rel;
    p->up_spare = DX_SLIP_ON;
    return 0;
}

/* B1 that cannot be decoded: in a renegotiation the call was up (the far
 * end goes on in data mode, and hung up only once our carrier stopped).
 * The B1 of a renegotiation undecodable: a worse line, or a slip in it. Our
 * own renegotiation (not an up-step's, nor the far end's: a retrain, as
 * before): the drop now, a step under the B1 that failed, which
 * renegotiates again; the B1 it brings awaited (DX_HOLD, v34up_hold: the old
 * B1 is not read again). A retrain, as before, was the far more fragile
 * answer on a slipping bearer (0.8.0 line E with PR #22); rate_down retrains
 * when there is no lower rate */
static void b1_rule(v34dx_t *p)
{
    if (p->in_reneg && !(p->stop_note & DX_NOTE_FAR) && (!(p->up_flags & DX_UP_LAST) || (p->up_flags & DX_RN_FRAMES) || (p->up_flags2 & DX_RESYNC))) {
        /* (in_reneg 0 first: the drop is a renegotiation of its own,
         * begun afresh, neg_reset) */
        p->in_reneg = 0; p->up_flags2 = 0; rate_down(p, 1, SUPR_B1_OURS_STEP); p->up_flags |= DX_HOLD; v34up_hold(&p->up);
    }
    else if (p->in_reneg) {     /* (the far end's, or our up-step's) */
        supnote(&p->note, SUPR_B1_FAR_RETRAIN, SUPA_RETRAIN, CEV_B1, 0); retrain(p, WHY_RX_ERRORS);
    }
    else { supnote(&p->note, SUPR_B1_FAIL, SUPA_GIVE_UP, CEV_B1, 0); fail(p, DX_ERR_B1); }
}

/* The error watch: the error above what the rate needs for a second. A
 * slip of the bearer does that too: the decoder out of step with the far
 * encoder's frames makes wrong decisions about a second before the frame
 * watch can tell (it needs two windows, some 2.6 s), and a drop read off it,
 * slips some seconds apart, held the rate down for good (0.8.0 review C1; a
 * whole-frame slip may not show in the frame watch at all). So the alarm is
 * answered first by a renegotiation at the same ceilings, as for the frames
 * (its B1 puts a slipped decoder back in step), and the drop comes when that
 * did not help (resync_rule). A frame watch that already counted a window
 * out of step says slip whenever. Cost on a line that got worse: one
 * renegotiation, the drop some 2 s later */
static void alarm_rule(v34dx_t *p, int32_t inrow)
{
    if (v34_rx_frames_suspect(&p->up.vrx)) { supnote(&p->note, SUPR_SLOW_FRAMES, SUPA_RENEG_SAME, CEV_FRAMES, 0); frames_reneg(p, 0); }
    else resync_rule(p, inrow);
}

/* ---- the echo search (V90M_OPT_ECHO_SEARCH; Will Sowerbutts's voip-fixes
 * 690d636, 3ebd21f and 9e5b9f6, ported onto the rules above) ----
 *
 * In data mode the echo cancellers do not adapt. A packet network's jitter
 * buffer that grows or shrinks moves our echo, which is then no longer
 * cancelled, and the error watch's alarm follows; so does a packet lost on
 * its way to us, which brings the echo forward and the far end's data with
 * it. The rules above answer that with a renegotiation, which leaves the
 * echo where it is now and uncancelled: the resync does not help, the rate
 * goes down, and a retrain (whose training finds the echo again) comes some
 * seconds later. The search looks for where the echo went (ecfind.h), from
 * an error that has stayed over the rate's limit for FIND_FROM symbols in a
 * row. Its rungs:
 *   - COAST: an alarm while it searches waits for it (SUPR_ECHO_WAIT), and
 *     so does an undecodable B1 in a renegotiation it watches
 *     (SUPR_ECHO_B1_WAIT);
 *   - REPAIR: found, the canceller moves there and the receiver is put back
 *     as it was before (qamrx_put_back), the carrier's phase looked for
 *     anew (SUPR_ECHO_MOVED; in a renegotiation whose B1 failed,
 *     SUPR_ECHO_B1_RESUME: the far end is in data mode). What we receive
 *     that moved with it, the decoder is told of (v34_rx_skip);
 *   - RENEG_SAME: the rest of the move was on the path to the far end, whose
 *     receiver can stay out of step with our frames for good without
 *     knowing (SUPR_ECHO_TX_SLIP); or the data not good again with the echo
 *     where it moved (SUPR_ECHO_RENEG, FIND_TRIES at most).
 * Where it finds that the echo stayed, or nothing in time, the rules above
 * answer what waited for it, as they would have at once. Will's own answers
 * there (a retrain for a step, remembered and held off) are not taken: the
 * supervisor's ladder above is the one of record. Nor is his longer time
 * limit for a renegotiation the search watches (T_FIND_MS): line E's stays.
 * Opt-in: without a v34srch_t (v34dx_cfg.srch NULL) none of this runs, and
 * the engine costs a test a sample. */

#define FIND_FROM      160      /* symbols over the limit in a row: the search begins */
#define FIND_EVERY     1024     /* samples correlated between its verdicts */
#define FIND_MAX       16384    /* ... and at most, before it gives up */
#define FIND_TOTAL     48000    /* 6 s: all of it, renegotiations included */
#define FIND_GOOD      3        /* FIND_EVERYs that data must be good for */
#define FIND_TRIES     2        /* its renegotiations */
#define FIND_RESEND    2        /* times S is sent again in one */
#define FIND_RN_MS     500      /* the far end answers our S within this and a round trip */
#define GAP_MIN        40       /* received samples at 0 in a row: a slot the host filled */
#define GAP_FOR        MS(4000) /* what the search takes from it, so long after */
#define KEEP_EVERY     1024     /* symbols; timing's rate is taken over KEEP_MIN .. 8 of them */
#define KEEP_MIN       4
#define PH_PTS         V34SRCH_PH_PTS
#define PH_SKIP        80       /* symbols after a put-back before its points are taken */
#define PH_OFF         (PH_SKIP + 1)
#define PH_STEPS       256      /* of a quarter turn */
#define PH_PER         4        /* steps tried a symbol */
#define PH_FINE        64       /* points */
#define PH_NEAR        12       /* steps either way */
#define SANE_SHELL     32       /* one bad shell frame in so many: not data */
#define SANE_FROM      100      /* mapping frames: by then what was in the decoder is out */
#define SANE_WIN       100      /* ... and the windows it is judged in */
#define SKIP_UNIT      80       /* a packet of 10 ms */
#define SKIP_MAX       4
#define SKIP_TOL       12       /* of PH_STEPS, 4 degrees */
#define TX_SLIP_TOL    4        /* samples: what the search may be out by */
#define RECENT         8000     /* the supervisor's evidence: within a second */

static void search_stop(v34srch_t *s)
{
    s->find.on = s->find_wait = s->find_2nd = s->find_moved = s->find_settle = s->find_tries = s->find_rn = s->find_stayed = 0;
}

/* of an error this much of the signal, in the units of pw_res */
static int32_t error_power(const v34dx_t *p, int32_t mse)
{
    return (int32_t)((int64_t)p->pw_res * (mse < 65536 ? mse : 65536) >> 16);
}

/* could the echo of canceller c, uncancelled, be an error of this power?
 * Within 6 dB: moved, it leaves itself and the model of where it was */
static int echo_matters(const ec_t *c, int32_t noise)
{
    int64_t n = ec_norm(c), one = (int64_t)1 << 42;
    if (n > one) n = one;
    return ((n >> 20) * (c->energy / EC_NTAP) >> 22) * 4 >= noise;
}

static void find_begin(v34srch_t *s, int far, int refill)
{
    ecfind_start(&s->find);
    if (refill || far != s->find_far) s->find.upto += ECF_HIST;     /* its history is of another place */
    s->find_far = far;
}

/* the echo from beyond a packet network can move, the near hybrid's cannot:
 * the far canceller's first, when its echo is loud enough */
static void find_start(v34dx_t *p)
{
    v34srch_t *s = p->cfg.srch;
    if (s->find.on || p->clearing) return;
    search_stop(s);
    s->find_t0 = p->now;
    s->find_trouble = 1;
    find_begin(s, p->far_on && echo_matters(&p->fec, error_power(p, p->up.rx.mse)), 0);
}

/* the receiver as it is, every KEEP_EVERY symbols of good data (right
 * after a symbol: qamrx_clock) */
static void keep(v34dx_t *p)
{
    v34srch_t *s = p->cfg.srch;
    const qamrx_t *r = &p->up.rx;
    s->favg = s->favg ? s->favg + r->freq - s->favg / 4096 : (int64_t)r->freq * 4096;
    if (++s->keep_n < KEEP_EVERY) return;
    s->keep_n = 0; s->keep_i = (s->keep_i + 1) & 7;
    if (s->keeps < 8) s->keeps++;
    s->keep_at[s->keep_i].clock = qamrx_clock(r, p->now); s->keep_at[s->keep_i].nsym = r->nsym;
    qamrx_keep(r, s->favg, s->keep_at[s->keep_i].clock, &s->keep[s->keep_i & 1]);
}

/* Back in data mode after a move of the search's, with nothing renegotiated: a
 * receiver in lock can still have the wrong place in the far end's frames,
 * which its error does not show. Out of step by other than whole half data
 * frames, it is garbage alike everywhere, and the shell mapper cannot have
 * sent it (SANE_SHELL); by half data frames, the frame watch says so
 * (V34UP_FRAMES; Will's own check of the trellis's inversions is not in
 * this tree's decoder) */
static void sane_start(v34dx_t *p)
{
    v34srch_t *s = p->cfg.srch;
    s->sane_on = 1; s->sane_bad = s->sane_ok = 0;
    s->sane_f = p->up.vrx.frames + SANE_FROM;
    s->sane_fr = s->sane_f; s->sane_sh = p->up.vrx.shell_errors;
}

static void sane_tick(v34dx_t *p)
{
    v34srch_t *s = p->cfg.srch;
    const v34_rx_t *x = &p->up.vrx;
    int ok;
    if (!s->sane_on) return;
    if (!p->up.rx_ready || p->in_reneg) { s->sane_on = 0; return; }
    if (p->up.q_bad || s->find.on) { sane_start(p); return; }      /* disturbed again: from its end */
    if ((int32_t)(x->frames - s->sane_f) <= 0) { s->sane_sh = x->shell_errors; return; }
    if ((int32_t)(x->frames - s->sane_fr) < SANE_WIN) return;
    ok = (x->shell_errors - s->sane_sh) * SANE_SHELL <= x->frames - s->sane_fr;
    s->sane_sh = x->shell_errors; s->sane_fr = x->frames;
    if (ok) { if (++s->sane_ok >= 2) s->sane_on = 0; return; }
    if (++s->sane_bad < 2) return;
    s->sane_on = 0;
    supnote(&p->note, SUPR_FRAMES, SUPA_RENEG_SAME, CEV_FRAMES, 0);
    frames_reneg(p, 0);
}

/* a renegotiation of the search's own: the far end's receiver, or ours
 * with the echo where it moved, begins the frames again */
static void find_reneg(v34dx_t *p, int rule)
{
    v34srch_t *s = p->cfg.srch;
    supnote(&p->note, rule, SUPA_RENEG_SAME, rule == SUPR_ECHO_TX_SLIP ? CEV_FRAMES : CEV_OF(WHY_RX_ERRORS), 0);
    s->find_tries++; s->find_settle = 0; s->find_rn = 1; s->find_resent = 0;
    find_begin(s, s->find_far, 0);
    v34dx__neg_reset(p);
    start_reneg_tx(p);
}

/* Was it what we receive that jumped, not our echo? A packet lost on its
 * way to us brings the echo forward as much, and the far end's data with
 * it: its carrier by some angle, which the phase found shows, and the frames
 * of it that the decoder counts. Packets of 10 ms, up to 4; of those that
 * the phase allows the one nearest to what the echo moved by (an ATA may add
 * to it). At 3429 baud no whole packet is whole symbols: every move reads
 * as the far end's path (a renegotiation) */
static void skipped(v34dx_t *p)
{
    v34srch_t *s = p->cfg.srch;
    int32_t n, best = 0, least = INT32_MAX, sym, off, way, slip;
    for (n = -SKIP_MAX; n <= SKIP_MAX; n++) {
        if (n * SKIP_UNIT * p->cfg.sym_rate % 8000 != 0) continue;
        sym = n * SKIP_UNIT * p->cfg.sym_rate / 8000;
        if (sym & 1) continue;
        /* the angle, of a quarter turn in PH_STEPS */
        off = (int32_t)(((uint32_t)sym * p->up.rx.dcar) >> (30 - 8)) & (PH_STEPS - 1);
        off = (s->ph_best - off) & (PH_STEPS - 1);
        if (off > PH_STEPS / 2) off = PH_STEPS - off;
        if (off > SKIP_TOL) continue;
        way = s->find_by + n * SKIP_UNIT;
        if (way < 0) way = -way;
        if (n != 0 && way > 2 * SKIP_UNIT) continue;
        if (way < least || n == 0) { least = n == 0 ? way / 4 : way; best = sym; }
    }
    slip = s->find_by + best * 8000 / p->cfg.sym_rate;
#ifdef P34D_TRACE
    printf("          V.34 resumed: echo moved %d, so the far end's signal skipped %d symbols, ours %d samples\n", (int)s->find_by, (int)best, (int)slip);
#endif
    if (best) v34_rx_skip(&p->up.vrx, best);
    if (slip > TX_SLIP_TOL || slip < -TX_SLIP_TOL) {
        s->slipped = 1; s->slip_t = p->now;
        find_reneg(p, SUPR_ECHO_TX_SLIP);
    }
}

/* the receiver put back as it was before the move (the one before the last
 * snapshot: the last may be of after it), with its loops where they would
 * be by now; right after a symbol. In data mode, or where B1 has failed: the
 * far end is in data mode, and its clock and carrier have gone on through
 * the renegotiation */
static void resume(v34dx_t *p)
{
    v34srch_t *s = p->cfg.srch;
    const qamrx_keep_t *k = &s->keep[(s->keep_i - 1) & 1];
    int i0 = (s->keep_i + 1 - s->keeps) & 7;
    int32_t t, n;
    s->resume = 0;
    if (s->keeps < KEEP_MIN || p->up.par.cfg.nonlinear || p->rxmode != RX_DATA
        || (p->in_reneg ? !s->b1_bad : !p->up.rx_ready)) return;
    t = (int32_t)(k->clock - s->keep_at[i0].clock);
    n = k->nsym - s->keep_at[i0].nsym;
#ifdef P34D_TRACE
    printf("          V.34 resumed: receiver put back (%d symbols of timing)\n", (int)n);
#endif
    if (n <= 0) return;
    qamrx_put_back(&p->up.rx, k, (int64_t)t * 4096 / n, qamrx_clock(&p->up.rx, p->now));
    s->coast = 1;
    s->ph_n = -PH_SKIP; s->ph_k = s->ph_fine = 0; s->ph_sum = 0; s->ph_min = INT64_MAX;
}

/* the error of n points turned by step k of a quarter turn, about the odd integers */
static int64_t phase_error(const v34srch_t *s, int n, int k)
{
    int32_t c = sintab[(k + SIN_N / 4) & SIN_MASK], sn = sintab[k & SIN_MASK];
    int64_t e = 0;
    int i;
    for (i = 0; i < n; i++) {
        int32_t re = (s->ph[i].re * c + s->ph[i].im * sn) >> 15, im = (s->ph[i].im * c - s->ph[i].re * sn) >> 15;
        re = (re & (2 * V34_ONE - 1)) - V34_ONE; im = (im & (2 * V34_ONE - 1)) - V34_ONE;
        e += re * re + im * im;
    }
    return e;
}

/* A point in data mode after a put-back. The phase is looked for PH_PER
 * steps a symbol, in PH_PTS points; by then it is some 70 symbols old, and
 * the carrier may be off by a little in frequency: looked for again nearby,
 * in fewer points and at once, before the receiver goes on by itself (the
 * one that puts the points on the odd integers, in a quarter turn: the rest
 * is differential) */
static void resume_point(v34dx_t *p)
{
    v34srch_t *s = p->cfg.srch;
    int64_t e, least = INT64_MAX;
    int i, at = 0;
    if (s->ph_n == -PH_OFF) return;
    if (s->ph_n < (s->ph_fine ? PH_FINE : PH_PTS)) {
        if (s->ph_n >= 0) s->ph[s->ph_n] = v34up_scale_in(&p->up);
        s->ph_n++;
        return;
    }
    if (!s->ph_fine) {
        for (i = 0; i < PH_PER; i++, s->ph_k++) {
            e = phase_error(s, PH_PTS, s->ph_k);
            s->ph_sum += e;
            if (e < s->ph_min) { s->ph_min = e; s->ph_best = s->ph_k; }
        }
        if (s->ph_k < PH_STEPS) return;
        if (s->ph_min * 2 >= s->ph_sum / PH_STEPS) { s->ph_n = -PH_OFF; s->coast = 0;
#ifdef P34D_TRACE
            printf("          V.34 resumed: no phase stands out (best %d: %lld, average %lld, mse %d)\n", (int)s->ph_best, (long long)s->ph_min, (long long)(s->ph_sum / PH_STEPS), (int)p->up.rx.mse);
#endif
            return;
        }
        p->up.rx.theta += (uint32_t)s->ph_best << (30 - 8);
        s->ph_fine = 1; s->ph_n = 0;
        return;
    }
    for (i = -PH_NEAR; i <= PH_NEAR; i++) {
        e = phase_error(s, PH_FINE, i);
        if (e < least) { least = e; at = i; }
    }
    p->up.rx.theta += (uint32_t)at << (30 - 8);
    s->ph_best = (s->ph_best + at) & (PH_STEPS - 1);
#ifdef P34D_TRACE
    printf("          V.34 resumed: phase %d of %d (%+d), %d dB better than the average\n", (int)s->ph_best, PH_STEPS, at,
           probe_db10(s->ph_sum / PH_STEPS * PH_FINE / PH_PTS, least > 0 ? least : 1) / 10);
#endif
    s->ph_n = -PH_OFF;
    s->coast = 0;
    if (p->in_reneg) {
        p->up.rx_ready = 1; s->b1_bad = 0;      /* B1 is past: what comes is data (sane_tick will say) */
        search_stop(s);
        sane_start(p);
        return;
    }
    skipped(p);
}

/* the canceller moved to where the echo is now, d samples later; the
 * receiver put back after the next symbol. 0, or -1: out of reach */
static int find_move(v34dx_t *p, int d, int rule)
{
    v34srch_t *s = p->cfg.srch;
    int at = p->ecd.delay + (s->find_far ? p->far_back : 0) + d;
    if (at < 0 || at + EC_NTAP >= ECDLY_HIST - 8) return -1;
    supnote(&p->note, rule, SUPA_REPAIR, rule == SUPR_ECHO_B1_RESUME ? CEV_B1 : CEV_OF(WHY_RX_ERRORS), 0);
#ifdef P34D_TRACE
    printf("          V.34 echo search: the %s echo moved %+d samples%s\n", s->find_far ? "far" : "near", d, p->in_reneg ? " (in a renegotiation)" : "");
#endif
    if (s->find_far) p->far_back += d;
    else { p->ecd.delay += d; p->far_back -= d; }
    s->finds++; s->find_moved++; s->find_settle = 1; s->find_good = 0; s->find_by = d;
    s->moved = 1; s->moved_t = p->now;
    find_begin(s, s->find_far, 1);
    s->resume = 1;
    return 0;
}

/* Where it stayed, or nothing found in time: what waited for the search has
 * the answer the rules above give it. A B1 undecodable, theirs; an alarm,
 * theirs (the frames suspect or not); within a renegotiation whose B1 has
 * not come, its B1 will say; with nothing waiting, the alarm if the error
 * stays */
static void find_gives_up(v34dx_t *p)
{
    v34srch_t *s = p->cfg.srch;
    int b1 = p->in_reneg && s->b1_bad, wait = s->find_wait;
    if (p->in_reneg && !b1) return;
    search_stop(s);
    if (b1) b1_rule(p);
    else if (wait == 2) { supnote(&p->note, SUPR_FRAMES, SUPA_RENEG_SAME, CEV_FRAMES, 0); frames_reneg(p, 0); }
    else if (wait) alarm_rule(p, s->inrow);
}

/* Each sample, after the receiver, while it searches. It can end in data
 * mode, before the alarm or while the alarm waits (find_wait); during a
 * renegotiation; or after one whose B1 failed (the far end is in data mode,
 * we hear nothing of it yet) */
static void find_tick(v34dx_t *p)
{
    v34srch_t *s = p->cfg.srch;
    int32_t n = s->find.n, noise;
    int b1 = p->in_reneg && s->b1_bad, wait = s->find_wait && !p->in_reneg, this_one, other, v = ECF_STAYED, d, late;
    /* good again with nothing moved: the frame watch, as without the search
     * (sane_start only after a move; after none it renegotiated before the
     * frame watch would have, and impair drift-100 then went another way:
     * the soak lost the call) */
    if (p->up.rx_ready && !p->in_reneg && !wait && !s->find_moved && p->up.q_bad == 0) { search_stop(s); return; }
    if (n == 0 || n % FIND_EVERY != 0 || s->find.pos + 1 != s->find.upto) return;
    late = clk_diff(p->now, s->find_t0) > FIND_TOTAL;
    /* an echo too quiet to be this error has not moved, whatever it did */
    noise = error_power(p, p->up.rx.mse);
    this_one = s->find_moved || ecfind_power(&s->find) * 4 >= noise;
    other = !s->find_2nd && !s->find_moved
         && (s->find_far ? echo_matters(&p->ec, noise) : p->far_on && echo_matters(&p->fec, noise));
    if (s->find_moved && !p->in_reneg && s->ph_n == -PH_OFF && p->up.q_bad == 0) {
        if (++s->find_good >= FIND_GOOD) { search_stop(s); sane_start(p); return; }       /* the data is good again */
    } else s->find_good = 0;
    if (this_one) v = ecfind_verdict(&s->find, s->gap_len && clk_diff(p->now, s->gap_t) < GAP_FOR ? s->gap_len : 0, &d);
    if (v != ECF_STAYED) s->find_stayed = 0;
    if (v == ECF_MOVED && !late && find_move(p, d, b1 ? SUPR_ECHO_B1_RESUME : SUPR_ECHO_MOVED) == 0) return;
    if (late || (v != ECF_STAYED && n >= FIND_MAX)) { find_gives_up(p); return; }
    if (v != ECF_STAYED || s->ph_n != -PH_OFF || s->resume) return;
    if (s->find_moved) {
        if (p->in_reneg && !b1) find_begin(s, s->find_far, 0);           /* watch on, through it */
        else if (!b1 && p->up.q_bad == 0) ;                              /* (good so far) */
        else if ((s->find_settle || b1) && s->find_tries < FIND_TRIES) find_reneg(p, SUPR_ECHO_RENEG);
        else find_gives_up(p);
        return;
    }
    if (p->in_reneg && !b1) {                       /* so far; from here on */
        s->find_stayed = !other;                   /* (the other is not looked at here) */
        find_begin(s, s->find_far, 0);
        return;
    }
    if (other) {
        s->find_2nd = 1;
        s->find_stayed = 0;
        find_begin(s, !s->find_far, 0);
        return;
    }
    if (b1 || wait) find_gives_up(p);
    else s->find_stayed = 1;        /* (nothing to move: search_wait, search_b1) */
}

/* A renegotiation of the search's own: the far end answers our S within a
 * round trip and a little, or has not heard it (its receiver had a jump
 * too): S again, FIND_RESEND times at most */
static void find_rn_tick(v34dx_t *p)
{
    v34srch_t *s = p->cfg.srch;
    if (!p->in_reneg || p->rxmode != RX_DATA || s->b1_bad
        || (p->state != DX_P4_TRN && p->state != DX_P4_MP)) return;
    if (clk_diff(p->now, p->t_neg) < MS(FIND_RN_MS) + p->ecd.delay + p->cfg.rtd || s->find_resent >= FIND_RESEND) return;
    s->find_resent++;
    v34dx__neg_reset(p);
    start_reneg_tx(p);
}

/* An alarm while the search runs: it waits for the search (COAST), 1. A
 * search begun on a lesser dip before a slot was filled has the echo where
 * it was in its history, and would find it stayed there: begun again. What
 * waits, an alarm of the error watch or of the frame watch (find_wait 1, 2).
 * A search that has found nothing to move (find_stayed: the echo stayed, on
 * every canceller that matters) has nothing to wait for: it stops, 0, and
 * the rules answer the alarm at once, as without the search. Waiting there
 * only put the same renegotiation off to the next verdict, up to
 * FIND_EVERY (128 ms) later; on a bearer that slips at a steady rate
 * (impair drift-100) 20 ms of that moved its E onto the next slip, both
 * ends lost it, and the renegotiation timed out into a retrain (#26). The
 * verdicts come every FIND_EVERY, the alarm a second after the error
 * began: a move behind that error has had several verdicts already */
static int search_wait(v34dx_t *p, int32_t inrow, int frames)
{
    v34srch_t *s = p->cfg.srch;
    if (s->find_wait) return 1;
    if (!s->find_moved && s->gap_len && clk_diff(s->gap_t, s->find_t0) > 0) { search_stop(s); find_start(p); }
    else if (!s->find_moved && s->find_stayed) { search_stop(s); return 0; }
    s->find_wait = frames ? 2 : 1; s->inrow = inrow;
    supnote(&p->note, SUPR_ECHO_WAIT, SUPA_COAST, CEV_OF(WHY_RX_ERRORS), 0);
    return 1;
}

/* A renegotiation's B1 undecodable while the search watches it: the search
 * decides from here (a move found puts the receiver back, the far end being
 * in data mode), 1; a move it found already, at once. One that has found
 * nothing to move (find_stayed, as search_wait) stops, 0: the rules answer
 * the B1 at once, as without the search (waiting a verdict only put their
 * answer off, impair drift+100) */
static int search_b1(v34dx_t *p)
{
    v34srch_t *s = p->cfg.srch;
    if (s->b1_bad) return 1;    /* (said on every symbol) */
    if (!s->find_moved && s->find_stayed) { search_stop(s); return 0; }
    s->b1_bad = 1;
    find_begin(s, s->find_far, 0);
    if (s->find_moved) { supnote(&p->note, SUPR_ECHO_B1_RESUME, SUPA_REPAIR, CEV_B1, 0); s->resume = 1; }
    else supnote(&p->note, SUPR_ECHO_B1_WAIT, SUPA_COAST, CEV_B1, 0);
    return 1;
}

/* ---- the search's hooks in the engine (sup34.h) ---- */

void sup34_search_init(v34dx_t *p)
{
    memset(p->cfg.srch, 0, sizeof *p->cfg.srch);
    p->cfg.srch->ph_n = -PH_OFF;
}

void sup34_search_sample(v34dx_t *p, int16_t rxs, int16_t x1, int16_t x)
{
    v34srch_t *s = p->cfg.srch;
    int32_t e;
    if (p->state < DX_P4_TRN) return;
    /* the echo the canceller searched for took out: the far one's or the near one's */
    e = s->find_far ? x1 - x : rxs - x1;
    ecfind_put(&s->find, e, x + e);
    /* no line gives samples at exactly 0 for long: a slot filled */
    if (rxs == 0) s->gap_run++;
    else {
        if (s->gap_run >= GAP_MIN) { s->gap_len = s->gap_run; s->gap_t = p->now; }
        s->gap_run = 0;
    }
    if (s->find.on) find_tick(p);
    if (s->find_rn && p->state != DX_FAILED && p->state != DX_RETRAIN) find_rn_tick(p);
}

int sup34_search_symbol(v34dx_t *p, int was_ready, int ev)
{
    v34srch_t *s = p->cfg.srch;
    if (s->resume) resume(p);
    if (p->up.rx_ready && !p->in_reneg && p->up.q_bad == FIND_FROM) find_start(p);
    if (p->up.rx_ready && !p->in_reneg && p->up.q_bad == 0 && !s->find.on && !s->coast) keep(p);
    resume_point(p);
    if (!was_ready && p->up.rx_ready && ev == V34UP_B1_BAD) ev = V34UP_NONE;     /* (resumed) */
    if (!p->in_reneg) sane_tick(p);
    return ev;
}

void sup34_search_begin(v34dx_t *p)
{
    v34srch_t *s = p->cfg.srch;
    s->b1_bad = 0; s->coast = 0; s->resume = 0;
    s->ph_n = -PH_OFF; s->sane_on = 0;
}

void sup34_search_data(v34dx_t *p)
{
    v34srch_t *s = p->cfg.srch;
    search_stop(s);
    /* (likely: its history then goes back) */
    s->find_far = p->far_on && echo_matters(&p->fec, error_power(p, p->up.mse_limit));
}

/* the far end's renegotiation in data mode: the search begins, if our
 * receiver's trouble had not begun it already (find_trouble) */
void sup34_search_far_s(v34dx_t *p)
{
    v34srch_t *s = p->cfg.srch;
    if (p->state != DX_DATA || s->find.on) return;
    find_start(p);
    s->find_trouble = 0;
}

int sup34_search_late_s(const v34dx_t *p)
{
    const v34srch_t *s = p->cfg.srch;
    return s->find_rn && clk_diff(p->now, p->t_neg) > MS(FIND_RN_MS) + p->ecd.delay + p->cfg.rtd;
}

void sup34_search_stop(v34dx_t *p) { search_stop(p->cfg.srch); }

void sup34_measure(sup_meas_t *m, const v34dx_t *p)
{
    const v34srch_t *s = p->cfg.srch;
    if (!s) return;
    m->rungs |= SUP_RUNG_COAST | SUP_RUNG_REPAIR;
    if (s->moved && clk_diff(p->now, s->moved_t) < RECENT) {
        m->evid |= SUP_EV_ECHO_MOVED;
        m->echo_move = (int16_t)s->find_by;
    }
    if (s->slipped && clk_diff(p->now, s->slip_t) < RECENT) m->evid |= SUP_EV_TX_SLIP;
}

/* A data-mode symbol's event from the watches (v34up_data: V34UP_*),
 * inrow the error watch's bad symbols in a row before it. sup34_data
 * (sup34.h) calls this for every event but V34UP_NONE with nothing
 * waiting */
void sup34_rules(v34dx_t *p, int ev, int32_t inrow)
{
    v34srch_t *s = p->cfg.srch;
    switch (ev) {
    case V34UP_B1_BAD:
        if (!(s && p->in_reneg && s->find.on && search_b1(p))) b1_rule(p);
        break;
    case V34UP_DEAD:   supnote(&p->note, SUPR_DEAD, SUPA_RETRAIN, CEV_OF(WHY_RX_LOST), 0); retrain(p, WHY_RX_LOST); break;
    case V34UP_SLOW:
        if (!(s && s->find.on && search_wait(p, inrow, 0))) alarm_rule(p, inrow);
        break;
    case V34UP_LOST:   supnote(&p->note, SUPR_LOST, SUPA_GIVE_UP, CEV_OF(WHY_RX_LOST), 0); fail(p, DX_ERR_CARRIER); break;
    /* out of step with the far end's frames (0.7.7's watch) */
    case V34UP_FRAMES:
        if (!(s && s->find.on && search_wait(p, inrow, 1))) { supnote(&p->note, SUPR_FRAMES, SUPA_RENEG_SAME, CEV_FRAMES, 0); frames_reneg(p, 0); }
        break;
    /* nothing wrong: is the line good again for more? (0.8.0) Not while
     * the search runs, nor (up-steps) while it checks the data after it */
    case V34UP_NONE:
        if (s && s->find.on) break;
        rs_tick(p);
        if (p->state == DX_DATA && !p->in_reneg && !(s && s->sane_on)) up_watch(p);
        break;
    default: break;
    }
}
