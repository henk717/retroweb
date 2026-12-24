/* The link supervisor's rules for the V.92 digital modem's PCM upstream
 * (0.9.0, the V.92 supervisor stage; v92/v92_p34d.c, the engine). Until
 * 0.8.0 they were the engine's own (0.8.0's T21.10 and F5); they are the
 * supervisor's now, unchanged, each decision a note (supnote.h) that the
 * API records as the supervisor's (shadow 0), as V.34's (sup34.c) and
 * V.90's (sup90d.c) are. The engine carries them out (v92d__* below): a
 * renegotiation of ours a step of 4000 bit/s lower, a retrain, the end of
 * the call. What the engine still decides itself, as p34d does: a
 * renegotiation of ours that no Ru answered (a retrain, then the end of the
 * call), and the start-up's failures.
 *
 * The rules, each the exact comparison the engine made:
 *   - off the points (SUPR_V92_OFF): SUP92_ON_BAD of the decisions' last
 *     16 windows of 64 ms (the engine's on_watch) with fewer than 9/16 of
 *     them within a quarter of the points' spacing: a lower rate, whose
 *     renegotiation also asks whether the caller is still there;
 *   - mild (SUPR_V92_MILD): SUP92_ON_MILD of them under 13/16, a line worse
 *     than the rate was designed for (T21.10): one step down, not at the
 *     lowest rate;
 *   - frames (SUPR_V92_FRAMES): the decoder's frames flagged bad
 *     SUP92_BAD_FRAMES or more times a second, SUP92_BAD_SECONDS seconds
 *     running: a lower rate;
 *   - (#150) garbled (SUPR_V92_GARBLED): the bits delivered, once they
 *     have carried HDLC's fill, garbled (v92_p34d.h v92hd_t: no fill, no marking
 *     idle, a run of 7 to 14 ones in every 1024 bits or fewer)
 *     SUP92_GARBLED_S seconds running: a retrain (SUPA_RETRAIN, cause
 *     frames), PCM upstream offered again. A slip that leaves the decoder
 *     out of step with the data frames but not with the trellis frames
 *     escapes the three above where every interval uses one constellation:
 *     at 44000 bit/s (LC 56, M0 54) a slip of a sample or a hole of 160
 *     left every LAPM frame damaged for good, the decoder flagging a frame
 *     a second, its error under the point watch's (#150: a D-Modem caller
 *     gave up after five polls). With V90M_OPT_UP_SLIP_REPAIR (cfg.up_slip)
 *     and where the slip watch's fit cannot tell such a move, the first
 *     SUP92_TRIES garbled seconds each move the decoder 4 symbols on
 *     (v92d__try_frame: 4, 8, then the numbering it had), ahead of the
 *     frames watch (whose lower rate mends no slip): a hole of 160
 *     samples (4 modulo 12) or 80 (8) is mended in a second or two, and
 *     the bits watch, back to no garble, asks for nothing more.
 * Neither of the first two while the line is quiet (cd_quiet: a dead line
 * leaves the canceller's own estimate of our echo, off the points too,
 * and the carrier watch ends that call as it is), and the frames rule does
 * not count the bad frames of a silence (v92_p34d.c quiet_begin). A drop
 * from the lowest rate, 24000 bit/s, is a retrain (SUPA_RETRAIN), after
 * which the caller is left with V.34 upstream (v92d_t.up_floor,
 * ans_v90.c); any other is SUPA_RATE_DOWN, to the rate a step lower. The signal gone (the carrier
 * watch, in data mode or before the caller's Ru-bar in a renegotiation):
 * the call ends (SUPR_LOST, SUPA_GIVE_UP).
 *
 * The measure each decision record carries (sup_from_v92d, sup.c): the
 * margin is the noise the rate in use was designed for (the design's,
 * v92d_t.dsn.cfg.noise: the start-up's TRN1d, or what data mode measured
 * where a drop's design took that) over the noise data mode has measured
 * over the last half second (the engine's dn_noise), each SUP92_NOISE_FLOOR
 * at least. 0 dB: the line as designed for; the mild watch asks for its
 * drop some 5 dB under (T21.10: 11 to 13 of 16 near their points once the
 * noise has risen 5 dB).
 *
 * The rate-up (#31; with V90M_OPT_V92_RATE_UP, v92d_cfg.rate_up: without
 * it nothing below runs). The drops take the upstream down within half a
 * second of the line getting worse, and a drop's design takes the noise of
 * that half second, so a burst can cost more than a step; nothing brought
 * the rate back: a burst of 0.8 s, 5 dB over the line's noise, cost 4000
 * to 5333 bit/s for the rest of the call (test_answer_v92 noise_burst:
 * 32000 to 28000 or 26666 for the 57 s that were left).
 *
 * The measure: the decisions' error of data mode (the engine's dn_noise,
 * the last half second, back on the line's scale) against the noise the
 * start-up's TRN1d measured (v92d_t.noise), which its design took for the
 * rate the call trained to. On the simulator's steady lines the two agree
 * within 0.4 dB at any rate (RMS 40 and 60: 2100 and 4400 against 1928 and
 * 4337); in a burst of +5 dB dn_noise is 3 dB over it within the half
 * second, and back within 0.1 dB a second after the burst. (A clean line,
 * test/api/test_slips.c over the packet bearer: TRN1d measures 0 and data
 * mode 24 to 39, the codec's own steps; SUP92_NOISE_FLOOR stands in for
 * the start-up's noise under it.) So: once dn_noise has been within
 * SUP92_ROOM (5/4, 1 dB) of the start-up's noise at every check (one a
 * 1.024 s) for SUP92_GRACE_S since our last move of the rate (doubled per
 * drop cause, below), a renegotiation of ours whose design has the rate
 * before our drops as its ceiling and the start-up's noise, as the
 * caller's renegotiations have (v92_p34d.c design_start, V92D_OURS_UP;
 * dn_noise carries the residual interference the design adds again by
 * itself, and designed on it RMS 80's 32000 came back as 30666). A line
 * that has really got worse reads over the start-up's noise and is not
 * raised at all. The room has to hold for the whole grace, not only be
 * there at its end: bursts that come back before the grace has run (every
 * 7 s; every 20 s once the grace has doubled) leave the call at the rate
 * the drop chose, as before, which rides them out; raised, each would cost
 * a drop and a raise.
 *
 * Memory, per drop cause (SUP92_C_*): a drop of ours within SUP92_JUDGE_S
 * of a raise doubles the grace of the drop's cause, and a raise its own
 * design turns down (no higher than the rate it left) that of the cause it
 * was raising from (to SUP92_GRACE_MAX_S, 16 min, #23's longest hold-off);
 * a raise that held for SUP92_JUDGE_S halves it again. A raise that comes
 * back short of the rate dropped from by a drop's step (4000) or more
 * doubles it too, and is tried once more after it (a renegotiation's
 * design comes out a step either side of the start-up's on the same line:
 * RMS 80 gives 30666 or 32000, by when it is asked for); short by less, it
 * is left there: the second renegotiation for 1333 bit/s cost RMS 80 7 %
 * of its bits over 50 s, and over the bearer's audiocodes profile one that
 * met a jitter spike stalled the data for 20 s. One turned down leaves
 * nothing more to ask for (the design has measured the line): only another
 * drop of ours starts the watch again. A retrain starts the engine afresh,
 * its memory with it. Each raise is a decision record (SUPR_UP_STEP,
 * SUPA_RATE_UP), and one turned down too (SUPR_UP_REFUSED, SUPA_NONE). */
