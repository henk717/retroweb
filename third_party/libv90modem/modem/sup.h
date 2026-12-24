/* The link supervisor's measurements (issue #23, stage 1): every 10 ms
 * while connected, what the receiver of the modulation in force says of
 * the line, in one form for every pump (sup_meas_t). A decision record
 * carries a copy of the last tick's. Stage 2 (#25) adds the policy, in
 * shadow: what it would have done, recorded, nothing done (below). Nothing
 * here changes what the modem does. One per modem (struct v90m). */
#ifndef V90D_MODEM_SUP_H
#define V90D_MODEM_SUP_H
#include <stdint.h>
#include "v34up.h"
#include "v90a.h"
#include "../v32/v32.h"
#include "supnote.h"
#include "../vfc/vfc.h"
#include "../v92/v92_p34d.h"

#define SUP_NA         (-32768)     /* a figure the pump in force does not measure */
#define SUP_NONE_MS    0xFFFFu      /* since_hole_ms, hole_ms: none */
#define SUP_TICK       80           /* samples: at most one measurement each 10 ms (at the end
                                       of the host's block that passes it: v90m_process_*) */
#define SUP_HIST       50           /* the average kept for the step, one each 20 ms: 1 s */
#define SUP_HIST_SAMPLES 160
#define SUP_BEST_MS    20000u       /* the call's best counts from this far into each data mode
                                       (a start-up's equaliser and canceller still settling) */
#define SUP_LEVEL_MS   1000u        /* ... the data mode's own level, taken this far into it */
#define SUP_STEP_DB10  60           /* the average fallen this far within a second: a step */
#define SUP_LEVEL_DB10 30           /* the level moved this far from the data mode's own */
#define SUP_BELOW_DB10 60           /* the long-run watch: this far under the call's best */
#define SUP_MARGIN_DB10 30          /* wrong decisions hide noise (v34dx's Q_MARGIN_DB10): fit */

enum { SUP_PH_NONE = 0, SUP_PH_DATA, SUP_PH_RENEG, SUP_PH_RETRAIN };

/* the rungs a pump can carry out, cheapest first (sup_meas_t.rungs) */
#define SUP_RUNG_COAST      0x01u
#define SUP_RUNG_REPAIR     0x02u   /* in place: stage 3 */
#define SUP_RUNG_RENEG_SAME 0x04u
#define SUP_RUNG_RATE_DOWN  0x08u
#define SUP_RUNG_RETRAIN    0x10u
#define SUP_RUNG_RATE_UP    0x20u
#define SUP_RUNG_GIVE_UP    0x40u

/* evidence (sup_meas_t.evid; V90M_EVID_* are the same bits) */
#define SUP_EV_STEP       0x0001u   /* the average fell SUP_STEP_DB10 or more within a second */
#define SUP_EV_LEVEL      0x0002u   /* the level moved SUP_LEVEL_DB10 from the data mode's own */
#define SUP_EV_COLLAPSE   0x0004u   /* the error 12 dB or more over the rate's limit */
#define SUP_EV_DEAD       0x0008u   /* the error over -9 dB: nothing is being received */
#define SUP_EV_LOST       0x0010u   /* the signal 12 dB or more under its nominal */
#define SUP_EV_HOLE       0x0020u   /* the signal was gone (a bearer's fill) within a second */
#define SUP_EV_HOST_GAP   0x0040u   /* the host reported fill (v90m_line_gap) within a second */
#define SUP_EV_HOST_SLIP  0x0080u   /* ... a slip or a hint (v90m_line_slip, _hint) */
#define SUP_EV_FRAMES     0x0100u   /* the decoder's frame watch suspects a slip */
#define SUP_EV_B1_BAD     0x0200u   /* a B1 undecodable (decision records only) */
/* The echo search (ecfind) and the transmit-slip inference of Will
 * Sowerbutts's voip-fixes (690d636, 9e5b9f6), V.34's from stage 3 (#26,
 * unless V90M_OPT_NO_ECHO_SEARCH): sup34_measure sets these two and echo_move for a
 * second after the search moved a canceller or read a transmit slip. Only
 * V.34 has them, whose rules are the supervisor's own (sup34.c), so the
 * shadow policy (sup_policy in sup.c) reads neither; the decision records
 * carry them. */
#define SUP_EV_TX_SLIP    0x0400u
#define SUP_EV_ECHO_MOVED 0x0800u

typedef struct {
    uint32_t ms;            /* data mode this call, ms (it stands still outside data mode) */
    uint8_t  phase;         /* SUP_PH_* */
    uint8_t  rungs;         /* SUP_RUNG_* the pump in force has */
    uint16_t evid;          /* SUP_EV_* */
    int16_t  snr_db10;      /* the receiver's error now */
    int16_t  avg_db10;      /* ... its mean: each pump's own, whose windows differ (V.34's F20
                               mse_m, 1024 symbols; V.32bis's mse_avg, some 160 ms), so a
                               step reads a little differently by pump */
    int16_t  margin_db10;   /* avg_db10 less where the rate is given up; < 0: failing. From
                               the mean in every pump (V.32bis's policy takes its margin
                               from the error now: v32_meas.margin_db10) */
    int16_t  fit_bps100;    /* the rate the mean supports, less SUP_MARGIN_DB10, 100 bit/s */
    int16_t  step_db10;     /* the mean a second ago less now; 0 with under a second of it */
    int16_t  best_db10;     /* the call's best mean (SUP_BEST_MS into each data mode on) */
    int16_t  level_db10;    /* the signal out of the equaliser against its nominal */
    uint16_t below_best_s;  /* s in a row SUP_BELOW_DB10 under best and margin_db10 < 0 */
    uint16_t run;           /* the error watch's run of bad symbols (v34up_t.run) */
    uint16_t since_hole_ms; /* since the signal was last gone; SUP_NONE_MS none (a filler
                               sets 0 for a hole now, and sup_tick runs it on) */
    uint16_t hole_ms;       /* ... how long it was gone */
    int16_t  echo_move;     /* the echo search's last move, samples, within a second; 0 none */
    int32_t  tx_bps, rx_bps;
} sup_meas_t;

/* ---- stage 2 (#25): the supervisor's own judgement, in shadow ----
 * Each tick, after the measurements, the policy names a cause from them
 * and picks the cheapest rung the pump in force has for it; when the same
 * cause comes back it climbs, per cause, with a back-off. It acts on
 * nothing: it writes a note (sup_t.note, as a pump writes its own) that the
 * API makes a record of with shadow 1. The pumps decide as before.
 *
 * The time constants, all here, tunable (#23: to be checked on real ISP
 * traffic before any becomes the default of a supervisor that acts). */
/* within an episode (ms; each at most 8000, counted in 16 bits of samples) */
#define SUP_GRACE_MS     500u       /* data mode again: its first figures not judged (the mean
                                       and the margin settle at the new rate) */
