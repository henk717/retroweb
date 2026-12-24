/* The link supervisor's rules for HST (0.9.0, #23 stage 6, #51): see
 * suphst.c. Asked by the answering engine (ans_hst.c): the level and the
 * forward channel's ceiling at the start of a call, and, holding the back
 * channel (we receive the forward one), every sample of a connected call
 * with no change pending. The engine keeps the mechanics (the requests,
 * the far end's changes, the reversals, the watchdogs) and writes each
 * decision's note (hst_t.note, supnote.h). The rules' state is in hst_t
 * (hst.h: since_down, up_*, fe_*, fl_*, cy_*, hold_t). */
#ifndef V90D_MODEM_SUPHST_H
#define V90D_MODEM_SUPHST_H
#include <stdint.h>
#include "hst.h"

/* a decision: 0 nothing; SUPHST_END the call ends (ANS_END_RETRAIN_FAILED);
 * else a request, SUPHST_ORDER(d) its 0x2R or 0x3R and SUPHST_WHY(d) why
 * (WHY_* of callev.h) */
#define SUPHST_END        (-1)
#define SUPHST_ASK(order, why) ((int)(order) | ((int)(why) << 8))
#define SUPHST_ORDER(d)   ((d) & 0xFF)
#define SUPHST_WHY(d)     ((d) >> 8)

/* our HST level from the configured one (V90M_OPT_HST_FULL_LEVEL: full) */
int     suphst_level(int level, int full);
/* our forward channel's ceiling, a code (V90M_OPT_HST_FWD_FULL: 14400) */
uint8_t suphst_fwd_cap(int full);

/* the rules' state at a call's start in HST (ans_start_hst, _xid) */
void    suphst_start(hst_t *h);
/* samples in ms milliseconds (8000 a second) */
#define SUPHST_MS(ms) ((int32_t)(ms) * 8)

/* the upshift's and the frame errors' windows afresh (a request, a change
 * followed or not made; holding forward, each sample). Inline, as the
 * next one: called each sample, a call would cost more than the rule (cost) */
static inline void suphst_win_reset(hst_t *h)
{
    h->up_t = h->up_all = h->up_good = 0;
    h->fe_t = -1; h->fe_n = 0;
}
/* a switch of role: what either role's rules left is stale */
void    suphst_role(hst_t *h);
/* holding back, each sample, before anything else of the engine's: the
 * windows since the last downshift, the first failed retrain and the
 * first unlock run on */
static inline void suphst_clock(hst_t *h)
{
    if (h->since_down < SUPHST_MS(HST_UP_MS)) h->since_down++;
    if (h->fl_t >= 0 && ++h->fl_t > SUPHST_MS(HST_DOWN_MS)) h->fl_t = -1;
    if (h->cy_t >= 0 && ++h->cy_t > SUPHST_MS(HST_CY_MS)) h->cy_t = -1;
}
/* holding back, a retrain at r failed (given up, untaken, or its data
 * lost on probation) */
int     suphst_failed(hst_t *h, int r);
/* holding back, suphst_back's decisions, out of line (each is rare): the
 * receiver out of data by itself; HST_DOWN_ERRS frame errors in the
 * window (0: no lower rate, the upshift's turn); the upshift's window
 * over */
int     suphst_unlocked(hst_t *h);
int     suphst_errors(hst_t *h);
int     suphst_up(hst_t *h);
/* the agreed rate next above the one in force, up to cap_up_code; 0 none */
static inline int suphst_code_up(const hst_t *h)
{
    int c;
    for (c = h->code + 1; c <= 6 && c <= h->link.cap_up_code; c++) if (h->link.agreed_rates & (1u << c)) return c;
    return 0;
}
/* holding back, each sample with no change pending: st the forward
 * receiver's state (HST_FRX_*), d the endpoint's frame errors since the
 * last sample. Inline, its windows counted here and its decisions out of
 * line: a call each sample cost more than main's +0.1 % allows (cost) */
static inline int suphst_back(hst_t *h, int st, int d)
{
    /* the upshift's window: each ms, good when the receiver is in data
     * under the next rate's threshold (docs/limits.md: read at the rate in
     * force, the receiver's error is the next rate's on the same line) */
    if ((++h->up_t & 7) == 0) {           /* the next rate read only where it is used (cost) */
        int nxt = suphst_code_up(h);
        h->up_all++;
        if (nxt && st == HST_FRX_DATA && hst_frx_mse(&h->frx) < hst_good_mse[nxt]) h->up_good++;
    }
    if (st != HST_FRX_DATA) {
        /* the receiver out of data by itself, the carrier there (a lost
         * lock, a failed training, a dropout over HST_FRX_LOSS_MS with the
         * carrier back): suphst_unlocked. No carrier: the watchdogs
         * (ans_hst.c tick_hst) */
        if (st == HST_FRX_UNLOCKED || st == HST_FRX_TRAINFAIL || (st == HST_FRX_NOCARRIER && hst_frx_carrier(&h->frx)))
            return suphst_unlocked(h);
        return 0;
    }
    if (h->hold_t > 0) h->hold_t--;
    /* frame errors: HST_DOWN_ERRS within HST_DOWN_MS of the first */
    if (h->fe_t >= 0 && ++h->fe_t > SUPHST_MS(HST_DOWN_MS)) h->fe_t = -1;
    if (d > 0) {
        if (h->fe_t < 0) { h->fe_t = 0; h->fe_n = 0; }
        h->fe_n += d;
    }
    if (h->fe_t >= 0 && h->fe_n >= HST_DOWN_ERRS) {
        int r = suphst_errors(h);
        if (r) return r;
    }
    if (h->up_t >= SUPHST_MS(HST_UP_MS)) return suphst_up(h);
    return 0;
}

/* (#51, V90M_OPT_HST_ADAPT) holding forward, each sample with no reversal
 * under way, when hst_t.ad: our ceiling (link.cap_fwd_code) from the
 * endpoint's LT counts (link.tx_lt, tx_retx; hst.h HST_AD_*). 0 nothing;
 * SUPHST_LIFT the ceiling lifted to 14400; SUPHST_FALL put back at 9600 */
#define SUPHST_LIFT 1
#define SUPHST_FALL 2
int     suphst_fwd(hst_t *h);
/* (#66) holding forward, the far end's 0x2R / 0x3R granted and carried out
 * at the code in force (our ceiling under it): the epoch that follows
 * changes nothing on the line, so suphst_fwd's and suphst_lvl's windows go
 * on through it. Before, each began afresh there, and a back holder asking
 * every HST_UP_MS (15 s) kept HST_AD_LIFT_MS (30 s) from ever ending */
void    suphst_same(hst_t *h);

/* (#51, V90M_OPT_HST_ADAPT) our level db dB under the configured level
 * (3, 6 or 9; 6 is suphst_level's) */
int     suphst_level_db(int level, int db);
/* ... holding forward (ans_hst.c level_watch), each sample of a
 * connected call with no change under way, when hst_t.lv: our level
 * from the share of our LTs sent again (hst.h HST_LV_*). 0 nothing;
 * SUPHST_QUIETER or SUPHST_LOUDER hst_t.lv_db moved a step */
#define SUPHST_QUIETER 1
#define SUPHST_LOUDER  2
int     suphst_lvl(hst_t *h);

#endif
