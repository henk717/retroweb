/* The resync rules shared by V.34's receiver (sup34.c) and the V.90 / V.92
 * digital modem's V.34 upstream (sup90d.c). See resync.h. */
#include "resync.h"

#define MS(ms) ((int32_t)(ms) * 8)

/* The error watch's rules for a resync of ours, as they stand: after data
 * mode came back from a resync of ours, an alarm within RESYNC_MS says
 * it did not help (a relapse); within RESYNC_GAP_MS, RESYNC_RUN times
 * running, alarms that keep coming back. Either is a worse line: 1, the
 * drop. Otherwise (after a start-up, a retrain, a renegotiation for the
 * frames or a far one, or long after a resync) 0: the resync first, what a
 * slip needs (the drop would be read off a slipped decoder). run and byp:
 * flags2's bits for the resync if one begins (byp: the slips' bypasses
 * in a row, below; a resync left quiet for RESYNC_MS starts it afresh;
 * bypl: the same bits as F19 counts them for runs of no slip's, afresh only
 * when the streak of alarms ends) */
static int worse(const resync_t *r, unsigned *run, unsigned *byp, unsigned *bypl, int *relapse)
{
    unsigned f = *r->flags2;
    int entry = (f & RESYNC_ENTRY) != 0;
    int near = entry && (int64_t)r->t < MS(RESYNC_GAP_MS);
    *relapse = entry && (int64_t)r->t < MS(RESYNC_MS);
    *run = near ? ((f >> 2) & 3u) + 1u : 0u;
    if (*run > 3u) *run = 3u;               /* (two bits) */
    *byp = *relapse ? (f >> 4) & 3u : 0u;
    *bypl = near ? (f >> 4) & 3u : 0u;
    return *relapse || *run >= RESYNC_RUN;
}

static int go(resync_t *r, int rule, int cause, unsigned run, unsigned byp)
{
    supnote(r->note, rule, SUPA_RENEG_SAME, cause, 0);
    *r->slip_on = 0;
    *r->flags2 = (uint8_t)((run << 2) | (byp << 4));
    return RESYNC_GO;
}

/* symbols of ms at our receive symbol rate */
static int32_t syms(const resync_t *r, int32_t ms) { return (int32_t)((int64_t)ms * r->sym_rate / 1000); }

/* Where the rules drop, a slip's run gets the resync instead (a bypass):
 * RESYNC_RUN in a row at most (each after a resync that relapsed), and
 * RESYNC_BYP_BURST, one more back every RESYNC_BYP_EVERY_MS (a backstop) */
static int bypass(resync_t *r, unsigned byp)
{
    return byp < RESYNC_RUN && v34up_budget(r->now, r->byp_at, r->byp_used, (uint32_t)MS(RESYNC_BYP_EVERY_MS), RESYNC_BYP_BURST);
}

/* Is the error watch's run (v34up_t.run, its bad symbols) a slip's? A
 * receiver the bearer slipped (160 samples are 68 4/7 symbols at 3429: out
 * of lock, unseen by the frame watch; 0.8.0 F19 review) and one a burst of
 * noise threw off look alike: the same unbroken run, an error 2 to 3 times
 * the limit that stays until a resync (measured: 1 s bursts 15 dB down and
 * 20 ms late packets, both at 31200), so neither the run's length nor its
 * level tells them apart. What does: a late or lost packet is played as
 * fill, so a slip's run begins at a hole in the signal (v34up_t.since_hole,
 * hole_len: the hole's start within RESYNC_HOLE_SLACK after, RESYNC_HOLE_LEAD
 * before, the run's first bad symbol), and a burst's does not, nor one
 * with a hole somewhere inside it (0.8.0 follow-up review: taken for slips
 * on length alone, 1 s bursts every 3 to 5 s were resynced for ever at a
 * rate they garble). Or the host reported a slip that this run followed
 * (slip_on) and it has lasted RESYNC_SLIP_HOST_MS from it. The limit, by
 * design (an owner's decision, 0.8.0 follow-up's default ruling): a burst
 * that a hole of fill happens to open, every 4 to 5 s, is a slip every 4
 * to 5 s as far as anything here can tell, and is resynced at its rate as
 * a slip is, up to the budget (RESYNC_BYP_*: 15 a minute); past the budget,
 * or closer together, it drops */
