/* The echo search's state (0.9.0, #26; Will Sowerbutts's voip-fixes 690d636,
 * 3ebd21f, 9e5b9f6): where our echo has gone when a packet network moves it,
 * the receiver as it was before, and the carrier's phase to put it back on.
 * The rules that use it are the supervisor's (sup34.c). It is not in
 * v34dx_t: the engine holds a pointer to it (v34dx_cfg.srch, NULL: no search,
 * the 0.8.0 rules alone), and its owner keeps it where nothing else is in use
 * while V.34's Phases 3 and 4 and data mode run (answer_t's union, orig_t).
 * Some 10 KB, no allocation. Will Sowerbutts kept it in v34dx_t; here it
 * is apart so that a call without the search costs no memory. */
#ifndef V90D_MODEM_V34SRCH_H
#define V90D_MODEM_V34SRCH_H
#include <stdint.h>
#include "ecfind.h"
#include "qamrx.h"
#include "../v34/v34.h"

#define V34SRCH_PH_PTS 128      /* points the carrier's phase is found from */

typedef struct v34srch {
    /* (first: what runs on every sample and symbol, near the start for
     * ARM's short load offsets) its history is kept from hist_from
     * (find.pos) on; quiet: not kept (good data for SUP34_QUIET_AFTER
     * symbols in a row: calm; sup34.h) */
    int32_t      quiet, calm;
    uint32_t     hist_from;
    int32_t      gap_run, gap_len;  /* received samples at 0 in a row; the last such run, a
                                       slot the host filled */
    uint32_t     gap_t;             /* when it ended */
    int64_t      favg;              /* the carrier's frequency, averaged (qamrx_keep), Q12 */
    int32_t      keep_i, keep_n, keeps;
    ecfind_t     find;              /* where has the echo gone (find.on: searching) */
    /* the receiver as it was: the last two snapshots, and the clock of the
     * last eight (timing's rate over them) */
    qamrx_keep_t keep[2];
    struct { uint32_t clock; int32_t nsym; } keep_at[8];
    /* the carrier's phase, looked for after a put-back */
    v34_pt_t     ph[V34SRCH_PH_PTS];
    int32_t      ph_n, ph_k, ph_best, ph_fine;  /* ph_n: points, from -PH_SKIP on; -PH_OFF: idle */
    int64_t      ph_min, ph_sum;
    /* is what the decoder makes data, after a put-back with nothing
     * renegotiated (vrx.frames and shell_errors as a window began) */
    int32_t      sane_on, sane_ok, sane_bad;
    uint32_t     sane_f, sane_fr, sane_sh;
    /* the search */
    int32_t      find_by;           /* what it last moved the canceller by, samples */
    int32_t      find_good;         /* FIND_EVERYs the data has been good since */
    int32_t      find_far;          /* the far canceller's echo (else the near one's) */
    int32_t      find_2nd;          /* the other canceller's now */
    int32_t      find_wait;         /* an alarm waits for it (the rules' COAST): 1 the error
                                       watch's, 2 the frame watch's */
    int32_t      find_moved;        /* times it moved the canceller; find_settle: and nothing
                                       renegotiated since */
    int32_t      find_settle;
    int32_t      find_tries;        /* its own renegotiations */
    int32_t      find_rn;           /* the one under way is its own; find_resent: S sent again */
    int32_t      find_resent;
    uint32_t     find_t0;           /* when it began */
    int32_t      find_trouble;      /* it began on our receiver's trouble, not the far end's S */
    int32_t      find_stayed;       /* its verdict so far: the echo stayed, on every canceller
                                       that matters (nothing to move: an alarm, or an
                                       undecodable B1, need not wait for it) */
    int32_t      find_loud;         /* at one of its verdicts, an echo loud enough to be the
                                       error (find_tick's this_one): with find_stayed, it
                                       stayed; without, the error is none of an echo's */
    int32_t      inrow;            /* the alarm's bad symbols in a row (the rules' resync) */
    int32_t      coast;             /* the receiver coasts (v34up_data_coast) */
    int32_t      resume;            /* put the receiver back after the next symbol */
    int32_t      b1_bad;            /* B1 of this start of data was undecodable */
    /* what it did, for the supervisor's measurements (sup_meas_t) and the
     * owner */
    int32_t      finds;             /* times the cancellers were moved this start-up */
    uint32_t     moved_t, slip_t;   /* when it last moved one; when it last read a slip
                                       towards the far end */
    int32_t      moved, slipped;    /* there has been one (moved_t, slip_t hold) */
    int32_t      armed;             /* (#69) 1: this start-up's data mode reached; 2: the API
                                       has recorded it (SUPR_ECHO_ARMED, its armed_check) */
} v34srch_t;

#endif
