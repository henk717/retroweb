/* A pump's note of the decision it took last, for the link supervisor's
 * decision records (issue #23, stage 1): each engine that decides on its
 * own keeps one (8 octets) and writes it where it decides; the API reads it
 * at the end of each block and makes a V90M_EV_DECISION record of a new
 * one. Read only for the report: nothing here changes what the modem does.
 * No dependencies, so that every engine can include it. */
#ifndef V90D_MODEM_SUPNOTE_H
#define V90D_MODEM_SUPNOTE_H
#include <stdint.h>

/* the branch taken (v90m_decision.rule; v90m_rule_name); the numbers may
 * change in any version, the names do not */
enum {
    SUPR_NONE = 0,
    /* V.34's receiver, either role, and V.90's V.34 upstream (the supervisor's rules for
     * v34dx and p34d: sup34.c, sup90d.c) */
    SUPR_B1_OURS_STEP,      /* our renegotiation's B1 undecodable: a step under it */
    SUPR_B1_FAR_RETRAIN,    /* the far end's renegotiation's (or our up-step's) B1: retrain */
    SUPR_B1_FAIL,           /* a start-up's B1 undecodable: the call ends (v34dx), or the start-up again (p34d) */
    SUPR_DEAD,              /* nothing received: retrain */
    SUPR_SLOW_FRAMES,       /* the error watch, the frames suspect: renegotiate at the same rate */
    SUPR_RESYNC,            /* the error watch: renegotiate at the same rate first */
    SUPR_RESYNC_BYPASS,     /* ... again, where the rules drop, for a slip's run */
    SUPR_RESYNC_F19,        /* ... again, for an unbroken run (F19's rule) */
    SUPR_DROP,              /* the error watch, the resyncs spent: a lower rate */
    SUPR_LOST,              /* the signal gone: the call ends */
    SUPR_FRAMES,            /* the frame watch: renegotiate at the same rate */
    SUPR_HOST_SLIP,         /* the host's slip report and the run it brought: the resync */
    SUPR_HOST_SLIP_BYPASS,  /* ... where the rules drop */
    SUPR_HOST_SLIP_REFUSED, /* ... refused (a relapse, or the budget spent): nothing done */
    SUPR_UP_STEP,           /* the line good again: a higher rate */
    SUPR_FAR_RESTORE,       /* the far end's renegotiation after a drop of ours: the old ceiling */
    SUPR_UP_REFUSED,        /* an up-step our own measure turned down: the grace doubles */
    /* the V.90 / V.92 caller's downstream watch (v90a; its rules the supervisor's, sup90a.c) */
    SUPR_V90A_LEVEL,        /* degraded, the level moved 3 dB: retrain */
    SUPR_V90A_COLLAPSE,     /* collapsed: retrain */
    SUPR_V90A_REGRACE,      /* degraded again soon after an automatic change: retrain */
    SUPR_V90A_SPENT,        /* ... the retrains spent: cleardown */
    SUPR_V90A_NOISE,        /* degraded, only the noise rose: renegotiate down */
    SUPR_V90A_UP,           /* good again after an automatic drop: renegotiate up */
    /* V.32bis's and V.32terbo's rules (the supervisor's, sup32.c, or a host policy) */
    SUPR_V32_DROP, SUPR_V32_UP, SUPR_V32_RETRAIN, SUPR_V32_GIVE_UP,
    /* x2's server (x2d) */
    SUPR_X2_B1, SUPR_X2_FRAMES, SUPR_X2_LOST, SUPR_X2_DEAF,
    /* V.22bis (calling: the retrain it begins) */
    SUPR_V22_NO_SYNC, SUPR_V22_NO_ANSWER, SUPR_V22_LOST,
    /* HST (answering: a rate change or retrain it asks for) */
    SUPR_HST_ASK,
    /* the supervisor's own judgement (sup.c, stage 2, shadow records only):
     * the cause it named, in its order (SUPC_*: SUPR_SUP_DEAD + SUPC_x - 1) */
    SUPR_SUP_DEAD,          /* nothing received */
    SUPR_SUP_LOST,          /* the signal gone */
    SUPR_SUP_SLIP,          /* the frames out of step, or the host's slip with the rate failing */
    SUPR_SUP_HOLE,          /* the rate failing after a hole or the host's fill */
    SUPR_SUP_STEP,          /* ... after a step (the cause unknown: echo or noise) */
    SUPR_SUP_LONG,          /* ... long under the call's best (the long-run watch) */
    SUPR_SUP_UNKNOWN,       /* ... a collapse with no other evidence */
    SUPR_SUP_NOISE,         /* ... the mean fallen with no step: noise */
    SUPR_SUP_ROOM,          /* room for a higher rate */
    /* (0.9.0, #26) V.34's echo search (sup34.c), when it runs */
    SUPR_ECHO_WAIT,         /* an alarm while it searches: wait for it (coast) */
    SUPR_ECHO_B1_WAIT,      /* a renegotiation's B1 undecodable while it searches: wait */
    SUPR_ECHO_MOVED,        /* found: the canceller moved, the receiver put back (repair) */
    SUPR_ECHO_B1_RESUME,    /* ... where a renegotiation's B1 failed: data mode resumed (repair) */
    SUPR_ECHO_TX_SLIP,      /* the move was on the path to the far end: the same rates */
    SUPR_ECHO_RENEG,        /* moved, the data not good again: the same rates */
    /* (0.9.0, #58) V.32bis's and V.32terbo's slip watch (v32_set_slip_repair), when it runs */
    SUPR_V32_SLIP,          /* a sample dropped or repeated: the receiver moved back in step (repair) */
    SUPR_COUNT
};

/* the action (v90m_action's values) */
enum { SUPA_NONE = 0, SUPA_COAST, SUPA_REPAIR, SUPA_RENEG_SAME, SUPA_RATE_DOWN, SUPA_RETRAIN, SUPA_RATE_UP, SUPA_GIVE_UP };

typedef struct {
    uint8_t  seq;           /* one more at each decision (it wraps) */
    uint8_t  rule;          /* SUPR_* */
    uint8_t  action;        /* SUPA_* */
    uint8_t  cause;         /* v90m_cause's value (CEV_*: callev.h) */
    uint16_t to100;         /* the receive rate asked for, 100 bit/s; 0 none or the same */
    uint8_t  evid;          /* the pump's own evidence: 1 a B1 undecodable */
    uint8_t  pad;
} supnote_t;

static inline void supnote(supnote_t *n, int rule, int action, int cause, int to_bps)
{
    n->rule = (uint8_t)rule; n->action = (uint8_t)action; n->cause = (uint8_t)cause;
    n->to100 = (uint16_t)(to_bps > 0 ? to_bps / 100 : 0);
    n->evid = (uint8_t)(rule == SUPR_B1_OURS_STEP || rule == SUPR_B1_FAR_RETRAIN || rule == SUPR_B1_FAIL
                        || rule == SUPR_ECHO_B1_WAIT || rule == SUPR_ECHO_B1_RESUME
                        || rule == SUPR_X2_B1);
    n->seq++;
}

#endif
