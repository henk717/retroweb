/* The link supervisor's rules for V.34 (0.9.0, #23 stage 3, #26): see
 * sup34.c. Called by the engine (v34dx.c); each decision is a note in
 * v34dx_t.note (supnote.h), the rule and the rung it took. */
#ifndef V90D_MODEM_SUP34_H
#define V90D_MODEM_SUP34_H
#include "v34dx.h"
#include "v34srch.h"
#include "sup.h"
#include "suptrn.h"

/* a data-mode symbol's event from the watches (V34UP_*); inrow: the error
 * watch's bad symbols in a row before it */
void sup34_rules(v34dx_t *p, int ev, int32_t inrow);
/* the same, at the cost of a test where nothing is to be judged: no event,
 * no host's slip report waiting, no drop of ours to raise back from, no
 * training watch on (suptrn.h) */
static inline void sup34_data(v34dx_t *p, int ev, int32_t inrow)
{
    if (ev != V34UP_NONE || p->slip_on || (p->up_flags & DX_UP_DROPPED) || (p->noisy_fl & SUP_NF_ON))
        sup34_rules(p, ev, inrow);
}
/* a renegotiation's MP, our receive ceiling (the end of our TRN) */
void sup34_reneg_limits(v34dx_t *p);
/* the far end's S in data mode */
void sup34_far_reneg(v34dx_t *p);
/* (0.9.0, #30) a start-up's Phase 4 measured (snr_db10), with cfg.noisy_rt:
 * the training watch's (suptrn.h) */
void sup34_trained(v34dx_t *p);

/* The echo search (on unless V90M_OPT_NO_ECHO_SEARCH; sup34.c), where
 * p->cfg.srch is set; the engine calls each only then. At v34dx_init */
void sup34_search_init(v34dx_t *p);

/* What the search does on every sample and data symbol while it is not
 * searching is inline below; the rest is sup34.c's (0.9.0, #32: with it
 * on, V.34 data mode within 1 % of its cost without it). In good data it
 * keeps no history to search (quiet, from SUP34_QUIET_AFTER good symbols in
 * a row on): the first symbol that is not good begins it again
 * (hist_from), and a search begun before it holds all its first block reads
 * makes do (sup34.c's find_begin). Its constants: */
#define SUP34_FIND_FROM  160    /* symbols over the limit in a row: the search begins */
#define SUP34_GAP_MIN    40     /* received samples at 0 in a row: a slot the host filled */
#define SUP34_KEEP_EVERY 1024   /* symbols of good data between copies of the receiver */
#define SUP34_PH_OFF     81     /* ph_n -SUP34_PH_OFF: no carrier phase looked for */
#define SUP34_QUIET_AFTER 320   /* symbols of good data in a row (100 ms at 3200 baud): no history */
/* (sup34.c's, for the inline functions only) */
int  sup34__search_put(v34dx_t *p, int16_t rxs, int16_t x1, int16_t x);
int  sup34__search_busy(v34dx_t *p);
int  sup34__search_symbol(v34dx_t *p, int was_ready, int ev);
void sup34__search_keep(v34dx_t *p);

/* no line gives samples at exactly 0 for long: a run of them, a slot the
 * host filled (gap_len, ended at gap_t); sup34__gap_edge where a run goes
 * on or ends */
void sup34__gap_edge(v34dx_t *p, int16_t rxs);
static inline void sup34__gap(v34dx_t *p, int16_t rxs)
{
    if (rxs == 0 || p->cfg.srch->gap_run) sup34__gap_edge(p, rxs);
}
/* each sample once the receiver has had it, from Phase 4 on: rxs what came
 * in, x1 after the near canceller, x after both (x1 == x without the far
 * one). Inline where it is not searching: the samples at 0, and unless
 * quiet the history it would search (ecfind_keep: what the canceller it
 * searches for took out, the far one's or the near one's, and that plus
 * what is left); searching, or in a renegotiation of its own, sup34.c's.
 * Quiet is set only in data mode with no search and no renegotiation of its
 * own, and find_begin clears it before either. 1: the engine failed or
 * retrains */
