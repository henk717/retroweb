/* The answering modem's schemes (modem/answer.c dispatches to them): what
 * one group of phases does on each sample and what it answers for the
 * public calls of modem/answer.h. answer_t.s is the scheme of the phase,
 * set with it wherever a phase is entered (ans_enter, by the phase table in
 * modem/answer.c; a scheme going from one of its phases to another may set
 * answer_t.phase alone):
 *   ans_legacy  ANS_V22, ANS_V21, ANS_V32_SIL, ANS_V32, ANS_V23 (modem/ans_legacy.c)
 *   ans_p2      ANS_P2, ANS_RETRAIN: V.90 and V.92 Phase 2 (modem/ans_v90.c)
 *   ans_v90     ANS_P3, ANS_V90 (modem/ans_v90.c)
 *   ans_v92     ANS_P3X, ANS_V92 (modem/ans_v90.c)
 *   ans_v34     ANS_V34 (modem/ans_v34.c), the V.34 hand-off of V.90 included
 *   ans_x2      ANS_X2 (modem/ans_x2.c)
 *   ans_v8bis   ANS_V8BIS; ans_k56 ANS_K56; ans_k56rt ANS_K56RT (modem/ans_k56.c)
 *   ans_hst     ANS_HST_WAIT, ANS_HST (modem/ans_hst.c)
 *   ans_qc      ANS_QC: V.92 short Phase 1 (modem/ans_qc.c)
 *   ans_vfc     ANS_VFC: V.FC (modem/ans_vfc.c, vfc/vfc_ans)
 *   ans_v8      ANS_V8; ans_ended ANS_FAILED (modem/answer.c)
 * The signal to noise, round trip and (between engines) echo delay are the
 * modulation's, not the phase's: answer.c finds those through the scheme of
 * answer_t.modulation (a retrain's Phase 2 answers with the figures of the
 * modulation it retrains). Internal to the answering modem. */
#ifndef V90D_MODEM_ANS_SCHEME_H
#define V90D_MODEM_ANS_SCHEME_H
#include <stdint.h>
#include "answer.h"

typedef struct ans_scheme {
    int16_t (*tick)(answer_t *, int16_t rx);
    int     (*cleardown)(answer_t *);        /* NULL: -1 */
    int     (*retrain)(answer_t *);          /* NULL: -1 */
    int     (*moving)(const answer_t *);     /* NULL: connected && !retraining */
    /* answer_snr_db10's ratio (num / den); -1: no figure. NULL: -1 */
    int     (*snr_den)(const answer_t *, int64_t *num, int64_t *den);
    int     (*rtd)(const answer_t *);        /* NULL: -1 */
    int     (*echo_delay)(const answer_t *); /* NULL: -1 */
    int     (*renegotiate)(answer_t *);      /* NULL: -1 */
    /* who began the renegotiation under way (CEV_*, callev.h). NULL: ours */
    int     (*reneg_cev)(const answer_t *);
    uint8_t pcm_out;                         /* the codeword of the sample is a->pcm (answer_tick_lin) */
} ans_scheme_t;
extern const ans_scheme_t ans_legacy, ans_v90, ans_v92, ans_v34, ans_x2, ans_k56;
extern const ans_scheme_t ans_v8, ans_v8bis, ans_p2, ans_k56rt, ans_hst, ans_qc, ans_vfc;
/* ANS_VFC from here (modem/ans_vfc.c): u.vfc's engine, its 800 Hz watch
 * having heard the caller's tone during V.8's ANSam */
void ans_start_vfc(answer_t *a);
/* V.FC's transmit gain (vfc_ans_init's gain_q12) for our level */
int  ans_vfc_gain(const answer_t *a);
/* ANS_HST's scheme while the XID switch runs (modem/ans_hst.c): set by
 * ans_start_hst_xid in place of the phase's own, which takes over again once
 * the back lane is locked */
extern const ans_scheme_t ans_hst_switch;
/* ANS_HST's scheme with V90M_OPT_HST_ADAPT (modem/ans_hst.c tick_ad): set
 * by ans_start_hst, and by the XID switch when it is done, in place of
 * the phase's own */
extern const ans_scheme_t ans_hst_ad;
/* enter phase p: answer_t.phase and the scheme of it (answer_t.t is the caller's) */
void ans_enter(answer_t *a, ans_phase p);

/* The retrain bookkeeping of a scheme (answer_t.retrains, rt_recent,
 * rt_clock): a line that needs limit retrains in a row is no line, and data
 * mode makes them not "in a row" again. The retrain due with limit already
 * in a row ends the call (ANS_END_RETRAIN_FAILED), else it is counted.
 * forget_ms: one is forgotten per this much data mode (a clock that runs
 * through every data mode sample of the call). K56flex's counting is not
 * this one (modem/ans_k56.c). */
