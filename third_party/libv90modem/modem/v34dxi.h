/* What the V.34 engine (v34dx.c) carries out for the rules the supervisor
 * holds for it (sup34.c, 0.9.0 #26). Internal. */
#ifndef V90D_MODEM_V34DXI_H
#define V90D_MODEM_V34DXI_H
#include "v34dx.h"

#define MS(ms) ((int32_t)(ms) * 8)
/* is the line still good enough for the rate? (as p34d; v34up.h) */
#define Q_MARGIN_DB10  30
/* v34dx_t.rxmode */
enum { RX_OFF, RX_WAIT_S, RX_KNOWN, RX_SEQ, RX_HOLD, RX_SRES, RX_DATA };

/* a retrain (ours: WHY_* of the cause, 0 the far end's); the end of the
 * call (DX_ERR_*); our MP's ceilings from line_n (measure: from the
 * receiver's error now, Phase 4); a renegotiation of ours (11.6) */
void v34dx__retrain(v34dx_t *p, int ours);
void v34dx__fail(v34dx_t *p, int err);
void v34dx__set_mp_limits(v34dx_t *p, int measure);
void v34dx__start_reneg_tx(v34dx_t *p);
void v34dx__neg_reset(v34dx_t *p);

#endif