#define SUP_PERSIST_MS   200u       /* trouble this long in data mode before it is judged (or
                                       at once, if the pump stops data first) */
#define SUP_CLEAR_MS     1000u      /* ... none this long: the trouble is over, undecided or not */
#define SUP_SETTLE_MS    5000u      /* the trouble still there this long after a decision, data
                                       mode unbroken: that decision did not hold, a rung up */
/* across episodes (s: the policy's memory keeps whole seconds) */
#define SUP_JUDGE_S      30u        /* the same cause again within this of its last decision: it
                                       did not hold, a rung up (#23's 30 s judge) */
#define SUP_REPEAT_S     300u       /* ... again later, within this: the same rung as last; later
                                       still: the cause's first rung, its hold-off reset (5 min) */
#define SUP_HOLD_MIN_S   60u        /* a retrain for a cause not again within this (the rung
                                       under it instead); doubled by each retrain that did not hold */
#define SUP_HOLD_DOUBLINGS 4u       /* ... this often at most: to 16 min. A retrain that fails at
                                       16 min gives up */
#define SUP_UP_S         10u        /* room for a higher rate this long: rate up */
#define SUP_UP_HOLD_S    60u        /* ... not again within this; a raise that did not hold (any
                                       trouble within SUP_JUDGE_S) doubles it, as far as a retrain's */
#define SUP_LONG_S       30         /* below_best_s that names the long-run cause (b0118df's 30 s) */
#define SUP_HOLD_MAX_S   (SUP_HOLD_MIN_S << SUP_HOLD_DOUBLINGS)
#define SUP_FORGET_S     1000u      /* memory older than this is forgotten (it is past every
                                       window above), swept each 4.5 h: the 16-bit clock wraps in 18 h */

/* the causes, in the order they are named when more than one shows
 * (SUPR_SUP_DEAD + c - 1 is c's rule) */
enum { SUPC_NONE = 0, SUPC_DEAD, SUPC_LOST, SUPC_SLIP, SUPC_HOLE, SUPC_STEP, SUPC_LONG,
       SUPC_UNKNOWN, SUPC_NOISE, SUPC_ROOM, SUPC_N };

/* per trouble cause, 8 octets (v90m_mem_size: the policy's state is kept
 * small, 0.5.0's promise of 11500 octets less holds) */
#define SUP_M_SEEN 1u               /* sup_mem_t.flags: a decision taken (at, rung valid) */
#define SUP_M_RT   2u               /* ... a retrain taken (rt_at valid) */
typedef struct {
    uint16_t at;            /* the policy's second at its last decision */
    uint16_t rt_at;         /* ... at its last retrain */
    uint8_t  rung;          /* the rung of the last (SUP_RUNG_* bit index) */
    uint8_t  dbl;           /* its retrain's hold-off: SUP_HOLD_MIN_S doubled this often */
    uint8_t  flags;         /* SUP_M_* */
    uint8_t  pad;
} sup_mem_t;

