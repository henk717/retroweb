/* The link supervisor's rules for the V.90 / V.92 analogue modem's PCM
 * downstream (0.9.0, #23 stage 4, #27). Until 0.8.0 they were the engine's
 * own watch (v90a_watch.c, 0.8.0's E2 and E3); the engine now measures, once
 * a data frame, the receiver's error against the noise CP was designed for
 * (sup90a_frame's e and d), and the rules below, unchanged, decide. Each
 * decision is a note (supnote.h, v90a_t.note) that the API records as the
 * supervisor's (shadow 0). The engine carries them out: a retrain (rt_due), a
 * renegotiation for a new CP (v90a__renegotiate), the cleardown; and the
 * timing loop held while the receiver is lost (v90arx_timing_hold).
 *
 * The watch's thresholds are margins: m, the noise CP was designed for
 * against the error, m = 10 log10(2 d / e) dB, is sup_from_v90a's
 * margin_db10 (the measurements every 10 ms) at the frame. Each rule below
 * is the exact integer comparison the watch made, so that every decision
 * is what it was. See sup90.h. */
#include "sup90.h"
#include "v90a_priv.h"

/* the margin rules (m as above; d > 0) */
#define DEGRADED(e, d)  ((e) > 2 * (d))         /* m < 0 dB: the error 3 dB over the design */
#define COLLAPSED(e, d) ((e) > 16 * (d))        /* m < -9 dB: 12 dB over, decisions on nothing */
#define RECOVERED(e, d) ((e) <= 2 * (d))        /* m >= 0 dB again (the timing loop goes on) */
#define GOOD(e, d)      (4 * (e) < (d))         /* m > +9 dB: 6 dB under the design */
/* the level (the equaliser's input power against data mode's start) moved
 * by 3 dB either way: the DIL's levels no longer hold */
#define LEVEL_MOVED(p, ref) ((p) > 2 * (ref) || 2 * (p) < (ref))
/* ... for so many data frames in a row (1333 a second) */
#define DEG_FRAMES   1333           /* 1 s degraded: act */
#define COL_FRAMES   333            /* 250 ms collapsed (the receiver lost): retrain */
#define UP_FRAMES    6667           /* 5 s good, after a renegotiation down: back up */

void sup90a_frame(v90a_t *a, uint64_t e, uint64_t d)
{
    uint64_t p = (uint64_t)a->rx.pq;
    a->deg_frames = DEGRADED(e, d) ? a->deg_frames + 1 : 0;
    a->good_frames = GOOD(e, d) ? a->good_frames + 1 : 0;
    /* collapsed: decisions on nothing. Our V.92 transmitter runs on the
     * clock of this receiver's timing loop, which now follows noise: it
     * stands until the retrain, so that the PCM upstream stays whole
     * meanwhile */
    if (COLLAPSED(e, d)) {
        if (a->col_frames++ == 0 && a->pcm) { v90arx_timing_hold(&a->rx, 1); a->col_hold = 1; }
    } else {
        a->col_frames = 0;
        /* the loop goes on once the error is back within twice the design's:
         * a receiver that only half recovers (its estimate regrown from
         * nothing, cpu 2) moved the clock some 25 ppm in 150 ms, and the
         * cleardown that followed went out where the digital modem did not
         * listen */
        if (a->col_hold && RECOVERED(e, d)) { a->col_hold = 0; v90arx_timing_hold(&a->rx, 0); }
    }
    if (a->deg_frames >= DEG_FRAMES || a->col_frames >= COL_FRAMES) {
        int moved = LEVEL_MOVED(p, a->mse_ref);
        int rule = a->col_frames ? SUPR_V90A_COLLAPSE : moved ? SUPR_V90A_LEVEL : SUPR_V90A_REGRACE;
        a->deg_frames = 0;
        a->auto_down = 1;
        if (a->col_frames && !moved && a->since_auto >= AUTO_GRACE && a->cfg.click_reneg) {
            /* (0.9.0, #29) lost, the level as it was and no renegotiation
             * for the line lately: a click whose wrong decisions keep
             * feeding back. A renegotiation at the same rates, the receiver
             * hunting the digital modem's Rd to fill its feedback with it
             * (v90arx_hunt); none found, the retrain (sup90a_click_lost) */
            supnote(&a->note, rule, SUPA_RENEG_SAME, CEV_OF(WHY_RX_ERRORS), 0);
            (void)v90a__renegotiate(a, 4);
            a->col_frames = 0;              /* (counted again once the hunt is over: sup90a_click_frame) */
            v90arx_hunt(&a->rx, 1, (int)(a->m_b1d % 6), &a->rx_hunt);
        } else if (moved || a->col_frames || a->since_auto < AUTO_GRACE) {
            if (a->rt_recent < V90A_MAX_RETRAINS) { supnote(&a->note, rule, SUPA_RETRAIN, CEV_OF(WHY_RX_ERRORS), 0); a->rt_due = 1; }
            else {
                supnote(&a->note, SUPR_V90A_SPENT, SUPA_GIVE_UP, CEV_OF(WHY_RX_ERRORS), 0);
                a->clear_err = V90A_ERR_RETRAINS; (void)v90a_cleardown(a);
            }
        } else {
            supnote(&a->note, SUPR_V90A_NOISE, SUPA_RATE_DOWN, CEV_OF(WHY_RX_ERRORS), 0);
            (void)v90a__renegotiate(a, 2);                          /* only the noise rose: CP for it */
        }
    } else if (a->good_frames >= UP_FRAMES && a->auto_down && a->since_auto >= AUTO_GRACE && a->down_rate < a->best_rate
               && (a->cfg.max_rx_bps <= 0 || a->down_rate < a->cfg.max_rx_bps)) {
        /* what brought the rate down has gone again: once more, up */
        if (v90a__renegotiate(a, 3) == 0) { a->auto_down = 0; supnote(&a->note, SUPR_V90A_UP, SUPA_RATE_UP, CEV_RATE_UP, 0); }
    }
}

void sup90a_click_lost(v90a_t *a)
{
    v90arx_hunt(&a->rx, 0, 0, NULL);
    if (a->rt_recent < V90A_MAX_RETRAINS) { supnote(&a->note, SUPR_V90A_COLLAPSE, SUPA_RETRAIN, CEV_OF(WHY_RX_ERRORS), 0); a->rt_due = 1; }
    else {
        supnote(&a->note, SUPR_V90A_SPENT, SUPA_GIVE_UP, CEV_OF(WHY_RX_ERRORS), 0);
        a->clear_err = V90A_ERR_RETRAINS; (void)v90a_cleardown(a);
    }
}

void sup90a_click_frame(v90a_t *a, uint64_t e, uint64_t d)
{
    if (COLLAPSED(e, d)) {
        if (a->col_frames++ == 0 && a->pcm) { v90arx_timing_hold(&a->rx, 1); a->col_hold = 1; }
        if (a->col_frames == COL_FRAMES) sup90a_click_lost(a);       /* (once: the retrain begins at the tick's end) */
    } else {
        a->col_frames = 0;
        if (a->col_hold && RECOVERED(e, d)) { a->col_hold = 0; v90arx_timing_hold(&a->rx, 0); }
    }
}
