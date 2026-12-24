/* The link supervisor's rules for HST (0.9.0, #23 stage 6, #51): our
 * level, our forward channel's ceiling, and, holding the back channel (we
 * receive the forward one), when to ask the holder for a rate change or a
 * retrain, or give up. Until stage 6 they were the answering engine's own
 * (ans_hst.c); they are the supervisor's now, unchanged. HST was never in
 * the supervisor's shadow (its measurements cost 0.37 % of its data mode,
 * api/v90modem.c sup_measured), so no shadow record changes either.
 *
 *  - level: 6 dB under the configured one (half its RMS), the configured
 *    one with V90M_OPT_HST_FULL_LEVEL (hst-facts `Level`); with
 *    V90M_OPT_HST_ADAPT (and not _FULL_LEVEL), from 6 dB under, 3 to 9 dB
 *    under in 3 dB steps, holding forward, by the share of our LTs sent
 *    again (suphst_lvl, hst.h HST_LV_*: new in #51);
 *  - forward ceiling: 9600 (HST_FWD_MAX_CODE), 14400 with
 *    V90M_OPT_HST_FWD_FULL ([REC] 2026-12-05..08); with
 *    V90M_OPT_HST_ADAPT (and not _FWD_FULL), from 9600 lifted to 14400 and
 *    put back by the share of our LTs sent again (suphst_fwd, hst.h
 *    HST_AD_*: new in #51, not a rule moved);
 *  - holding back (hst.h HST_UP_MS ...; spec "Rate changes", decision 15;
 *    Task 22b, Task 23): every HST_UP_MS the next agreed rate up to max_up
 *    (0x3R) when the forward receiver was "good" (hst_frx_mse under
 *    hst_good_mse of that rate) HST_UP_PCT % of the time, never within
 *    HST_UP_MS of a downshift; one agreed rate lower (0x2R) on
 *    HST_DOWN_ERRS frame errors within HST_DOWN_MS of the first, or
 *    HST_RC_FAILS failed retrains within HST_DOWN_MS of the first (a
 *    failed one is tried again at the same rate), at the lowest the end;
 *    the receiver out of data by itself, the carrier there: a retrain at
 *    the rate in force (a failed one within HST_RC_HOLD_MS of a retrain's
 *    data), the HST_CY_N-th within HST_CY_MS one agreed rate lower, at the
 *    lowest the end. */
#include "suphst.h"
#include "callev.h"

#define MS(ms) ((int32_t)(ms) * 8)

int suphst_level(int level, int full)
{
    return full ? level : level / 2;
}

uint8_t suphst_fwd_cap(int full)
{
    return (uint8_t)(full ? 6 : HST_FWD_MAX_CODE);
}

/* the agreed rate next below r; 0 none (the next above: suphst_code_up) */
static int code_below(const hst_t *h, int r)
{
    int c;
    for (c = r - 1; c >= 2; c--) if (h->link.agreed_rates & (1u << c)) return c;
    return 0;
}

void suphst_start(hst_t *h)
{
    h->fe_t = h->fl_t = h->cy_t = -1;
    h->since_down = MS(HST_UP_MS);
    h->ad_t = -1; h->ad_hold = 0; h->ad_hold_len = MS(HST_AD_HOLD_MS);
    h->lv_db = HST_LV_START_DB; h->lv_dir = 1; h->lv_moved = 0; h->lv_prev = -1; h->lv_t = -1;
    h->lv_len = MS(HST_LV_MS);
}

void suphst_role(hst_t *h)
{
    h->hold_t = 0;
    h->cy_t = -1; h->cy_n = 0;
    suphst_win_reset(h);
    h->ad_t = h->lv_t = -1;
}

/* a retrain at r failed: again at r, or after HST_RC_FAILS within
 * HST_DOWN_MS of the first one rate lower; at the lowest agreed rate the
 * end (spec "end codes") */