typedef struct {
    sup_mem_t c[SUPC_ROOM - 1];     /* the trouble causes' memory (SUPC_DEAD .. SUPC_NOISE) */
    uint16_t sec;           /* the policy's clock: seconds since sup_init, every phase (wraps) */
    uint16_t sec_n;         /* ... samples past it */
    uint16_t ep_n;          /* samples since the episode's trouble began, or its last decision */
    uint16_t ok_n;          /* ... of the episode with no trouble since it last showed */
    uint16_t in_n;          /* ... of data mode since it began again (SUP_GRACE_MS) */
    uint16_t room_ms;       /* ms in a row with room for a higher rate */
    uint16_t up_at;         /* the second of the last rate up */
    uint16_t top100;        /* the highest receive rate of the call's data mode, 100 bit/s */
    uint8_t  ep;            /* the episode's cause (the first in order seen since its last
                               decision); SUPC_NONE: none */
    uint8_t  ep_dec;        /* the cause decided last in it; SUPC_NONE: none yet */
    uint8_t  ep_stop;       /* nothing more this episode (given up, or nothing to do) */
    uint8_t  up_dbl;        /* the raise's hold-off: SUP_UP_HOLD_S doubled this often */
    uint8_t  up_flags;      /* SUP_M_SEEN: a raise taken (up_at valid); SUP_M_RT: and trouble
                               came within SUP_JUDGE_S of it */
    uint8_t  pad[3];
} sup_pol_t;

typedef struct {
    sup_meas_t m;           /* the last tick's */
    int16_t  hist[SUP_HIST];    /* avg_db10 each SUP_HIST_SAMPLES of data mode, a ring */
    uint8_t  pos, n;        /* hist's next slot, and how many hold one */
    uint16_t level_ref_set; /* level_ref taken */
    uint32_t due;           /* samples since the last tick (the API's count) */
    uint32_t data_n;        /* samples of data mode this call (m.ms is it in ms) */
    uint32_t mode_n;        /* ... of this data mode (since the last retrain or the start-up) */
    uint32_t hist_due;      /* ... since hist's last entry */
    uint32_t below_n;       /* ... in a row under best (below_best_s) */
    uint32_t gap_age, slip_age;     /* samples since the host's last report; SUP_AGE_NONE none */
    unsigned gaps, slips;   /* the host's report counts as last seen */
    int16_t  level_ref;     /* this data mode's own level (SUP_LEVEL_MS in) */
    uint16_t pad;
    sup_pol_t pol;          /* stage 2: the policy's state */
    supnote_t note;         /* ... its last decision (shadow: nothing acts on it) */
} sup_t;
#define SUP_AGE_NONE 0xFFFFFFFFu

void sup_init(sup_t *s);
/* raw: the pump's own figures now (phase, rungs, rates and what a
 * sup_from_* filled; the rest SUP_NA); n: the samples since the last tick;
 * gaps, slips: the host's report counts (v90m_line_events). Measures, then
 * runs the policy (stage 2), with policy 1: s->note.seq moves on when it
 * decides. policy 0 where the pump's rules are the supervisor's own (V.34,
 * stage 3: sup34.c; V.32bis and V.32terbo, stage 5: sup32.c), whose
 * decisions are not shadowed */
void sup_tick(sup_t *s, const sup_meas_t *raw, uint32_t n, unsigned gaps, unsigned slips, int policy);
/* raw with no figures (every one SUP_NA, none of the evidence) */
void sup_raw_clear(sup_meas_t *m);
/* the fillers: V.34's receiver (v34dx, p34d, x2d, k56d), V.32bis's, the
 * V.90 / V.92 caller's PCM downstream, the V.92 answerer's PCM upstream
 * (its margin: modem/sup92.h) */
void sup_from_v34up(sup_meas_t *m, const v34up_t *u, int sym_rate);
void sup_from_v32(sup_meas_t *m, const v32_t *v);
void sup_from_v90a(sup_meas_t *m, const v90a_t *a);
void sup_from_v92d(sup_meas_t *m, const v92d_t *p);
/* V.FC's receiver (vfc/vfc_rx, either role), once in data mode (data):
 * the decoded path's SNR now and its mean (err_m), the margin over the
 * rate's limit (vfc_limit_db10), SUP_EV_DEAD under its vfc_dead_db10;
 * gone_ms: how long the far carrier has been under the engine's lost
 * watch's floor (0: there), SUP_EV_LOST and a hole while it is. No fit
 * (the rate is the start-up's for the call: no V.FC rate change is made,
 * and under 14400 V.FC falls back by hanging up), no level, no collapse
 * (the decoder's error saturates: out of step it reads some 6 dB under
 * the limit, so the limit less 12 dB is never read; DEAD says it) */
void sup_from_vfc(sup_meas_t *m, const vfc_rx_t *r, int data, int gone_ms);

#endif
