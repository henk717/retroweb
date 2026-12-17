/* What the V.90 digital modem's engine (p34d.c) carries out for the rules
 * the supervisor holds for its upstream (sup90d.c, 0.9.0 #27). Internal. */
#ifndef V90D_MODEM_P34DI_H
#define V90D_MODEM_P34DI_H
#include "p34d.h"

#define MS(ms) ((int32_t)(ms) * 8)
/* is the line still good enough for the upstream rate? (v34up.h: TRN2d's
 * rule, the slack, the watches) */
#define Q_MARGIN_DB10  30       /* wrong decisions hide noise: allow for it in the new rate */
/* p34d_t.rxmode */
enum { RX_IDLE, RX_KNOWN, RX_SEQ, RX_HOLD, RX_SRES, RX_DATA };

/* a retrain (ours: WHY_* of the cause, 0 the caller's); the end of the
 * call (P34_ERR_*); our Rd, a renegotiation of ours at mp.max_rate (9.6.1) */
void p34d__retrain(p34d_t *p, int ours);
void p34d__fail(p34d_t *p, int err);
void p34d__start_rd(p34d_t *p);

#endif