int suphst_failed(hst_t *h, int r)
{
    int lower;
    h->hold_t = 0;
    if (h->fl_t < 0) { h->fl_t = 0; h->fl_n = 0; }
    if (++h->fl_n < HST_RC_FAILS) return SUPHST_ASK(0x20 | r, WHY_OURS);
    lower = code_below(h, r);
    if (!lower) return SUPHST_END;
    h->fl_t = -1;
    h->cy_t = -1;
    h->since_down = 0;
    return SUPHST_ASK(0x20 | lower, WHY_OURS);
}

/* the receiver out of data mode by itself, the carrier there, no retrain
 * on probation: a retrain at the rate in force, but the HST_CY_N-th within
 * HST_CY_MS one agreed rate lower, or at the lowest the end (hst.h; the
 * Task 22b review's M2) */
static int unlock_cycle(hst_t *h)
{
    int lower;
    if (h->cy_t < 0) { h->cy_t = 0; h->cy_n = 0; }
    if (++h->cy_n < HST_CY_N) return SUPHST_ASK(0x20 | h->code, WHY_RX_LOST);
    h->cy_t = -1;
    lower = code_below(h, h->code);
    if (!lower) return SUPHST_END;
    h->fl_t = -1;
    h->since_down = 0;
    return SUPHST_ASK(0x20 | lower, WHY_RX_LOST);
}

/* suphst_back's, the receiver out of data by itself: a retrain at the
 * rate in force (unlock_cycle); within HST_RC_HOLD_MS of a retrain's data,
 * that retrain failed */
int suphst_unlocked(hst_t *h)
{
    if (h->hold_t > 0) return suphst_failed(h, h->code);
    return unlock_cycle(h);     /* suphst_failed has bounded fl_n and fl_t already (audit 2 HST-B5) */
}

/* suphst_back's, HST_DOWN_ERRS frame errors in the window: one agreed rate
 * lower; 0 at the lowest (the window closed all the same) */
int suphst_errors(hst_t *h)
{
    int lower;
    h->fe_t = -1;
    lower = code_below(h, h->code);
    if (!lower) return 0;
    h->since_down = 0;
    h->cy_t = -1;
    return SUPHST_ASK(0x20 | lower, WHY_RX_ERRORS);
}

/* suphst_back's, the upshift's window over: up one agreed rate when the
 * receiver was good for HST_UP_PCT % of it and no downshift came for as
 * long; else a new window */
int suphst_up(hst_t *h)
{
    int nxt = suphst_code_up(h);
    if (nxt && h->since_down >= MS(HST_UP_MS) && h->up_good * 100 >= h->up_all * HST_UP_PCT)
        return SUPHST_ASK(0x30 | nxt, WHY_OURS);
    h->up_t = h->up_all = h->up_good = 0;
    return 0;
}

/* holding forward, our ceiling (hst.h HST_AD_*): the window afresh from
 * the endpoint's counts now */
static void fwd_win(hst_t *h)
{
    h->ad_t = 0;
    h->ad_lt = (uint32_t)h->link.tx_lt;
    h->ad_retx = (uint32_t)h->link.tx_retx;
    h->ad_epoch = h->link.epoch;
}

