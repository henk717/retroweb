/* The link supervisor's rules for V.32bis and V.32terbo (0.9.0, #23 stage
 * 5, #28): see sup32.c. Asked by the engine (v32_rn.c's v32rn_watch) every
 * 10 ms of data mode, unless a host's own policy is set (v32_set_policy);
 * the engine writes each decision's note (v32_t.note, supnote.h). The
 * rules' state is v32_t.pol (v32pol_t, v32.h). */
#ifndef V90D_MODEM_SUP32_H
#define V90D_MODEM_SUP32_H
#include "../v32/v32.h"

/* the state afresh: at the engine's start (v32rn_init) */
void    sup32_init(v32pol_t *p);
/* the decision on one 10 ms measurement (v32_meas): what the engine does */
v32_act sup32_rules(v32pol_t *p, const v32_meas *x);

#endif