static inline int sup34_search_sample(v34dx_t *p, int16_t rxs, int16_t x1, int16_t x)
{
    v34srch_t *s = p->cfg.srch;
    int32_t e, y;
    if (s->quiet) { sup34__gap(p, rxs); return 0; }
    if (p->state < DX_P4_TRN) return 0;
    if (s->find.on) return sup34__search_put(p, rxs, x1, x);
    if (s->find_far) { e = x1 - x; y = x1; }
    else { e = rxs - x1; y = x + e; }
    ecfind_keep(&s->find, e, y);
    sup34__gap(p, rxs);
    return s->find_rn ? sup34__search_busy(p) : 0;
}
/* the receiver coasts: the data symbol is v34up_data_coast's */
static inline int sup34_coast(const v34dx_t *p) { return p->cfg.srch->coast; }
/* a symbol of good data with nothing searched: the carrier's frequency
 * averaged (for qamrx_keep) and, every SUP34_KEEP_EVERY of them, a copy of
 * the receiver (sup34__search_keep) */
static inline void sup34__keep(v34dx_t *p)
{
    v34srch_t *s = p->cfg.srch;
    const qamrx_t *r = &p->up.rx;
    s->favg = s->favg ? s->favg + r->freq - s->favg / 4096 : (int64_t)r->freq * 4096;
    if (++s->keep_n >= SUP34_KEEP_EVERY) sup34__search_keep(p);
}
/* After a data symbol: one of good data with nothing searched kept
 * (sup34__keep), and with calm_on (nothing to put back or check)
 * SUP34_QUIET_AFTER in a row quiet; any other ends quiet, the history
 * beginning again here */
static inline void sup34__steady(v34dx_t *p, int calm_on)
{
    v34srch_t *s = p->cfg.srch;
    if (p->up.rx_ready && !p->in_reneg && p->up.q_bad == 0 && !s->find.on && !s->coast) {
        sup34__keep(p);
        if (!calm_on) s->calm = 0;
        else if (!s->quiet && ++s->calm >= SUP34_QUIET_AFTER) s->quiet = 1;
    } else {
        s->calm = 0;
        if (s->quiet) { s->quiet = 0; s->hist_from = s->find.pos; }
    }
}
/* each data symbol after the receiver's (was_ready: rx_ready before it),
 * before sup34_data: the event, which a resumed receiver may clear. Inline
 * where there is nothing to begin, put back or check (sup34__search_symbol
 * does those). Quiet, nothing searches, coasts, is put back or checked
 * (find_begin, which all of those follow, ends it): another good symbol is
 * only kept */
static inline int sup34_search_symbol(v34dx_t *p, int was_ready, int ev)
{
    v34srch_t *s = p->cfg.srch;
    if (s->quiet && was_ready && p->up.rx_ready && !p->in_reneg && p->up.q_bad == 0) { sup34__keep(p); return ev; }
    if (s->resume || s->ph_n != -SUP34_PH_OFF || s->sane_on || p->up.q_bad == SUP34_FIND_FROM)
        return sup34__search_symbol(p, was_ready, ev);
    sup34__steady(p, 1);
    if (!was_ready && p->up.rx_ready && ev == V34UP_B1_BAD) ev = V34UP_NONE;     /* (resumed) */
    return ev;
}
/* B1 next (rx_begin_data); data mode again after Phase 4 or a
 * renegotiation; the far end's S heard; our cleardown */
void sup34_search_begin(v34dx_t *p);
void sup34_search_data(v34dx_t *p);
void sup34_search_far_s(v34dx_t *p);
void sup34_search_stop(v34dx_t *p);
/* 1: an S heard during a renegotiation of the search's own comes too late
 * to answer it: the far end did not hear ours and has begun its own */
int  sup34_search_late_s(const v34dx_t *p);
/* the supervisor's measurements of a V.34 call (after sup_from_v34up):
 * with the search, its rungs (coast, repair) and its evidence (an echo
 * moved, a transmit slip, within a second) */
void sup34_measure(sup_meas_t *m, const v34dx_t *p);

#endif