#ifndef V90D_MODEM_SUP92_H
#define V90D_MODEM_SUP92_H
#include "../v92/v92_p34d.h"

#define SUP92_ON_BAD       5        /* windows off the points, of the last 16, for a drop */
#define SUP92_ON_MILD      8        /* ... under 13/16 near the points, for a step down */
#define SUP92_BAD_FRAMES   4        /* the decoder's bad frames in a second ... */
#define SUP92_BAD_SECONDS  2        /* ... this many seconds running, for a drop */
#define SUP92_STEP         4000     /* bit/s: a drop's step */
#define SUP92_RATE_MIN     24000    /* bit/s: the lowest rate, under which a drop is a retrain */
#define SUP92_NOISE_FLOOR  256      /* a noise (linear^2) taken as this at least (RMS 16): on a
                                       clean line TRN1d measures 0, and data mode the codec's
                                       own steps (RMS 5) */
#define SUP92_GARBLED_S    4        /* (#150) seconds in a row the bits garbled, for a retrain */
#define SUP92_TRIES        3        /* (#150) ... of which, with the slip watch, a move of 4 symbols
                                       at the end of each of the first: 4, 8, then back to 0 */

/* the rate-up's (#31): its clock in units of 8192 samples (1.024 s), 16
 * bits (the per-second check, which runs it, is on the same grid) */