int resync_slip(const resync_t *r)
{
    int32_t run = r->up->run;
    int32_t lead = run - r->up->since_hole - r->up->hole_len;   /* (its first bad symbol to the hole's start) */
    if (run >= V34UP_BAD_SYMS / 2 && r->up->since_hole < V34UP_NO_HOLE && lead >= -RESYNC_HOLE_SLACK && lead <= RESYNC_HOLE_LEAD) return 1;
    return *r->slip_on && (int32_t)(r->now - r->slip_at) >= 0
        && run >= syms(r, RESYNC_SLIP_HOST_MS)
        && run <= (int32_t)((int64_t)(int32_t)(r->now - r->slip_at) * r->sym_rate / 8000) + RESYNC_HOLE_SLACK;
}

/* The error watch's alarm (V34UP_SLOW, the frames not suspect; inrow: its
 * bad symbols in a row). The resync; where the rules drop, the resync all
 * the same for a slip's run (resync_slip, bypass: the count starts afresh
 * after a resync that held, under a budget in time). A run of no slip's
 * but one unbroken (inrow half the watch's count or more) keeps F19's
 * rule: RESYNC_RUN such resyncs in a streak of alarms, never started afresh
 * within it, then the drop; a line that keeps making long bad runs steps
 * down, and retrains below the lowest rate */
int resync_alarm(resync_t *r, int32_t inrow)
{
    unsigned run, byp, bypl; int relapse;
    int rx = CEV_OF(WHY_RX_ERRORS);
    if (!worse(r, &run, &byp, &bypl, &relapse)) return go(r, SUPR_RESYNC, rx, run, bypl);
    if (resync_slip(r) && bypass(r, byp)) return go(r, SUPR_RESYNC_BYPASS, rx, run, byp + 1);
    if (!resync_slip(r) && inrow >= V34UP_BAD_SYMS / 2 && bypl < RESYNC_RUN)
        return go(r, SUPR_RESYNC_F19, rx, run, bypl + 1);    /* (F19's rule) */
    *r->slip_on = 0;
    return RESYNC_DROP;
}

/* On each data symbol with nothing from the watches: the host's slip
 * report. A run that follows it and lasts RESYNC_SLIP_HOST_MS unbroken
 * (resync_slip) brings, sooner, the resync the alarm would: never after a
 * relapse (the watch's own verdict is due), never a bypass the rules would
 * not give a slip, and RESYNC_HOST_BURST at most, one more back every
 * RESYNC_HOST_EVERY_MS. A report whose run does not come within
 * RESYNC_SLIP_WAIT_MS lapses: a false one costs nothing */
int resync_host(resync_t *r)
{
    int32_t d = (int32_t)(r->now - r->slip_at);
    if (d < 0) return RESYNC_NONE;
    if (resync_slip(r)) {
        unsigned run, byp, bypl; int relapse, w = worse(r, &run, &byp, &bypl, &relapse);
        *r->slip_on = 0;
        if (!relapse && v34up_budget(r->now, r->host_at, r->host_used, (uint32_t)MS(RESYNC_HOST_EVERY_MS), RESYNC_HOST_BURST)) {
            if (!w) return go(r, SUPR_HOST_SLIP, CEV_FRAMES, run, bypl);
            if (bypass(r, byp)) return go(r, SUPR_HOST_SLIP_BYPASS, CEV_FRAMES, run, byp + 1);
        }
        supnote(r->note, SUPR_HOST_SLIP_REFUSED, SUPA_NONE, CEV_FRAMES, 0);
    } else if (d > MS(RESYNC_SLIP_WAIT_MS + RESYNC_SLIP_HOST_MS)) *r->slip_on = 0;
    return RESYNC_NONE;
}