typedef struct { int limit; int32_t forget_ms; } rt_policy_t;
/* a retrain is due: counted, or the call ends (phase ANS_FAILED); why
 * (WHY_*, modem/callev.h) is who began it, for v90m_get_restarts */
void ans_rt_begin(answer_t *, const rt_policy_t *, int why);
/* the next retrain due would end the call: the host's (answer_retrain) is
 * refused then, as on the calling side, and the call kept */
int  ans_rt_full(const answer_t *, const rt_policy_t *);
/* a retrain is counted (answer_t.retrains) that began for why (WHY_*): the
 * schemes that count their own (K56flex, HST) */
void ans_rt_count(answer_t *a, int why);
/* a sample of data mode */
void ans_rt_data_tick(answer_t *, const rt_policy_t *);
/* V.90's: also V.92's, and V.34's after a V.90 Phase 2 (their retrains are
 * V.90's: ANS_RETRAIN) */
extern const rt_policy_t ans_rt_v90;

/* modem/answer.c */
/* the call ends here, for the reason why (ANS_END_*) */
void ans_fail(answer_t *a, int why);
/* a loss: once connected (a retrain or renegotiation included) the connection was lost */
int  ans_lost_or(const answer_t *a, int why);
/* V.90, V.92, V.34: a retrain of a connection that does not get back to data
 * mode failed, as on the calling side; any other loss as ans_lost_or */
int  ans_retrain_or(const answer_t *a, int why);
/* the echo delay of the modulation (ans_p2, ans_k56rt, ANS_FAILED: between
 * engines) */
int  ans_mod_echo_delay(const answer_t *a);

/* the phases' starts, from the phase before (V.8's result, Phase 2's end, a
 * marker) */
/* (0.9.0) a caller without V.8: the start-up mod (ANS_MOD_*) begins, on
 * our own timing or on what was heard (answer_t.step, .step_ms;
 * v90m_get_step). ans_step: its phase entered on this sample, its signal
 * from the next; ans_step_at: from the call's sample at. Nothing after V.8 */
void ans_step(answer_t *a, int mod);    /* modem/answer.c */
void ans_step_at(answer_t *a, int mod, uint32_t at);
void ans_start_no_cm(answer_t *a);      /* modem/answer.c: a caller without V.8, as 0.6.0
                                           answers it: V.22bis, else V.21, else the end */
void ans_start_v22(answer_t *a);        /* modem/ans_legacy.c */
void ans_start_v21(answer_t *a);
void ans_start_v23(answer_t *a, int half, int listen_first);   /* half duplex, or as ANS_V23_OPT_REV says;
                                                   listen_first: a fallback, no turn before the
                                                   caller is heard */
void ans_start_v32(answer_t *a);
void ans_start_p2(answer_t *a);         /* modem/ans_v90.c */
void ans_v90_retrain(answer_t *a, int why);  /* a V.90 retrain is due (why: WHY_*): ANS_RETRAIN, or the end */
void ans_v34_cfg(const answer_t *a, v34ans_cfg *c);   /* modem/ans_v34.c */
void ans_start_v34(answer_t *a);
void ans_start_x2(answer_t *a);         /* modem/ans_x2.c */
void ans_start_k56(answer_t *a);        /* modem/ans_k56.c */
void ans_start_hst_wait(answer_t *a);   /* modem/ans_hst.c: ANSam over, no CM, no AA */
void ans_start_hst(answer_t *a, int det); /* the detector fired (HST_DET_450 / HST_DET_300) */
void ans_start_qc(answer_t *a);         /* modem/ans_qc.c: V.8 took a QC1a (V8A_RES_QC) */
void ans_start_qc2(answer_t *a, int wxyz, int lapm);  /* modem/ans_qc.c: V.8bis heard a QC2a (V8B_RES_QC2A) */
/* HST through the V.42 XID (modem/ans_hst.c): the mailbox opened at V.22bis
 * CONNECTED (zeroed, the pump's fields filled); the switch at the commit */
void ans_hst_xid_open(answer_t *a);
void ans_start_hst_xid(answer_t *a);
/* this call may become HST through the XID: the three mode bits, V.22bis at 2400 */
static inline int ans_hst_xid(const answer_t *a)
{
    const unsigned m = ANS_MODE_HST | ANS_MODE_HST_LINKED | ANS_MODE_HST_XID;
    return (a->cfg.modes & m) == m && a->modulation == ANS_MOD_V22BIS;
}

#endif
