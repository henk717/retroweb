/* The link supervisor's rules for V.90 and V.92 (0.9.0, #23 stage 4, #27):
 * see sup90d.c and sup90a.c. Called by the engines: the digital modem's (p34d.c) for its
 * V.34 upstream, the analogue modem's (v90a_watch.c) for its PCM
 * downstream. Each decision is a note in the engine's own note (supnote.h),
 * the rule and the rung it took. */
#ifndef V90D_MODEM_SUP90_H
#define V90D_MODEM_SUP90_H
#include <stdint.h>
#include "p34d.h"
#include "v90a.h"
#include "suptrn.h"

/* ---- the digital modem's upstream (p34d) ----
 * a data-mode symbol's event from the watches (V34UP_*); inrow: the error
 * watch's bad symbols in a row before it */
void sup90d_rules(p34d_t *p, int ev, int32_t inrow);
/* the same, at the cost of a test where nothing is to be judged: no event,
 * no host's slip report waiting, no drop of ours to raise back from, no
 * training watch on (suptrn.h) */
static inline void sup90d_data(p34d_t *p, int ev, int32_t inrow)
{
    if (ev != V34UP_NONE || p->slip_on || (p->up_flags & P34_UP_DROPPED) || (p->noisy_fl & SUP_NF_ON)) sup90d_rules(p, ev, inrow);
}
/* a renegotiation's MP, our upstream ceiling (the end of our TRN2d) */
void sup90d_reneg_limit(p34d_t *p);
/* the caller's S in data mode */
void sup90d_far_reneg(p34d_t *p);
/* (0.9.0, #30) the start-up's TRN2d measured (snr_db10), with cfg.noisy_rt:
 * the training watch's (suptrn.h) */
void sup90d_trained(p34d_t *p);

/* ---- the analogue modem's downstream (v90a) ----
 * once a data frame in data mode, not one held for a bearer's fill: e the
 * receiver's error summed over the six intervals, d the noise CP was
 * designed for over them (d > 0) */
void sup90a_frame(v90a_t *a, uint64_t e, uint64_t d);
/* (0.9.0, #29) the click renegotiation, once a data frame from TRN2d on
 * (its hunt over): the collapse rule as in data mode */
void sup90a_click_frame(v90a_t *a, uint64_t e, uint64_t d);
/* ... failed (its hunt found no Rd in T_HUNT_MS, or the receiver lost again
 * for 250 ms): the retrain after all, as the collapse would have had it, or,
 * the retrains spent, the cleardown */
void sup90a_click_lost(v90a_t *a);

#endif