int suphst_fwd(hst_t *h)
{
    int above = h->code > HST_FWD_MAX_CODE;
    uint32_t lt, again;                   /* LTs sent in the window (new and again); again */
    if (h->ad_hold > 0) h->ad_hold--;
    if (h->ad_t < 0 || h->ad_epoch != h->link.epoch) { fwd_win(h); return 0; }
    if (++h->ad_t < MS(above ? HST_AD_FALL_MS : HST_AD_LIFT_MS)) return 0;
    again = (uint32_t)h->link.tx_retx - h->ad_retx;
    lt = (uint32_t)h->link.tx_lt - h->ad_lt + again;     /* a stalled link judged by its resends */
    if (lt < (uint32_t)(above ? HST_AD_FALL_LTS : HST_AD_LIFT_LTS)) return 0;   /* on until enough */
    fwd_win(h);
    if (above) {
        if (again * 100u >= lt * HST_AD_FALL_PCT) {
            h->link.cap_fwd_code = HST_FWD_MAX_CODE;
            h->ad_hold = h->ad_hold_len;
            h->ad_hold_len = h->ad_hold_len > MS(HST_AD_HOLD_MAX_MS) / 2 ? MS(HST_AD_HOLD_MAX_MS)
                                                                          : 2 * h->ad_hold_len;
            return SUPHST_FALL;
        }
        if (again * 100u < lt * HST_AD_LIFT_PCT)
            h->ad_hold_len = h->ad_hold_len / 2 < MS(HST_AD_HOLD_MS) ? MS(HST_AD_HOLD_MS) : h->ad_hold_len / 2;
        return 0;
    }
    if (h->link.cap_fwd_code > HST_FWD_MAX_CODE || h->ad_hold > 0) return 0;
    if (again * 100u >= lt * HST_AD_LIFT_PCT) return 0;
    h->link.cap_fwd_code = 6;
    return SUPHST_LIFT;
}

void suphst_same(hst_t *h)
{
    /* before the pump's epoch++: a window running at this epoch is at the next */
    if (h->ad_t >= 0 && h->ad_epoch == h->link.epoch) h->ad_epoch++;
    if (h->lv_t >= 0 && h->lv_epoch == h->link.epoch) h->lv_epoch++;
}

int suphst_level_db(int level, int db)
{
    /* 6 dB under exactly as suphst_level (half), 3 and 9 within 0.02 dB */
    switch (db) {
    case 3:  return (int)((int32_t)level * 181 / 256);
    case 6:  return level / 2;
    case 9:  return (int)((int32_t)level * 91 / 256);
    default: return level;
    }
}

int suphst_lvl(hst_t *h)
{
    uint32_t lt, again, pm;
    if (h->lv_t < 0 || h->lv_epoch != h->link.epoch) {
        h->lv_t = 0;
        h->lv_lt = (uint32_t)h->link.tx_lt;
        h->lv_retx = (uint32_t)h->link.tx_retx;
        h->lv_epoch = h->link.epoch;
        return 0;
    }
    if (++h->lv_t < h->lv_len) return 0;
    again = (uint32_t)h->link.tx_retx - h->lv_retx;
    lt = (uint32_t)h->link.tx_lt - h->lv_lt + again;                 /* sent, new and again */
    if (lt < HST_LV_LTS) return 0;                                    /* on until enough */
    pm = again * 1000u / lt;
    h->lv_t = -1;                                                     /* a new window */
    if (pm < HST_LV_BAD_PM) { h->lv_prev = (int32_t)pm; h->lv_moved = 0; h->lv_len = MS(HST_LV_MS); return 0; }
    if (h->lv_moved && h->lv_prev >= 0)                              /* the last step: helped, or wait longer */
        h->lv_len = (int32_t)pm < h->lv_prev ? MS(HST_LV_MS)
                  : h->lv_len > MS(HST_LV_MAX_MS) / 2 ? MS(HST_LV_MAX_MS) : 2 * h->lv_len;
    if (h->lv_moved && h->lv_prev >= 0 && (int32_t)pm > h->lv_prev) h->lv_dir = -h->lv_dir;   /* worse: back */
    else if (h->lv_db + h->lv_dir * HST_LV_STEP_DB > HST_LV_MAX_DB || h->lv_db + h->lv_dir * HST_LV_STEP_DB < HST_LV_MIN_DB)
        h->lv_dir = -h->lv_dir;                                       /* a bound: the other way */
    h->lv_db += h->lv_dir * HST_LV_STEP_DB;
    h->lv_prev = (int32_t)pm;
    h->lv_moved = 1;
    return h->lv_dir > 0 ? SUPHST_QUIETER : SUPHST_LOUDER;
}