#define SUP92_GRACE_S      10       /* room this long, since our last move of the rate (a drop or
                                       a raise), before a raise */
#define SUP92_GRACE_MAX_S  960      /* ... doubled per cause at most to this (16 min) */
#define SUP92_JUDGE_S      30       /* a drop of ours this soon after a raise: it did not hold */
#define SUP92_ROOM_NUM     5        /* room: dn_noise * SUP92_ROOM_DEN <= noise * SUP92_ROOM_NUM */
#define SUP92_ROOM_DEN     4

/* the watch that asked for a drop (SUPR_V92_OFF + c is its rule; an index
 * of v92d_t.up_dbl) */
enum { SUP92_C_OFF = 0, SUP92_C_MILD, SUP92_C_FRAMES };
/* v92d_t.up_fl */
#define SUP92_F_RAISING 1u          /* a raise's renegotiation not yet back in data mode */
#define SUP92_F_JUDGE   2u          /* a raise in data mode whose SUP92_JUDGE_S has not run */

/* (the engine's, for these rules: v92_p34d.c) a renegotiation of ours a
 * step lower (V92D_OURS_DROP), a retrain, the end of the call, data mode's
 * noise on the line's scale (0 before a window of it), and (#31) a
 * renegotiation of ours to raise the rate (V92D_OURS_UP) */
void     v92d__rate_down(v92d_t *p);
void     v92d__retrain(v92d_t *p, int ours);
void     v92d__fail(v92d_t *p, int err);
uint32_t v92d__dn_noise(const v92d_t *p);
void     v92d__raise(v92d_t *p);
/* (#150) the bits watch's second just ended (v92_p34d.h v92hd_t): the
 * seconds in a row it has found garbled, this one counted (0: not
 * garbled, or not armed) */
int      v92d__garbled(v92d_t *p);
/* (#150) with cfg.up_slip, where the slip watch's fit cannot tell a move
 * of 4 symbols: the decoder moved 4 symbols on (an erasure for each), a
 * decision of the slip watch's (SUPR_V92D_SLIP, repair). 1 when done */
int      v92d__try_frame(v92d_t *p);

/* a watch asked for a drop: c, SUP92_C_* */
void sup92d_watch(v92d_t *p, int c);
/* the signal gone */
void sup92d_lost(v92d_t *p);
/* once each 8192 samples of data mode (no renegotiation begun in it) */
void sup92d_second(v92d_t *p);
/* (#31) data mode again after a renegotiation (the new rate in up_rate) */
void sup92d_data_again(v92d_t *p);
/* each sample of data mode after the carrier watch: off, the windows off
 * the points among the last 16 (the engine's on_bad). 1: a decision taken,
 * data mode over (the engine stops there). Inline: two tests a sample */
static inline int sup92d_data(v92d_t *p, int off)
{
    if (p->cd_quiet) return 0;
    if (off >= SUP92_ON_BAD) { sup92d_watch(p, SUP92_C_OFF); return 1; }
    if (p->on_mild_n >= SUP92_ON_MILD && p->up_rate - SUP92_STEP >= SUP92_RATE_MIN) {
        sup92d_watch(p, SUP92_C_MILD);
        return 1;
    }
    return 0;
}

#endif
