/* The link supervisor's rules for V.34 (0.9.0, #23 stage 3, #26): see
 * sup34.c. Called by the engine (v34dx.c); each decision is a note in
 * v34dx_t.note (supnote.h), the rule and the rung it took. */
#ifndef V90D_MODEM_SUP34_H
#define V90D_MODEM_SUP34_H
#include "v34dx.h"
#include "v34srch.h"
#include "sup.h"

/* a data-mode symbol's event from the watches (V34UP_*); inrow: the error
 * watch's bad symbols in a row before it */
void sup34_rules(v34dx_t *p, int ev, int32_t inrow);
/* the same, at the cost of a test where nothing is to be judged: no event,
 * no host's slip report waiting, no drop of ours to raise back from */
static inline void sup34_data(v34dx_t *p, int ev, int32_t inrow)
{
    if (ev != V34UP_NONE || (p->up_spare & DX_SLIP_ON) || (p->up_flags & DX_UP_DROPPED)) sup34_rules(p, ev, inrow);
}
/* a renegotiation's MP, our receive ceiling (the end of our TRN) */
void sup34_reneg_limits(v34dx_t *p);
/* the far end's S in data mode */
void sup34_far_reneg(v34dx_t *p);

/* The echo search (V90M_OPT_ECHO_SEARCH, sup34.c), where p->cfg.srch is
 * set; the engine calls each only then. At v34dx_init */
void sup34_search_init(v34dx_t *p);
/* each sample once the receiver has had it, from Phase 4 on: rxs what came
 * in, x1 after the near canceller, x after both (x1 == x without the far
 * one) */
void sup34_search_sample(v34dx_t *p, int16_t rxs, int16_t x1, int16_t x);
/* the receiver coasts: the data symbol is v34up_data_coast's */
static inline int sup34_coast(const v34dx_t *p) { return p->cfg.srch->coast; }
/* each data symbol after the receiver's (was_ready: rx_ready before it),
 * before sup34_data: the event, which a resumed receiver may clear */
int sup34_search_symbol(v34dx_t *p, int was_ready, int ev);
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
