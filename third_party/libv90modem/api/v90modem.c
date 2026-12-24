/* libv90modem: the public API (include/v90modem.h) over the modem, V.14 and
 * V.42 code. A thin layer: it maps the configuration, runs the modem one
 * sample at a time exactly as the code underneath expects, and reads its
 * state after every sample to report changes. Nothing here touches the
 * signal path. */
#include <stdlib.h>
#include <stddef.h>
#include <string.h>
#pragma GCC visibility push(default)
#include "../include/v90modem.h"
#pragma GCC visibility pop
#include "v90modem_priv.h"
#include "v90modem_fields.h"
#include "v90modem_diag.h"
#include "v90m_spec.h"
#include "../modem/pcmenc.h"
#include "../modem/v14.h"
#include "../modem/qc.h"
#include "../modem/ans_scheme.h"
#include "../modem/sup34.h"
#include "../v90/v90_pcm.h"

/* the public numbers are the internal ones (checked at compile time) */
#define SAME(a, b) ((int)(a) == (int)(b))
typedef char v90m_check_conn[(SAME(V90M_CONN_V21, ANS_MOD_V21) && SAME(V90M_CONN_V22, ANS_MOD_V22) && SAME(V90M_CONN_V22BIS, ANS_MOD_V22BIS)
                              && SAME(V90M_CONN_V90, ANS_MOD_V90) && SAME(V90M_CONN_V34, ANS_MOD_V34) && SAME(V90M_CONN_V32BIS, ANS_MOD_V32BIS)
                              && SAME(V90M_CONN_V92, ANS_MOD_V92) && SAME(V90M_CONN_BELL103, ANS_MOD_BELL103)
                              && SAME(V90M_CONN_BELL212A, ANS_MOD_BELL212A) && SAME(V90M_CONN_X2, ANS_MOD_X2)
                              && SAME(V90M_CONN_K56FLEX, ANS_MOD_K56) && SAME(V90M_CONN_HST, ANS_MOD_HST)
                              && SAME(V90M_CONN_V23, ANS_MOD_V23) && SAME(V90M_CONN_VFC, ANS_MOD_VFC)) ? 1 : -1];
typedef char v90m_check_ec[(SAME(V90M_EC_DETECT, V42EC_DETECT) && SAME(V90M_EC_ESTABLISH, V42EC_ESTABLISH) && SAME(V90M_EC_CONNECTED, V42EC_CONNECTED)
                            && SAME(V90M_EC_ASYNC, V42EC_ASYNC) && SAME(V90M_EC_RELEASING, V42EC_RELEASING) && SAME(V90M_EC_DISCONNECTED, V42EC_DISCONNECTED)
                            && SAME(V90M_EC_R_LOCAL, V42LAPM_R_LOCAL) && SAME(V90M_EC_R_NEGOTIATION, V42LAPM_R_NEGOTIATION)
                            && SAME(V90M_EC_R_NO_EC, V42EC_R_NO_EC) && SAME(V90M_EC_R_NO_SABME, V42EC_R_NO_SABME)
                            && SAME(V90M_EC_COMP_V42BIS, V42EC_COMP_V42BIS) && SAME(V90M_EC_COMP_V44, V42EC_COMP_V44)
                            && SAME(V90M_EC_COMP_MNP5, V42EC_COMP_MNP5)
                            && SAME(V90M_COMP_AUTO, V42COMP_AUTO) && SAME(V90M_COMP_ALWAYS, V42COMP_ALWAYS) && SAME(V90M_COMP_NEVER, V42COMP_NEVER)
                            && SAME(V90M_BRK_DESTRUCTIVE_EXPEDITED, V42_BRK_DESTRUCTIVE_EXPEDITED)
                            && SAME(V90M_BRK_NONDESTRUCTIVE_EXPEDITED, V42_BRK_NONDESTRUCTIVE_EXPEDITED)) ? 1 : -1];

/* the strictest alignment any member can need: where a v90m_align lands
 * after a char */
typedef struct { char c; v90m_align u; } v90m_align_probe;
#define V90M_ALIGN offsetof(v90m_align_probe, u)
static int aligned(const void *p) { return ((uintptr_t)p % V90M_ALIGN) == 0; }
static void seterr(int *err, int e) { if (err) *err = e; }

/* the header's numbers as "MAJOR.MINOR.PATCH" (make check-version holds
 * them to the Makefile's VERSION) */
#define V90M_STR_(x) #x
#define V90M_STR(x)  V90M_STR_(x)
const char *v90m_version(void)
{
    return V90M_STR(V90M_VERSION_MAJOR) "." V90M_STR(V90M_VERSION_MINOR) "." V90M_STR(V90M_VERSION_PATCH);
}

uint8_t v90m_g711_encode(int alaw, int16_t linear) { return pcm_encode(alaw != 0, linear); }
int16_t v90m_g711_decode(int alaw, uint8_t codeword) { return (int16_t)v90_octet_linear(alaw != 0, codeword); }

/* ------------------------------------------------------------------ modem */
/* the decision records (0.9.0, #23 stage 1): an engine's note (supnote_t)
 * as the API read it at the end of a block, with the line as measured
 * then and the host's link counts */
#define DEC_Q 4
typedef struct {
    uint8_t  have, pad[3];
    int32_t  peer_busy;
    uint32_t i_sent, i_again, rej_sent, rej_got, bad, t401;
} dec_link_t;
typedef struct {
    uint32_t seq;
    uint8_t  rule, action, cause, mod;      /* SUPR_*, SUPA_*, CEV_*, V90M_CONN_* */
    uint16_t to100;
    uint8_t  b1, shadow;     /* shadow: the supervisor's own (stage 2) */
    int32_t  rx_bps, tx_bps;
    sup_meas_t meas;
    dec_link_t link;
} dec_rec_t;
typedef char dec_check_names[((int)SUPA_GIVE_UP == (int)V90M_ACT_GIVE_UP && (int)SUPA_RENEG_SAME == (int)V90M_ACT_RENEG_SAME
                              && SUP_EV_STEP == V90M_EVID_STEP && SUP_EV_B1_BAD == V90M_EVID_B1_BAD
                              && SUP_EV_FRAMES == V90M_EVID_FRAMES && SUP_EV_HOST_SLIP == V90M_EVID_HOST_SLIP
                              && SUP_EV_TX_SLIP == V90M_EVID_TX_SLIP && SUP_EV_ECHO_MOVED == V90M_EVID_ECHO_MOVED
                              && CEV_B1 == (int)V90M_CAUSE_B1 && CEV_RATE_UP == (int)V90M_CAUSE_RATE_UP
                              && CEV_TX_AGAIN == (int)V90M_CAUSE_TX_AGAIN && CEV_EC_SILENT == (int)V90M_CAUSE_EC_SILENT
                              && CEV_FRAMES == (int)V90M_CAUSE_RX_FRAMES && SUP_NA == V90M_NA) ? 1 : -1];

#define SNR_STEP 25     /* calls of keep_measures, one each 128 samples: 0.4 s */
#define SNR_WAS  8
struct v90m {
    v90m_cfg cfg;
    uint8_t  owned;             /* from v90m_create: v90m_destroy frees it */
    neg_track_t neg;            /* v90m_get_negotiation. With owned, the 4 octets an int owned took:
                                   struct v90m must not grow (v90m_mem_size() is pinned) */
    /* what the last sample left, to report changes */
    uint8_t  was_connected, was_moving, was_ended;
    uint8_t  busy;              /* inside v90m_process_*: a callback may be running */
    uint8_t  dead;              /* v90m_destroy came from a callback: stop after this sample */
    uint8_t  reneg_pending;     /* data stopped, not in a retrain: counts when it moves again, becomes
                                   a retrain, or the call ends other than by a cleardown; 0 none,
                                   else who began it (CEV_*, modem/callev.h: never 0) */
    uint8_t  meas_tick;         /* samples since the SNR and round trip were last kept */
    uint8_t  was_mod;           /* V90M_CONN_* (they fit 8 bits) */
    int      was_tx, was_rx;
    unsigned renegotiations;
    int16_t  last_snr, last_rtd;    /* the last measured while data moves; -1 before the first */
    int16_t  snr_was[SNR_WAS];      /* last_snr as it was, one each SNR_STEP, the latest first; -1 none:
                                       for a call that ends with the signal lost (snr_before) */
    uint8_t  snr_n;                 /* keep_measures' calls since the last */
    diag_track_t diag;          /* v90m_get_diag: as the last sample before the end left it */
    uint8_t  data_reached;      /* data moved both ways this call (v90m_get_diag) */
    v90m_ec_t *hst_ec;          /* the endpoint linked to us for HST (v90m_ec_link_hst), NULL none:
                                   the link is two-way, so either side can end it */
    uint32_t reneg_at;          /* v90m_get_restarts' clock where reneg_pending's stop came (last
                                   before u: on 32-bit targets in the pad before it) */
    uint8_t  k56_ran;           /* answering: K56flex's start-up (u.a.u.k56) has run this call:
                                   v90m_get_k56's 0.8.0 fields (0.8.0; on x86-64 in the pad
                                   before u) */
    uint8_t  spec_cut_set;      /* (0.8.11) spec_cut below is set */
    struct {                    /* the host's line events (v90m_line_gap ...; 0.8.0) */
        uint32_t gap_first;     /* calling: the host's fill with LINE_GAP_LEAD before it and */
        uint32_t gap_len;       /* LINE_GAP_TAIL after, in the modem's count (ev.now); 0: none */
        v90m_line_events n;     /* the reports taken */
    } line;
    /* the start-up spectrograms (v90m_spec_attach; 0.8.11; spec_cut_set in the pad after
     * k56_ran): v90m_mem_size 24 more on x86-64, 16 on 32-bit ARM */
    uint32_t spec_cut;          /* with spec_cut_set: the call time of the first sample never
                                   fed (data mode's or the end's: after() sets it) */
    v90m_spec_t *spec_rx, *spec_tx;    /* fed at the end of each block, NULL none */
    sup_t    sup;               /* the link supervisor's measurements (0.9.0, #23 stage 1) and,
                                   in shadow, its policy (stage 2) */
    struct {                    /* its decision records (v90m_get_decision) */
        dec_rec_t q[DEC_Q];
        uint8_t  head, n;       /* the oldest's slot; how many wait */
        uint8_t  src;           /* the note last read (src_of), 0 none */
        uint8_t  last;          /* its seq as last seen */
        uint32_t seq;           /* decisions this call */
        uint32_t sseq;          /* the supervisor's shadow decisions this call (stage 2; its
                                   note's seq moves on with each: their low 8 bits match) */
        dec_link_t link;        /* the host's last v90m_link_report */
    } dec;
    union { answer_t a; orig_t o; } u;     /* by cfg.role */
};

#define ORIGINATING(m) ((m)->cfg.role == V90M_ROLE_ORIGINATE)
#define V90M_MOD_ALL  (V90M_MOD_V21 | V90M_MOD_V22 | V90M_MOD_V32BIS | V90M_MOD_V34 | V90M_MOD_V90 | V90M_MOD_V92 \
                       | V90M_MOD_BELL103 | V90M_MOD_BELL212A | V90M_MOD_X2 | V90M_MOD_K56 | V90M_MOD_HST | V90M_MOD_V23 | V90M_MOD_V32TERBO \
                       | V90M_MOD_VFC)
/* the defaults: all but V.92, Bell (which would change what a caller
 * without V.8 hears from us after 4 s), x2, K56flex, HST, V.23, V.32terbo and V.FC */
#define V90M_MOD_DEFAULT (V90M_MOD_ALL & ~(V90M_MOD_V92 | V90M_MOD_BELL103 | V90M_MOD_BELL212A | V90M_MOD_X2 | V90M_MOD_K56 \
                                          | V90M_MOD_HST | V90M_MOD_V23 | V90M_MOD_V32TERBO | V90M_MOD_VFC))
/* what the calling side can do: all (V.90 and V.92 as their
 * analogue modem; x2 and K56flex as their client, 0.8.0; V.FC, 0.9.0; HST
 * through the V.42 XID of a V.22bis call, 0.9.0, #66) */
#define V90M_MOD_ORIG V90M_MOD_ALL
/* options valid in .options only (0.9.0: bits 16 and up being all taken, so one below them that no modulation uses) */
#define V90M_OPTS_FIELD (V90M_OPT_NO_V8 | V90M_OPT_HST_FWD_FULL | V90M_OPT_HST_FULL_LEVEL | V90M_OPT_DECISION_EVENTS \
                         | V90M_OPT_ECHO_SEARCH | V90M_OPT_NO_ECHO_SEARCH | V90M_OPT_V32_SLIP_REPAIR | V90M_OPT_RETRAIN_CLEAN \
                         | V90M_OPT_V92_RATE_UP | V90M_OPT_V90_SLIP_REPAIR | V90M_OPT_HST_ADAPT \
                         | V90M_OPT_CLICK_RENEG \
                         | V90M_OPT_UP_SLIP_REPAIR | V90M_OPT_NO_VFC_WEBTV_T1 | V90M_OPT_V92_UP_LC \
                         | V90M_OPT_V23_EARLY)
/* the option bits (bits 16 and up) */
#define V90M_OPTS (V90M_OPT_V34_TX_CAP | V90M_OPT_K56_V2_ONLY | V90M_OPT_K56_V1 | V90M_OPT_NO_QC \
                   | V90M_OPT_NEG_EVENTS | V90M_OPT_X2_SERVER_RETRAIN | V90M_OPT_X2_ALAW | V90M_OPT_X2_UP31200 \
                   | V90M_OPT_K56_REAL | V90M_OPT_K56_V1_NO_TRN1B | V90M_OPT_K56_ALAW | V90M_OPT_HST_XID \
                   | V90M_OPT_V23_HALF | V90M_OPT_V23_CALLER_FWD | V90M_OPT_K56_58_60 | V90M_OPT_V34_NO_3429)

/* V.8's modes and PCM bits go out as the engines have them */
typedef char v90m_check_v8[(SAME(V90M_V8_V34, V8_MOD_V34) && SAME(V90M_V8_V34HD, V8_MOD_V34HD) && SAME(V90M_V8_V32, V8_MOD_V32)
                            && SAME(V90M_V8_V22, V8_MOD_V22) && SAME(V90M_V8_V17, V8_MOD_V17) && SAME(V90M_V8_V29, V8_MOD_V29)
                            && SAME(V90M_V8_V27TER, V8_MOD_V27TER) && SAME(V90M_V8_V26TER, V8_MOD_V26TER)
                            && SAME(V90M_V8_V26BIS, V8_MOD_V26BIS) && SAME(V90M_V8_V23, V8_MOD_V23)
                            && SAME(V90M_V8_V23HD, V8_MOD_V23HD) && SAME(V90M_V8_V21, V8_MOD_V21)
                            && SAME(V90M_V8_PCM_ANALOG, V8_PCM_ANALOG) && SAME(V90M_V8_PCM_DIGITAL, V8_PCM_DIGITAL)
                            && SAME(V90M_V8_PCM_V91, V8_PCM_V91)) ? 1 : -1];

typedef char v90m_check_orig[(SAME(ORIG_MOD_V21, ANS_MOD_V21) && SAME(ORIG_MOD_V22, ANS_MOD_V22) && SAME(ORIG_MOD_V22BIS, ANS_MOD_V22BIS)
                              && SAME(ORIG_MOD_V32BIS, ANS_MOD_V32BIS) && SAME(ORIG_MOD_V34, ANS_MOD_V34)
                              && SAME(ORIG_MOD_V90, ANS_MOD_V90) && SAME(ORIG_MODE_V90, ANS_MODE_V90)
                              && SAME(ORIG_MOD_V92, ANS_MOD_V92) && SAME(ORIG_MODE_V92, ANS_MODE_V92)
                              && SAME(ORIG_MOD_BELL103, ANS_MOD_BELL103) && SAME(ORIG_MODE_BELL103, ANS_MODE_BELL103)
                              && SAME(ORIG_MOD_BELL212A, ANS_MOD_BELL212A) && SAME(ORIG_MODE_BELL212A, ANS_MODE_BELL212A)
                              && SAME(ORIG_MOD_X2, ANS_MOD_X2) && SAME(ORIG_MODE_X2, ANS_MODE_X2)
                              && SAME(ORIG_MODE_K56, ANS_MODE_K56) && SAME(ORIG_MOD_K56, ANS_MOD_K56)
                              && SAME(ORIG_MOD_V23, ANS_MOD_V23) && SAME(ORIG_MOD_VFC, ANS_MOD_VFC)
                              && SAME(ORIG_MOD_HST, ANS_MOD_HST) && SAME(ORIG_MODE_HST, ANS_MODE_HST)
                              && SAME(ORIG_V23_OPT_HALF, ANS_V23_OPT_HALF)
                              && SAME(ORIG_V23_OPT_REV, ANS_V23_OPT_REV) && SAME(ORIG_V23_OPT_600, ANS_V23_OPT_600)) ? 1 : -1];

void v90m_cfg_default(v90m_cfg *cfg)
{
    if (!cfg) return;
    memset(cfg, 0, sizeof *cfg);
    cfg->role = V90M_ROLE_ANSWER;
    cfg->modulations = V90M_MOD_DEFAULT;
    cfg->tx_level = 3000;
    cfg->echo_delay = -1;
}

static int check_cfg(const v90m_cfg *c)
{
    if (c->role != V90M_ROLE_ANSWER && c->role != V90M_ROLE_ORIGINATE) return V90M_EINVAL;
    if (c->modulations & ~(V90M_MOD_ALL | V90M_OPTS)) return V90M_EINVAL;
    if (c->options & ~(uint32_t)(V90M_OPTS | V90M_OPTS_FIELD)) return V90M_EINVAL;     /* 0.8.0: the options' own field */
    if (c->max_tx_code < 0 || c->max_tx_code > 31 || c->tx_level < 0 || c->tx_level > V90M_TX_LEVEL_MAX
        || c->max_down_bps < 0 || c->max_up_bps < 0 || c->echo_delay < -1
        || c->k56_shift < 0 || c->k56_shift > 23
        || (c->qc_level_db10 && c->qc_level_db10 != -95 && c->qc_level_db10 != -120
            && c->qc_level_db10 != -150 && c->qc_level_db10 != -180))
        return V90M_EINVAL;
    if (!(c->modulations & V90M_MOD_ALL)) return V90M_EINVAL;
    /* V.92 is V.90's start-up with PCM upstream on top, in either role */
    if ((c->modulations & V90M_MOD_V92) && !(c->modulations & V90M_MOD_V90)) return V90M_ENOTSUP;
    /* x2's upstream is V.34, in either role */
    if ((c->modulations & V90M_MOD_X2) && !(c->modulations & V90M_MOD_V34)) return V90M_ENOTSUP;
    /* K56flex's upstream is V.34 too, in either role */
    if ((c->modulations & V90M_MOD_K56) && !(c->modulations & V90M_MOD_V34)) return V90M_ENOTSUP;
    /* V.32terbo is V.32bis's start-up with two more rates, in either role */
    if ((c->modulations & V90M_MOD_V32TERBO) && !(c->modulations & V90M_MOD_V32BIS)) return V90M_ENOTSUP;
    /* no V.8 answering needs a start-up of a caller without V.8 to answer */
    if (c->role == V90M_ROLE_ANSWER && (c->options & V90M_OPT_NO_V8)
        && !(c->modulations & (V90M_MOD_V21 | V90M_MOD_V22 | V90M_MOD_V32BIS | V90M_MOD_BELL103 | V90M_MOD_V23 | V90M_MOD_HST)))
        return V90M_EINVAL;
    if (c->role == V90M_ROLE_ORIGINATE) {
        if (!(c->modulations & V90M_MOD_ORIG)) return V90M_ENOTSUP;
        if (c->modulations & ~(V90M_MOD_ORIG | V90M_OPTS)) return V90M_ENOTSUP;     /* the options: ignored */
        /* V.92 is V.90's start-up with PCM upstream on top */
        if ((c->modulations & V90M_MOD_V92) && !(c->modulations & V90M_MOD_V90)) return V90M_ENOTSUP;
        /* calling, HST comes through a V.22bis call's XID (#66) */
        if ((c->modulations & V90M_MOD_HST) && !(c->modulations & V90M_MOD_V22)) return V90M_ENOTSUP;
    } else {
        /* answering, Bell 212A is the fallback of the V.22 answerer */
        if ((c->modulations & V90M_MOD_BELL212A) && !(c->modulations & V90M_MOD_V22)) return V90M_ENOTSUP;
        /* x2's and K56flex's upstream is V.34 from 2400 bit/s: a lower ceiling
         * leaves the client no rate after the point of no return */
        if ((c->modulations & (V90M_MOD_X2 | V90M_MOD_K56)) && c->max_up_bps > 0 && c->max_up_bps < 2400) return V90M_EINVAL;
    }
    return V90M_OK;
}

/* RW_DSP_MODES: restrict the V.8 menu (the low 16 bits, the V8_MOD_* space
 * per orig.h) to what a hostile packet bearer can actually carry: V.34's
 * phase-3 training needs seconds of clean audio, V.23's FSK does not.
 * Unset, or zero, means no change. Bits above 0xFFFF are the ORIG_MODE
 * and ANS_MODE flags, which must survive untouched. */
static unsigned mask_modes(unsigned modes)
{
    const char *m = getenv("RW_DSP_MODES");
    unsigned long mv;
    if (!m || !*m) return modes;
    mv = strtoul(m, NULL, 0);
    if (!mv) return modes;
    
    return (modes & ~0xFFFFu) | ((modes & 0xFFFFu) & (unsigned)mv);
}

static unsigned modes_of(unsigned mods)
{
    unsigned m = 0;
    if (mods & V90M_MOD_V21) m |= V8_MOD_V21;
    if (mods & V90M_MOD_V22) m |= V8_MOD_V22;
    if (mods & V90M_MOD_V32BIS) m |= V8_MOD_V32;
    if (mods & V90M_MOD_V34) m |= V8_MOD_V34;
    if (mods & V90M_MOD_V90) m |= ANS_MODE_V90;
    if (mods & V90M_MOD_V92) m |= ANS_MODE_V92;
    if (mods & V90M_MOD_BELL103) m |= ANS_MODE_BELL103;
    if (mods & V90M_MOD_BELL212A) m |= ANS_MODE_BELL212A;
    if (mods & V90M_MOD_X2) m |= ANS_MODE_X2;
    if (mods & V90M_MOD_K56) m |= ANS_MODE_K56;
    if (mods & V90M_MOD_HST) m |= ANS_MODE_HST;
    if (mods & V90M_MOD_V23) {
        /* V.8 offers the one way of V.23 asked for */
        m |= (mods & V90M_OPT_V23_HALF) ? V8_MOD_V23HD : V8_MOD_V23;
    }
    return m;
}

/* every option is above the modulations' 16 bits: options join .modulations
 * there without touching a modulation */
typedef char v90m_check_opts_high[(V90M_OPTS & 0xFFFFu) == 0 && (V90M_MOD_ALL & ~0xFFFFu) == 0 ? 1 : -1];
/* the options in .options alone (0.9.0): below bit 16. The supervisor's
 * (0x2000) is no modulation's either (in .modulations it is V90M_EINVAL),
 * and clashes with no other option; nor do the echo search's (0x0400,
 * V90M_MOD_HST in .modulations) and its off switch (0x0002, #69,
 * V90M_MOD_V22), the V.32 slip watch's (0x1000, V90M_MOD_V32TERBO), the
 * training watch's (0x0040, V90M_MOD_BELL103), the V.90 slip watch's
 * (0x0200, V90M_MOD_K56), HST's forward ceiling's (0x0080,
 * V90M_MOD_BELL212A), the upstream slip watch's (0x0100, V90M_MOD_X2) and
 * V.FC's WebTV training off (0x0001, V90M_MOD_V21) */
typedef char v90m_check_opts_field[(V90M_OPTS_FIELD & ~0xFFFFu) == 0 && (V90M_OPT_DECISION_EVENTS & V90M_MOD_ALL) == 0
                                   && (V90M_OPT_DECISION_EVENTS & (V90M_OPTS | (V90M_OPTS_FIELD & ~V90M_OPT_DECISION_EVENTS))) == 0
                                   && (V90M_OPT_ECHO_SEARCH & (V90M_OPTS | (V90M_OPTS_FIELD & ~V90M_OPT_ECHO_SEARCH))) == 0
                                   && (V90M_OPT_NO_ECHO_SEARCH & (V90M_OPTS | (V90M_OPTS_FIELD & ~V90M_OPT_NO_ECHO_SEARCH))) == 0
                                   && (V90M_OPT_V32_SLIP_REPAIR & (V90M_OPTS | (V90M_OPTS_FIELD & ~V90M_OPT_V32_SLIP_REPAIR))) == 0
                                   && (V90M_OPT_RETRAIN_CLEAN & (V90M_OPTS | (V90M_OPTS_FIELD & ~V90M_OPT_RETRAIN_CLEAN))) == 0
                                   && (V90M_OPT_V92_RATE_UP & (V90M_OPTS | (V90M_OPTS_FIELD & ~V90M_OPT_V92_RATE_UP))) == 0
                                   && (V90M_OPT_V90_SLIP_REPAIR & (V90M_OPTS | (V90M_OPTS_FIELD & ~V90M_OPT_V90_SLIP_REPAIR))) == 0
                                   && (V90M_OPT_HST_ADAPT & (V90M_OPTS | (V90M_OPTS_FIELD & ~V90M_OPT_HST_ADAPT))) == 0
                                   && (V90M_OPT_CLICK_RENEG & (V90M_OPTS | (V90M_OPTS_FIELD & ~V90M_OPT_CLICK_RENEG))) == 0
                                   && (V90M_OPT_UP_SLIP_REPAIR & (V90M_OPTS | (V90M_OPTS_FIELD & ~V90M_OPT_UP_SLIP_REPAIR))) == 0
                                   && (V90M_OPT_NO_VFC_WEBTV_T1 & (V90M_OPTS | (V90M_OPTS_FIELD & ~V90M_OPT_NO_VFC_WEBTV_T1))) == 0
                                   && (V90M_OPT_V92_UP_LC & (V90M_OPTS | (V90M_OPTS_FIELD & ~V90M_OPT_V92_UP_LC))) == 0
                                   ? 1 : -1];
/* answer_cfg.level is an int16_t (0.9.0, #31: its other half became
 * v8_opts' upper eight bits), and the configuration's check holds tx_level
 * to V90M_TX_LEVEL_MAX; ANS_V8_OPT_* fit those 16 bits */
typedef char v90m_check_level[V90M_TX_LEVEL_MAX <= INT16_MAX && (ANS_V8_OPT_V92_RATE_UP & ~0xFFFFu) == 0
                                 && (ANS_V8_OPT_NO_VFC_WEBTV_T1 & ~0xFFFFu) == 0
                                 && (ANS_V8_OPT_UP_SLIP & ~0xFFFFu) == 0 && (ANS_V8_OPT_V92_UP_LC & ~0xFFFFu) == 0 ? 1 : -1];

/* V.23's way, answer_cfg / orig_cfg .v23_opts (ANS_V23_OPT_*, the same
 * numbers as ORIG_V23_OPT_*): half duplex, turned round, and mode 1
 * (include/v90modem.h, above V90M_OPT_V23_HALF): the ceiling of
 * the forward channel's direction under 1200 bit/s. max_down caps what we
 * send, max_up what we receive, in either role */
static uint8_t v23_opts_of(const v90m_cfg *cfg)
{
    int caller = cfg->role == V90M_ROLE_ORIGINATE, rev = (cfg->modulations & V90M_OPT_V23_CALLER_FWD) != 0;
    int c;
    if (!(cfg->modulations & V90M_MOD_V23)) return 0;
    if (cfg->modulations & V90M_OPT_V23_HALF) {
        c = cfg->max_down_bps;
        if (cfg->max_up_bps > 0 && (c <= 0 || cfg->max_up_bps < c)) c = cfg->max_up_bps;
    } else c = caller == rev ? cfg->max_down_bps : cfg->max_up_bps;     /* do we send the forward channel? */
    return (uint8_t)(((cfg->modulations & V90M_OPT_V23_HALF) ? ANS_V23_OPT_HALF : 0)
                     | (rev ? ANS_V23_OPT_REV : 0) | (c > 0 && c < 1200 ? ANS_V23_OPT_600 : 0));
}

/* A host monitoring the carrier can leave the bit pump unconnected. */
static int idle_bit(void *user) { (void)user; return 1; }
static void discard_bit(void *user, int bit) { (void)user; (void)bit; }

/* a checked cfg into m, whatever m held but owned */
static void setup(v90m_t *m, const v90m_cfg *cfg_in)
{
    /* the options from their own field (0.8.0) joined with any still in
     * .modulations: everything below reads them from .modulations */
    v90m_cfg c = *cfg_in;
    const v90m_cfg *cfg = &c;
    uint8_t owned = m->owned;
    if (!c.getbit) c.getbit = idle_bit;
    if (!c.putbit) c.putbit = discard_bit;
    c.modulations |= (unsigned)(c.options & 0xFFFF0000u);     /* (check_cfg took no other bit) */
    /* the code underneath expects zeroed memory before answer_init */
    memset(m, 0, sizeof *m);
    m->owned = owned;
    m->cfg = *cfg;
    m->last_snr = m->last_rtd = -1;
    { int i; for (i = 0; i < SNR_WAS; i++) m->snr_was[i] = -1; }
    sup_init(&m->sup);
    if (ORIGINATING(m)) {
        orig_cfg oc;
        memset(&oc, 0, sizeof oc);
        oc.level = cfg->tx_level;
        oc.modes = mask_modes(modes_of(cfg->modulations));
        oc.v23_opts = v23_opts_of(cfg);
        /* HST's options, as answering (#66) */
        if (cfg->options & V90M_OPT_HST_FWD_FULL) oc.hst_opts |= ORIG_HST_OPT_FWD_FULL;
        if (cfg->options & V90M_OPT_HST_FULL_LEVEL) oc.hst_opts |= ORIG_HST_OPT_FULL_LEVEL;
        if (cfg->options & V90M_OPT_HST_ADAPT) oc.hst_opts |= ORIG_HST_OPT_ADAPT;
        oc.send_ci = cfg->send_ci != 0;
        /* V.32bis: one rate both ways, the lower ceiling */
        oc.max_bps = cfg->max_down_bps;
        if (cfg->max_up_bps > 0 && (oc.max_bps <= 0 || cfg->max_up_bps < oc.max_bps)) oc.max_bps = cfg->max_up_bps;
        /* V.34: max_down caps what we send, max_up what we receive (as answering);
         * V.90 likewise: max_down the V.34 upstream, max_up the PCM downstream */
        oc.max_tx_bps = cfg->max_down_bps; oc.max_rx_bps = cfg->max_up_bps;
        oc.echo_delay = cfg->echo_delay;
        /* V.34 sends codec values, as the answering side's does */
        oc.law = cfg->alaw ? 2 : 1;
        /* the options with a calling meaning (docs/api.md) */
        if (cfg->modulations & V90M_OPT_X2_ALAW) oc.opts |= X2C_OPT_ALAW;
        if (cfg->modulations & V90M_OPT_X2_UP31200) oc.opts |= X2C_OPT_UP31200;
        if (cfg->modulations & V90M_OPT_K56_V1) oc.opts |= K56C_OPT_V1;
        if (cfg->modulations & V90M_OPT_K56_ALAW) oc.opts |= K56C_OPT_ALAW;
        if (cfg->modulations & V90M_OPT_K56_58_60) oc.opts |= K56C_OPT_58_60;
        if (cfg->modulations & V90M_OPT_V34_NO_3429) oc.opts |= ORIG_OPT_V34_NO_3429;
        if (cfg->modulations & V90M_MOD_V32TERBO) oc.opts |= ORIG_OPT_V32TERBO;
        if (!(cfg->options & V90M_OPT_NO_ECHO_SEARCH)) oc.opts |= ORIG_OPT_ECHO_SEARCH;   /* (#69: on unless NO; ECHO_SEARCH redundant) */
        if (cfg->options & V90M_OPT_V32_SLIP_REPAIR) oc.opts |= ORIG_OPT_V32_SLIP;
        if (cfg->options & V90M_OPT_RETRAIN_CLEAN) oc.opts |= ORIG_OPT_RETRAIN_CLEAN;
        if (cfg->modulations & V90M_MOD_VFC) oc.opts |= ORIG_OPT_VFC;
        if (cfg->options & V90M_OPT_V90_SLIP_REPAIR) oc.opts |= ORIG_OPT_V90_SLIP;
        if (cfg->options & V90M_OPT_CLICK_RENEG) oc.opts |= ORIG_OPT_CLICK_RENEG;
        if (cfg->options & V90M_OPT_UP_SLIP_REPAIR) oc.opts |= ORIG_OPT_UP_SLIP;
        oc.getbit = cfg->getbit;
        oc.putbit = cfg->putbit;
        oc.user = cfg->user;
        orig_init(&m->u.o, &oc);
    } else {
        answer_cfg ac;
        memset(&ac, 0, sizeof ac);
        ac.level = (int16_t)cfg->tx_level;   /* (v90m_check_level) */
        ac.modes = mask_modes(modes_of(cfg->modulations));
        ac.v23_opts = v23_opts_of(cfg);
        if ((cfg->options & V90M_OPT_V23_EARLY) && (cfg->modulations & V90M_MOD_V23)) ac.v23_opts |= ANS_V23_OPT_EARLY;
        /* HST under a ceiling below its lowest rate (4800): not offered,
         * the modem answers as without it (include/v90modem.h) */
        if (cfg->max_down_bps > 0 && cfg->max_down_bps < 4800) ac.modes &= ~ANS_MODE_HST;
        if (cfg->modulations & V90M_OPT_V34_TX_CAP) ac.modes |= ANS_MODE_V34_TX_CAP;
        if (cfg->modulations & V90M_OPT_K56_V2_ONLY) ac.modes |= ANS_MODE_K56_V2_ONLY;
        if (cfg->modulations & V90M_OPT_K56_V1) ac.modes |= ANS_MODE_K56_V1;
        if (cfg->modulations & V90M_OPT_K56_REAL) ac.k56_opts |= ANS_K56_OPT_REAL;
        if (cfg->modulations & V90M_OPT_K56_V1_NO_TRN1B) ac.k56_opts |= ANS_K56_OPT_V1_NO_TRN1B;
        if (cfg->modulations & V90M_OPT_K56_ALAW) ac.k56_opts |= ANS_K56_OPT_ALAW;
        if (cfg->modulations & V90M_OPT_K56_58_60) ac.k56_opts |= ANS_K56_OPT_58_60;
        if (cfg->modulations & V90M_OPT_NO_QC) ac.modes |= ANS_MODE_NO_QC;
        if (cfg->options & V90M_OPT_NO_V8) ac.v8_opts |= ANS_V8_OPT_NO_V8;
        if (cfg->options & V90M_OPT_HST_FWD_FULL) ac.v8_opts |= ANS_OPT_HST_FWD_FULL;
        if (cfg->options & V90M_OPT_HST_FULL_LEVEL) ac.v8_opts |= ANS_OPT_HST_FULL_LEVEL;
        if (cfg->options & V90M_OPT_HST_ADAPT) ac.v8_opts |= ANS_OPT_HST_ADAPT;
        if (!(cfg->options & V90M_OPT_NO_ECHO_SEARCH)) ac.v8_opts |= ANS_V8_OPT_V34_ECHO_SEARCH;   /* (as calling) */
        if (cfg->options & V90M_OPT_V32_SLIP_REPAIR) ac.v8_opts |= ANS_V8_OPT_V32_SLIP;
        if (cfg->options & V90M_OPT_RETRAIN_CLEAN) ac.v8_opts |= ANS_V8_OPT_RETRAIN_CLEAN;
        if (cfg->options & V90M_OPT_V92_RATE_UP) ac.v8_opts |= ANS_V8_OPT_V92_RATE_UP;
        if (cfg->options & V90M_OPT_UP_SLIP_REPAIR) ac.v8_opts |= ANS_V8_OPT_UP_SLIP;
        if (cfg->options & V90M_OPT_NO_VFC_WEBTV_T1) ac.v8_opts |= ANS_V8_OPT_NO_VFC_WEBTV_T1;
        if (cfg->options & V90M_OPT_V92_UP_LC) ac.v8_opts |= ANS_V8_OPT_V92_UP_LC;
        if (cfg->modulations & V90M_MOD_V32TERBO) ac.v8_opts |= ANS_V8_OPT_V32TERBO;
        if (cfg->modulations & V90M_MOD_VFC) ac.v8_opts |= ANS_V8_OPT_VFC;
        if (cfg->modulations & V90M_OPT_X2_SERVER_RETRAIN) ac.modes |= ANS_MODE_X2_SERVER_RT;
        if (cfg->modulations & V90M_OPT_X2_ALAW) ac.modes |= ANS_MODE_X2_ALAW;
        if (cfg->modulations & V90M_OPT_V34_NO_3429) ac.modes |= ANS_MODE_V34_NO_3429;
        /* HST through the V.42 XID: only with HST offered (after the
         * max_down_bps drop above) */
        if ((cfg->modulations & V90M_OPT_HST_XID) && (ac.modes & ANS_MODE_HST)) ac.modes |= ANS_MODE_HST_XID;
        ac.getbit = cfg->getbit;
        ac.putbit = cfg->putbit;
        ac.user = cfg->user;
        ac.rx_linear = cfg->codec_linear_rx != 0;
        ac.max_tx_code = cfg->max_tx_code;
        ac.qc_level_db10 = (int16_t)cfg->qc_level_db10;
        ac.k56_shift = (uint8_t)cfg->k56_shift;
        answer_init(&m->u.a, &ac);
        if (cfg->alaw) {
            /* the Phase 2 defaults with the law changed */
            p2d_cfg pc = m->u.a.p2cfg;
            pc.alaw = 1;
            answer_v90_cfg(&m->u.a, &pc);
        }
        answer_v90_line(&m->u.a, cfg->echo_delay, cfg->max_down_bps, cfg->max_up_bps);
        answer_x2_up31200(&m->u.a, (cfg->modulations & V90M_OPT_X2_UP31200) != 0);
    }
}

static void hst_drop_ec(v90m_t *m);
static void spec_end(v90m_t *m);

int v90m_set_legacy(v90m_t *m, v90m_conn mode)
{
    unsigned mods;
    if (!m) return V90M_EINVAL;
    if (m->busy || (ORIGINATING(m) ? (m->u.o.phase != ORIG_V8 || m->u.o.ev.now)
                                   : (m->u.a.phase != ANS_V8 || m->u.a.ev.now))) return V90M_ESTATE;
    mods = m->cfg.modulations & V90M_MOD_ALL;
    if (!((mode == V90M_CONN_V22 && mods == V90M_MOD_V22) ||
          (mode == V90M_CONN_V32 && mods == V90M_MOD_V32BIS) ||
          (mode == V90M_CONN_BELL212A && !ORIGINATING(m) && mods == (V90M_MOD_V22 | V90M_MOD_BELL212A))))
        return V90M_EINVAL;
    if (ORIGINATING(m)) m->u.o.cfg.opts = (m->u.o.cfg.opts & ~ORIG_OPT_V32_NR) | ORIG_OPT_LEGACY;
    else {
        m->u.a.cfg.v8_opts &= ~ANS_V8_OPT_V32_NR;
        m->u.a.cfg.v8_opts |= ANS_V8_OPT_LEGACY;
        if (mode == V90M_CONN_BELL212A) ans_start_v22(&m->u.a);
    }
    return V90M_OK;
}

int v90m_set_v32_uncoded(v90m_t *m)
{
    int rc;
    if (!m || (m->cfg.max_down_bps && m->cfg.max_down_bps < 9600)
           || (m->cfg.max_up_bps && m->cfg.max_up_bps < 9600)) return V90M_EINVAL;
    rc = v90m_set_legacy(m, V90M_CONN_V32);
    if (rc != V90M_OK) return rc;
    if (ORIGINATING(m)) m->u.o.cfg.opts |= ORIG_OPT_V32_NR;
    else m->u.a.cfg.v8_opts |= ANS_V8_OPT_V32_NR;
    return V90M_OK;
}

int v90m_reset(v90m_t *m, const v90m_cfg *cfg)
{
    int r;
    if (!m || !cfg) return V90M_EINVAL;
    /* from a callback: the block under way runs on the modem as it is */
    if (m->busy) return V90M_ESTATE;
    if ((r = check_cfg(cfg)) != V90M_OK) return r;
    hst_drop_ec(m);             /* a new call: the endpoint links again */
    spec_end(m);                /* a new call: the last one's record ends */
    setup(m, cfg);
    return V90M_OK;
}

size_t v90m_mem_size(void) { return sizeof(struct v90m); }

v90m_t *v90m_init(void *mem, size_t len, const v90m_cfg *cfg, int *err)
{
    v90m_t *m = mem;
    int r;
    if (!mem || !cfg || !aligned(mem)) { seterr(err, V90M_EINVAL); return NULL; }
    if (len < sizeof *m) { seterr(err, V90M_ENOMEM); return NULL; }
    if ((r = check_cfg(cfg)) != V90M_OK) { seterr(err, r); return NULL; }
    m->owned = 0;
    setup(m, cfg);
    seterr(err, V90M_OK);
    return m;
}

v90m_t *v90m_create(const v90m_cfg *cfg, int *err)
{
    v90m_t *m;
    int r;
    if (!cfg) { seterr(err, V90M_EINVAL); return NULL; }
    if ((r = check_cfg(cfg)) != V90M_OK) { seterr(err, r); return NULL; }
    if (!(m = malloc(sizeof *m))) { seterr(err, V90M_ENOMEM); return NULL; }
    m->owned = 1;
    setup(m, cfg);
    seterr(err, V90M_OK);
    return m;
}

void v90m_destroy(v90m_t *m)
{
    if (!m) return;
    hst_drop_ec(m);             /* the endpoint keeps no address of ours */
    spec_end(m);                /* frozen now, from a callback too: the block under way is not fed */
    /* from a callback: v90m_process_* ends the block and frees it */
    if (m->busy) { m->dead = 1; return; }
    if (m->owned) free(m);
}

/* the modem's state, on the side orig says (ORIGINATING(m)): a constant
 * where the role is known, as in after_answer and after_orig */
static int failed_of(const v90m_t *m, int orig) { return orig ? m->u.o.phase == ORIG_FAILED : m->u.a.phase == ANS_FAILED; }
static int connected_of(const v90m_t *m, int orig) { return orig ? m->u.o.connected : m->u.a.connected; }
static int moving_of(const v90m_t *m, int orig) { return orig ? orig_moving(&m->u.o) : answer_moving(&m->u.a); }
static int retraining_of(const v90m_t *m, int orig)
{
    if (orig) return orig_retraining(&m->u.o);
    return m->u.a.retraining;
}
static int mod_of(const v90m_t *m, int orig) { return orig ? m->u.o.modulation : m->u.a.modulation; }
static int tx_of(const v90m_t *m, int orig) { return orig ? m->u.o.bitrate : m->u.a.bitrate; }
static int rx_of(const v90m_t *m, int orig)
{
    if (orig) return m->u.o.rx_bitrate > 0 ? m->u.o.rx_bitrate : m->u.o.bitrate;
    return m->u.a.rx_bitrate > 0 ? m->u.a.rx_bitrate : m->u.a.bitrate;
}

static v90m_end end_of(const v90m_t *m)
{
    if (ORIGINATING(m)) {
        switch (m->u.o.phase == ORIG_FAILED ? m->u.o.end : ORIG_END_NONE) {
        case ORIG_END_NONE: return V90M_END_NONE;
        case ORIG_END_NO_TONE: return V90M_END_NO_ANSWER_TONE;
        case ORIG_END_NO_JM: return V90M_END_NO_JM;
        case ORIG_END_NO_COMMON: return V90M_END_NO_COMMON;
        case ORIG_END_LOST: return V90M_END_LOST;
        case ORIG_END_CLEARDOWN: return V90M_END_CLEARDOWN_FAR;
        case ORIG_END_HANGUP: return V90M_END_CLEARDOWN_OURS;
        case ORIG_END_RETRAIN: return V90M_END_RETRAIN_FAILED;
        case ORIG_END_X2_FAILED: return V90M_END_X2_FAILED;
        case ORIG_END_K56_FAILED: return V90M_END_K56_FAILED;
        case ORIG_END_HST_FAILED: return V90M_END_HST_FAILED;
        default: return V90M_END_FAILED;
        }
    } else {
        /* ANS_END_* in order */
        static const v90m_end ans_end[] = {
            V90M_END_NONE, V90M_END_FAILED, V90M_END_LOST, V90M_END_CLEARDOWN_FAR, V90M_END_CLEARDOWN_OURS,
            V90M_END_NO_COMMON, V90M_END_RETRAIN_FAILED, V90M_END_X2_FAILED, V90M_END_K56_FAILED,
            V90M_END_HST_FAILED
        };
        int e = answer_end(&m->u.a);
        return e >= 0 && e < (int)(sizeof ans_end / sizeof ans_end[0]) ? ans_end[e] : V90M_END_FAILED;
    }
}

static void event(v90m_t *m, v90m_event ev) { if (m->cfg.on_event && !m->dead) m->cfg.on_event(m->cfg.user, ev); }

/* the SNR and the round trip as the engine says (-1: not known now) */
static int snr_of(const v90m_t *m, int orig)
{
    return orig ? orig_snr_db10(&m->u.o) : m->u.a.connected ? answer_snr_db10(&m->u.a) : -1;
}
static int rtd_of(const v90m_t *m, int orig)
{
    return orig ? orig_rtd(&m->u.o) : m->u.a.connected ? answer_rtd(&m->u.a) : -1;
}
/* keep what is measured while connected, for the status after the end of the call */
static void keep_measures(v90m_t *m, int orig)
{
    int v = snr_of(m, orig);
    if (v >= 0) m->last_snr = v;
    if (++m->snr_n >= SNR_STEP) {
        m->snr_n = 0;
        for (v = SNR_WAS - 1; v > 0; v--) m->snr_was[v] = m->snr_was[v - 1];
        m->snr_was[0] = m->last_snr;
    }
    v = rtd_of(m, orig);
    if (v >= 0) m->last_rtd = v;
}

/* The signal was lost: what has been measured since it went (up to 2.65 s,
 * modem/linegone.h's 0.1 s and the canceller's leavings in it) is of
 * silence. The SNR of 2.8 to 3.2 s ago, or the oldest there is. */
static void snr_before(v90m_t *m)
{
    int i;
    for (i = SNR_WAS - 1; i >= 0; i--) if (m->snr_was[i] >= 0) { m->last_snr = m->snr_was[i]; return; }
}

/* the link supervisor's measurements (stage 1): while connected, at the
 * end of a block once SUP_TICK samples or more have passed since the last
 * (n of them), the receiver of the modulation in force and the rungs its
 * engine has (none for K56flex, which follows its client). Once a block,
 * not once a sample: a host's block of 80 is every 10 ms. The policy in
 * shadow (stage 2) for every pump but V.34, V.90 / V.92 and V.32bis /
 * V.32terbo, whose rules are the supervisor's own from stage 3
 * (modem/sup34.c, #26), stage 4 (modem/sup90d.c, sup90a.c, #27) and
 * stage 5 (modem/sup32.c, #28), and the V.92 answerer's PCM upstream,
 * whose are the supervisor's from the V.92 stage (modem/sup92d.c, #71) */
#define RUNGS_V34 (SUP_RUNG_RENEG_SAME | SUP_RUNG_RATE_DOWN | SUP_RUNG_RETRAIN | SUP_RUNG_RATE_UP | SUP_RUNG_GIVE_UP)
/* V.FC (#52, stage 7): giving up only. The rate is the start-up's for the
 * call (#72), below 14400 V.FC falls back by hanging up, and no retrain or
 * rate renegotiation with a rate is in any recording (vfc/README.md, "The
 * link supervisor"). The
 * policy shadows it (what it would have done: give up), and the engine's
 * own decision, the far carrier gone 1 s, is its note */
#define RUNGS_VFC SUP_RUNG_GIVE_UP
/* the V.92 answerer's PCM upstream: a step down, a retrain from the
 * lowest rate, the end of the call with the signal gone; and the rate-up
 * with V90M_OPT_V92_RATE_UP (#31) */
#define RUNGS_V92 (SUP_RUNG_RATE_DOWN | SUP_RUNG_RETRAIN | SUP_RUNG_GIVE_UP)
/* HST is not measured: its rules are the supervisor's own from stage 6
 * (modem/suphst.c, #51), asked by the engine, so there is nothing to
 * shadow; and the second of means over its receiver, which gives no more
 * than its SNR, cost 0.37 % of HST's data mode (cost-hst's hst.fwdhold).
 * Its decision records carry the measurements as none (SUP_NA) but the
 * receiver's own SNR and the time in data mode (dec_push, #66). Either
 * role (#66) */
static int sup_measured(const v90m_t *m) { return ORIGINATING(m) ? m->u.o.phase != ORIG_HST : m->u.a.phase != ANS_HST; }
static void sup_measure(v90m_t *m, int orig, int moving, uint32_t n)
{
    sup_meas_t r;
    int v, policy = 1;
    sup_raw_clear(&r);
    r.phase = moving ? SUP_PH_DATA : retraining_of(m, orig) ? SUP_PH_RETRAIN : SUP_PH_RENEG;
    r.tx_bps = tx_of(m, orig); r.rx_bps = rx_of(m, orig);
    if (orig) {
        const orig_t *o = &m->u.o;
        switch (orig_phase_now(o)) {
        case ORIG_V34: sup_from_v34up(&r, &o->e.v34.dx.up, o->e.v34.dx.cfg.sym_rate); r.rungs = RUNGS_V34;
                       sup34_measure(&r, &o->e.v34.dx); policy = 0; break;
        case ORIG_V90: sup_from_v90a(&r, &o->e.v90); r.rungs = RUNGS_V34; policy = 0; break;
        case ORIG_V32: sup_from_v32(&r, &o->e.leg.v32); r.rungs = RUNGS_V34; policy = 0; break;
        /* V.FC: as answering */
        case ORIG_VFC: sup_from_vfc(&r, &o->vfc.rx, o->vfc.rx_data_at >= 0, o->vfc.e_blocks * 20); r.rungs = RUNGS_VFC; break;
        default: break;
        }
    } else {
        const answer_t *a = &m->u.a;
        switch (a->phase) {
        case ANS_V34: sup_from_v34up(&r, &a->v34.dx.up, a->v34.dx.cfg.sym_rate); r.rungs = RUNGS_V34;
                      sup34_measure(&r, &a->v34.dx); policy = 0; break;
        case ANS_V90: sup_from_v34up(&r, &a->p34.up, a->p34.cfg.sym_rate); r.rungs = RUNGS_V34; policy = 0; break;
        case ANS_X2:  sup_from_v34up(&r, &a->u.x2.up, a->u.x2.sym_rate); r.rungs = SUP_RUNG_RETRAIN | SUP_RUNG_GIVE_UP; break;
        case ANS_K56: sup_from_v34up(&r, &a->u.k56.up, K56D_SYM_RATE); break;
        case ANS_V32: sup_from_v32(&r, &a->u.v32); r.rungs = RUNGS_V34; policy = 0; break;
        case ANS_V92: sup_from_v92d(&r, &a->u.v92);
                      r.rungs = (uint8_t)(RUNGS_V92 | (a->u.v92.cfg.rate_up ? SUP_RUNG_RATE_UP : 0)); policy = 0; break;
        case ANS_VFC: sup_from_vfc(&r, &a->u.vfc.rx, a->u.vfc.rx_data_at >= 0, a->u.vfc.e_blocks * 20); r.rungs = RUNGS_VFC; break;
        default: break;
        }
    }
    if (r.snr_db10 == SUP_NA && (v = snr_of(m, orig)) >= 0) r.snr_db10 = (int16_t)v;
    sup_tick(&m->sup, &r, n, m->line.n.gaps_host, m->line.n.slips_host + m->line.n.hints, policy);
}

/* the diagnostics after a sample that did not end the call */
static uint8_t iphase_of(const v90m_t *m, int orig) { return (uint8_t)(orig ? orig_phase_now(&m->u.o) : m->u.a.phase); }
static void diag_track(v90m_t *m, int orig)
{
    if (orig) {
        diag_track_orig(&m->diag, &m->u.o);
        neg_track_orig(&m->neg, &m->u.o, m->diag.sel);
    } else {
        diag_track_answer(&m->diag, &m->u.a);
        neg_track_answer(&m->neg, &m->u.a, m->diag.sel);
    }
}

/* the diagnostics after a sample, and V90M_EV_NEGOTIATION where the host
 * asked for it and something it reports changed before data mode (reached:
 * data_reached as it was before this sample) */
static inline void track(v90m_t *m, int orig, int reached)
{
    diag_track_t was;
    neg_track_t on;
    if (reached || !(m->cfg.modulations & V90M_OPT_NEG_EVENTS)) { diag_track(m, orig); return; }
    was = m->diag; on = m->neg;
    diag_track(m, orig);
    if (m->diag.phase != was.phase || m->diag.sel != was.sel || m->neg.trying != on.trying
        || m->neg.basis != on.basis || m->neg.flags != on.flags)
        event(m, V90M_EV_NEGOTIATION);
}

/* ---- the start-up spectrograms (v90m_spec_attach; 0.8.11). The privacy
 * rule: nothing from data mode on is ever fed. after() marks the call time
 * of the sample that reached data mode or ended the call (the first never
 * fed); the end of the block feeds the samples before it, then freezes
 * both and lets them go. Once marked, a call takes no new attach */
static void spec_cut(v90m_t *m, uint32_t t)
{
    if (m->spec_cut_set) return;
    m->spec_cut_set = 1;
    m->spec_cut = t;
}

/* freeze and let go of the attached ones */
static void spec_end(v90m_t *m)
{
    v90m_spec_freeze(m->spec_rx);
    v90m_spec_freeze(m->spec_tx);
    m->spec_rx = m->spec_tx = NULL;
}

#define HOP_BUF 160     /* codewords decoded at a time */
/* the modem's sample clock (v90m_get_restarts'): the call time of the next sample */
static uint32_t now_of(const v90m_t *m) { return ORIGINATING(m) ? m->u.o.ev.now : m->u.a.ev.now; }

/* one direction of a block: linear samples, or codewords decoded */
static void spec_dir(v90m_spec_t *s, int alaw, const int16_t *lin, const uint8_t *cw, size_t n, uint32_t t0)
{
    int16_t buf[HOP_BUF];
    size_t i, k;
    if (!s || !n) return;
    if (lin) { v90m__spec_feed(s, lin, (unsigned)n, t0); return; }
    for (i = 0; i < n && !s->frozen; i += k) {
        size_t j;
        k = n - i < HOP_BUF ? n - i : HOP_BUF;
        for (j = 0; j < k; j++) buf[j] = (int16_t)v90_octet_linear(alaw, cw[i + j]);
        v90m__spec_feed(s, buf, (unsigned)k, (uint32_t)(t0 + i));
    }
}

/* the end of a block of done samples that began at call time t0 (each
 * direction linear or as codewords, the other NULL); only with one attached */
static void spec_block(v90m_t *m, uint32_t t0, size_t done, const int16_t *rx16, const uint8_t *rx8,
                       const int16_t *tx16, const uint8_t *tx8)
{
    int alaw = m->cfg.alaw != 0;
    if (m->spec_cut_set) {
        uint32_t keep = m->spec_cut > t0 ? m->spec_cut - t0 : 0;
        if (keep < done) done = keep;
    }
    spec_dir(m->spec_rx, alaw, rx16, rx8, done, t0);
    spec_dir(m->spec_tx, alaw, tx16, tx8, done, t0);
    if (m->spec_cut_set || m->dead) spec_end(m);
}

int v90m_spec_attach(v90m_t *m, v90m_spec_t *rx, v90m_spec_t *tx)
{
    if (!m || (rx && rx == tx)) return V90M_EINVAL;
    if (!rx && !tx) { spec_end(m); return V90M_OK; }
    /* from a callback the block under way would be fed from its start;
     * after data mode or the end, the record would begin after them */
    if (m->busy || m->spec_cut_set) return V90M_ESTATE;
    /* the old ones that the new pair does not take again: frozen */
    if (m->spec_rx && m->spec_rx != rx && m->spec_rx != tx) v90m_spec_freeze(m->spec_rx);
    if (m->spec_tx && m->spec_tx != rx && m->spec_tx != tx) v90m_spec_freeze(m->spec_tx);
    m->spec_rx = rx;
    m->spec_tx = tx;
    return V90M_OK;
}

#define SPEC_BLOCK(m, t0, i, n, rx16, rx8, tx16, tx8) \
    do { if ((m)->spec_rx || (m)->spec_tx) spec_block(m, t0, (i) < (n) ? (i) + 1 : (n), rx16, rx8, tx16, tx8); } while (0)

/* after each sample: only reads the modem, on the side orig says */
static inline void after(v90m_t *m, int orig)
{
    int moving, reached, rx, connected = connected_of(m, orig), failed = failed_of(m, orig);
    callev_t *ev = orig ? &m->u.o.ev : &m->u.a.ev;
    ev->now++;                  /* v90m_get_restarts' clock */
    if (!orig && m->u.a.phase == ANS_K56) m->k56_ran = 1;
    if (!connected && !m->was_connected && !failed) {          /* start-up: nothing to report */
        track(m, orig, 0);
        return;
    }
    moving = moving_of(m, orig);
    reached = m->data_reached;
    /* the diagnostics keep the last sample before the end; while data
     * moves in the same phase of the modem they cannot change (the phase
     * reached is data mode, and a retrain, which may stay in that phase of
     * the modem, stops the data first) */
    if (moving) m->data_reached = 1;
    if (!failed && !(moving && m->diag.phase == V90M_PHASE_DATA && m->diag.iphase == iphase_of(m, orig)))
        track(m, orig, reached);
    rx = rx_of(m, orig);
    /* kept only while data moves: a retrain's figures are not the call's */
    if (moving && connected && !failed && (uint8_t)(++m->meas_tick & 127) == 0) keep_measures(m, orig);
    if (connected && !m->was_connected) {
        spec_cut(m, ev->now - 1);   /* data mode: this sample and every later one never kept */
        m->was_connected = 1;
        m->was_mod = (uint8_t)mod_of(m, orig); m->was_tx = tx_of(m, orig); m->was_rx = rx;
        event(m, V90M_EV_CONNECTED);
    } else if (m->was_connected && (mod_of(m, orig) != m->was_mod || tx_of(m, orig) != m->was_tx || rx != m->was_rx)) {
        m->was_mod = (uint8_t)mod_of(m, orig); m->was_tx = tx_of(m, orig); m->was_rx = rx;
        event(m, V90M_EV_RATES);
    }
    if (moving != m->was_moving) {
        /* a stop that is neither a retrain nor the end is a rate renegotiation;
         * it counts when data moves again, or when it becomes a retrain or
         * ends the call (below), unless that end is a cleardown, ours or the
         * far end's, which stops data for good: a cleardown never counts */
        if (!moving) {
            m->reneg_pending = connected && !retraining_of(m, orig) && !failed
                               ? (uint8_t)(orig ? orig_reneg_cev(&m->u.o) : answer_reneg_cev(&m->u.a)) : 0;
            if ((ev->flags & CEV_HOST_RN) && m->reneg_pending && m->reneg_pending != CEV_FAR) m->reneg_pending = CEV_HOST;
            ev->flags &= (uint8_t)~CEV_HOST_RN;
            m->reneg_at = ev->now - 1;  /* the clock the engines saw in this sample */
        } else if (m->reneg_pending) {
            m->renegotiations++;
            callev_reneg(ev, m->reneg_pending, m->reneg_at);
            m->reneg_pending = 0;
        } else if (!orig) {
            /* #133: one of ours that began with data mode, so no data stopped
             * for it: counted as data first moves after it */
            uint32_t ago = 0;
            int cev = answer_early_reneg(&m->u.a, &ago);
            if (cev) { m->renegotiations++; callev_reneg(ev, cev, ev->now - 1 - ago); }
        }
        m->was_moving = moving;
        event(m, moving ? V90M_EV_DATA_MOVING : V90M_EV_DATA_STOPPED);
    }
    if (m->reneg_pending) {
        if (failed) {
            v90m_end e = end_of(m);
            if (e != V90M_END_CLEARDOWN_OURS && e != V90M_END_CLEARDOWN_FAR) {
                m->renegotiations++;
                callev_reneg(ev, m->reneg_pending, m->reneg_at);
            }
            m->reneg_pending = 0;
        } else if (retraining_of(m, orig)) {
            m->renegotiations++;     /* the renegotiation became a retrain: counted in both */
            callev_reneg(ev, m->reneg_pending, m->reneg_at);
            m->reneg_pending = 0;
        }
    }
    if (failed && !m->was_ended) {
        spec_cut(m, ev->now - 1);   /* the end, likewise */
        m->was_ended = 1;
        if (end_of(m) == V90M_END_LOST) snr_before(m);
        event(m, V90M_EV_ENDED);
    }
}
/* one per role, for the loops of v90m_process_*, which know theirs */
static void after_answer(v90m_t *m) { after(m, 0); }
static void after_orig(v90m_t *m) { after(m, 1); }

/* The end of a block: when a callback destroyed the modem after sample i,
 * the rest of the block is silence and the modem is freed (when owned). */
/* the note of the engine whose decisions count now, by the modulation of
 * the connection (set at data mode, kept through its retrains: a retrain's
 * decision is read after it began); *src says whose (0 none) */
static const supnote_t *note_of(const v90m_t *m, uint8_t *src)
{
    if (ORIGINATING(m)) {
        const orig_t *o = &m->u.o;
        *src = (uint8_t)(64 + o->modulation);
        switch (o->modulation) {
        case ORIG_MOD_V34:    return &o->e.v34.dx.note;
        case ORIG_MOD_V90: case ORIG_MOD_V92: return &o->e.v90.note;
        case ORIG_MOD_V32BIS: return &o->e.leg.v32.note;
        case ORIG_MOD_V22BIS: return &o->e.leg.v22.note;
        case ORIG_MOD_VFC:    return &o->vfc.note;
        case ORIG_MOD_HST:    return &o->e.hst.h.note;
        default: break;
        }
    } else {
        const answer_t *a = &m->u.a;
        *src = (uint8_t)(1 + a->modulation);
        switch (a->modulation) {
        case ANS_MOD_V34:    return &a->v34.dx.note;
        case ANS_MOD_V90:    return &a->p34.note;
        case ANS_MOD_X2:     return &a->u.x2.note;
        case ANS_MOD_V32BIS: return &a->u.v32.note;
        case ANS_MOD_HST:    return &a->u.hst.note;
        case ANS_MOD_V92:    /* (0.9.0, #31; the V.92 stage) the engine; the 70 ms of
                                silence after its retrain (a drop at the lowest rate, noted
                                as it began), and the end of the call (the signal gone, noted
                                as it ended): no other engine takes the union in either.
                                Then Phase 2, where the next engine may: none (taken as seen) */
            if (a->phase == ANS_V92 || a->phase == ANS_RETRAIN || a->phase == ANS_FAILED) return &a->u.v92.note;
            break;
        case ANS_MOD_VFC:    return &a->u.vfc.note;
        default: break;
        }
    }
    *src = 0;
    return NULL;
}

/* (Unreleased) the V.32 family named exactly (v90m_get_conn, a record's
 * conn): c the connection's modulation (V90M_CONN_*), bps its rate. Its
 * engine is the union's whenever the connection is V.32bis's, through its
 * retrains and after the end (no other engine takes the union then) */
static uint8_t conn_exact(const v90m_t *m, int c, int bps)
{
    const v32_t *v;
    if (c != V90M_CONN_V32BIS) return (uint8_t)c;
    if (bps > 14400) return V90M_CONN_V32TERBO;
    v = ORIGINATING(m) ? &m->u.o.e.leg.v32 : &m->u.a.u.v32;
    return v->v32_only ? V90M_CONN_V32 : V90M_CONN_V32BIS;
}

/* a new record of note nt (the oldest dropped when four wait), its
 * V90M_EV_DECISION not yet told (dec_tell); shadow: the supervisor's
 * (stage 2), numbered on its own */
static dec_rec_t *dec_new(v90m_t *m, const supnote_t *nt, int shadow)
{
    dec_rec_t *r;
    if (m->dec.n == DEC_Q) { m->dec.head = (uint8_t)((m->dec.head + 1) % DEC_Q); m->dec.n--; }
    r = &m->dec.q[(m->dec.head + m->dec.n) % DEC_Q];
    m->dec.n++;
    r->seq = shadow ? ++m->dec.sseq : ++m->dec.seq;
    r->rule = nt->rule; r->action = nt->action; r->cause = nt->cause;
    r->mod = conn_exact(m, m->was_mod, m->was_tx);      /* (v90m_get_decision: modulation and conn) */
    r->to100 = nt->to100; r->b1 = nt->evid; r->shadow = (uint8_t)(shadow != 0);
    r->tx_bps = m->was_tx; r->rx_bps = m->was_rx;
    if (shadow || sup_measured(m)) r->meas = m->sup.m;
    else {
        /* a mode the supervisor does not measure (HST, either role: #66):
         * not its last measurement, which is the mode before's (the
         * V.22bis before HST's XID switch). The pump's receiver's own SNR
         * now, the data mode's time (block_end counts it), the rest none */
        int v = snr_of(m, ORIGINATING(m));
        sup_raw_clear(&r->meas);
        r->meas.ms = m->sup.data_n / 8;
        if (v >= 0) r->meas.snr_db10 = (int16_t)v;
    }
    r->link = m->dec.link;
    return r;
}

/* V90M_EV_DECISION for the record just made, where the host asked for it */
static void dec_tell(v90m_t *m)
{
    if (m->cfg.options & V90M_OPT_DECISION_EVENTS) event(m, V90M_EV_DECISION);
}

/* a record of note nt, told at once */
static void dec_push(v90m_t *m, const supnote_t *nt, int shadow)
{
    (void)dec_new(m, nt, shadow);
    dec_tell(m);
}

/* a new decision in the note of the engine in force: a record of it. A
 * note of none (an engine made afresh in a retrain) or another engine's is
 * taken as seen */
static void dec_check(v90m_t *m)
{
    uint8_t src;
    const supnote_t *nt = note_of(m, &src);
    if (!nt) { m->dec.src = 0; return; }
    if (src != m->dec.src || nt->seq == m->dec.last) { m->dec.src = src; m->dec.last = nt->seq; return; }
    m->dec.last = nt->seq;
    if (nt->rule == SUPR_NONE) return;
    dec_push(m, nt, 0);
}

/* the supervisor's own (stage 2, shadow): a new decision in its note, after
 * the tick that took it */
static void dec_check_shadow(v90m_t *m)
{
    /* (one decision a tick at most, each recorded at its tick: the note's
     * seq and the records' count move on together) */
    if (m->sup.note.seq == (uint8_t)m->dec.sseq) return;
    dec_push(m, &m->sup.note, 1);
}

/* (#69) the echo search's state when the connection is V.34 with it (NULL
 * otherwise: the union then holds another engine's) */
static v34srch_t *srch_of(v90m_t *m)
{
    if (ORIGINATING(m)) return m->u.o.modulation == ORIG_MOD_V34 ? m->u.o.e.v34.dx.cfg.srch : NULL;
    return m->u.a.modulation == ANS_MOD_V34 ? m->u.a.v34.dx.cfg.srch : NULL;
}

/* (#69) a start-up that reached data mode with the echo search (its
 * armed 1, sup34_search_data): one record, rule echo_armed, action none,
 * so that a call's log shows the search runs on a line where it finds
 * nothing. From here, not the engine's note: the connection's modulation
 * is set at the sample data mode begins, and dec_check takes the note it
 * then first sees as read */
static void armed_check(v90m_t *m)
{
    v34srch_t *s = srch_of(m);
    supnote_t nt;
    if (!s || s->armed != 1) return;
    s->armed = 2;
    memset(&nt, 0, sizeof nt);
    nt.rule = SUPR_ECHO_ARMED; nt.action = SUPA_NONE; nt.cause = CEV_NONE;
    dec_push(m, &nt, 0);
}

/* (0.8.12, #88) a V.92 design that carried no upstream rate the caller's Ja
 * enables (answer_t.v92_norate, modem/ans_v90.c): one record, rule
 * v92_no_rate, action retrain, cause ours. From here, not the engine's
 * note: a start-up's engine is no connection's (note_of finds none before
 * data mode), and its retrain has begun when the block ends.
 * (Unreleased) In the call's first start-up, before any data mode, the
 * record had nothing of its own (at 0 ms, modulation none, rates 0, every
 * figure none): it now carries the call's time, V.92, the downstream rate
 * the caller's CPu chose (0 before it), no upstream rate (none was
 * designed), and as snr the PCM upstream training receiver's signal to
 * error (its 2- and 4-level symbols have a mean square of LU^2,
 * modem/v92_rx.h); the other figures are data mode's: none. The engine is
 * read where it still is: the retrain's 70 ms of silence and its Phase 2
 * (and an end in either) leave the union alone */
#define NORATE_SYM_PW ((int64_t)V92_SYM_UNIT * V92_SYM_UNIT)
static void norate_check(v90m_t *m)
{
    const answer_t *a = &m->u.a;
    supnote_t nt;
    dec_rec_t *r;
    if (ORIGINATING(m) || !a->v92_norate) return;
    m->u.a.v92_norate = 0;
    memset(&nt, 0, sizeof nt);
    nt.rule = SUPR_V92_NO_RATE; nt.action = SUPA_RETRAIN; nt.cause = (uint8_t)CEV_OF(WHY_OURS);
    r = dec_new(m, &nt, 0);
    if (!m->was_connected) {
        int eng = a->phase == ANS_RETRAIN || a->phase == ANS_P2 || a->phase == ANS_FAILED;
        const v92d_t *p = &a->u.v92;
        r->mod = V90M_CONN_V92;
        r->tx_bps = eng && p->got_cpu ? p->down_rate : 0;
        r->rx_bps = 0;
        sup_raw_clear(&r->meas);
        r->meas.ms = a->ev.now / 8;
        if (eng && p->trn.mse > 0) {
            int v = probe_db10(NORATE_SYM_PW, (int64_t)p->trn.mse);
            r->meas.snr_db10 = (int16_t)(v < 0 ? 0 : v > 600 ? 600 : v);
        }
    }
    dec_tell(m);
}

static int block_end(v90m_t *m, size_t i, size_t n, uint8_t *tx8, int16_t *tx16)
{
    if (!m->dead) {
        int ticked = 0;
        if (m->was_connected && !m->was_ended && sup_measured(m) && (m->sup.due += (uint32_t)i) >= SUP_TICK) {
            sup_measure(m, ORIGINATING(m), m->was_moving, m->sup.due);
            m->sup.due = 0;
            ticked = 1;
        } else if (m->was_connected && !m->was_ended && m->was_moving && !sup_measured(m)) {
            m->sup.data_n += (uint32_t)i;   /* data mode's time for dec_push, unmeasured (HST) */
        }
        dec_check(m);       /* (its events may destroy the modem: m->dead below) */
        if (!m->dead) armed_check(m);
        if (!m->dead) norate_check(m);
        if (ticked && !m->dead) dec_check_shadow(m);    /* (after the pump's: it took its own mid-block) */
    }
    m->busy = 0;
    if (!m->dead) return V90M_OK;
    if (tx8) { if (n > i + 1) memset(tx8 + i + 1, m->cfg.alaw ? 0xD5 : 0xFF, n - i - 1); }
    else for (i++; i < n; i++) tx16[i] = 0;
    if (m->owned) free(m);
    return V90M_OK;
}

/* calling, before each sample is given to the modem: the host's fill
 * (v90m_line_gap) on from LINE_GAP_LEAD before its span (a host's count a
 * little off) to LINE_GAP_TAIL after it (the receiver's windows over the
 * fill's end reach it late: the interpolator, the window), then off. Over
 * live data the margin costs nothing (V90ARX_FILL_K_HOST): only what is
 * fill by its level is held */
#define LINE_GAP_LEAD 32
#define LINE_GAP_TAIL 128
static void line_fill_tick(v90m_t *m)
{
    uint32_t k = m->u.o.ev.now - m->line.gap_first;
    if ((int32_t)k < 0) return;             /* not yet */
    if (k < m->line.gap_len) { orig_line_fill(&m->u.o, 1); return; }
    orig_line_fill(&m->u.o, 0);
    m->line.gap_len = 0;
}

/* a process call begins (block_end ends it): V90M_OK, or why not */
static int enter(v90m_t *m, const void *rx, const void *tx, size_t n)
{
    if (!m || (n && (!rx || !tx))) return V90M_EINVAL;
    if (m->busy) return V90M_ESTATE;        /* from a callback of its own: this sample is not done */
    m->busy = 1;
    return V90M_OK;
}

int v90m_process_g711(v90m_t *m, const uint8_t *rx, uint8_t *tx, size_t n)
{
    size_t i;
    uint32_t t0;
    int rc = enter(m, rx, tx, n);
    if (rc != V90M_OK) return rc;
    t0 = now_of(m);
    if (ORIGINATING(m)) {
        int alaw = m->cfg.alaw != 0;
        for (i = 0; i < n; i++) {
            if (m->line.gap_len) line_fill_tick(m);
            tx[i] = pcm_encode(alaw, orig_tick(&m->u.o, (int16_t)v90_octet_linear(alaw, rx[i])));
            after_orig(m);
            if (m->dead) break;
        }
    } else
        for (i = 0; i < n; i++) { tx[i] = answer_tick_pcm(&m->u.a, rx[i]); after_answer(m); if (m->dead) break; }
    SPEC_BLOCK(m, t0, i, n, NULL, rx, NULL, tx);
    return block_end(m, i, n, tx, NULL);
}

int v90m_process_lin_rx(v90m_t *m, const int16_t *rx, uint8_t *tx, size_t n)
{
    size_t i;
    uint32_t t0;
    int rc = enter(m, rx, tx, n);
    if (rc != V90M_OK) return rc;
    t0 = now_of(m);
    if (ORIGINATING(m)) {
        int alaw = m->cfg.alaw != 0;
        for (i = 0; i < n; i++) {
            if (m->line.gap_len) line_fill_tick(m);
            tx[i] = pcm_encode(alaw, orig_tick(&m->u.o, rx[i]));
            after_orig(m);
            if (m->dead) break;
        }
    } else
        for (i = 0; i < n; i++) { tx[i] = answer_tick_lin(&m->u.a, rx[i]); after_answer(m); if (m->dead) break; }
    SPEC_BLOCK(m, t0, i, n, rx, NULL, NULL, tx);
    return block_end(m, i, n, tx, NULL);
}

int v90m_process_linear(v90m_t *m, const int16_t *rx, int16_t *tx, size_t n)
{
    size_t i;
    uint32_t t0;
    int rc = enter(m, rx, tx, n);
    if (rc != V90M_OK) return rc;
    t0 = now_of(m);
    if (ORIGINATING(m))
        for (i = 0; i < n; i++) {
            if (m->line.gap_len) line_fill_tick(m);
            tx[i] = orig_tick(&m->u.o, rx[i]);
            after_orig(m);
            if (m->dead) break;
        }
    else
        for (i = 0; i < n; i++) { tx[i] = answer_tick(&m->u.a, rx[i]); after_answer(m); if (m->dead) break; }
    SPEC_BLOCK(m, t0, i, n, rx, NULL, tx, NULL);
    return block_end(m, i, n, NULL, tx);
}

/* a retrain of ours, due: CEV_HOST_DUE or CEV_EC_DUE, who asks */
static int ask_retrain(v90m_t *m, unsigned due)
{
    callev_t *ev;
    uint8_t was;
    int r;
    if (!m) return V90M_EINVAL;
    /* the next retrain of ours counted is this one (v90m_get_restarts): some
     * engines count it before they return; refused, as it was (one asked
     * for before may still be to count) */
    ev = ORIGINATING(m) ? &m->u.o.ev : &m->u.a.ev;
    was = ev->flags; ev->flags |= (uint8_t)due;
    r = ORIGINATING(m) ? orig_retrain(&m->u.o) : answer_retrain(&m->u.a);
    if (r != 0) { ev->flags = (uint8_t)((ev->flags & ~due) | (was & due)); return V90M_ESTATE; }
    return V90M_OK;
}
int v90m_retrain(v90m_t *m) { return ask_retrain(m, CEV_HOST_DUE); }

int v90m_renegotiate(v90m_t *m)
{
    callev_t *ev;
    int r;
    if (!m) return V90M_EINVAL;
    r = ORIGINATING(m) ? orig_renegotiate(&m->u.o, 0) : answer_renegotiate(&m->u.a);
    if (r != 0) return V90M_ESTATE;
    ev = ORIGINATING(m) ? &m->u.o.ev : &m->u.a.ev;
    ev->flags |= CEV_HOST_RN;
    return V90M_OK;
}

int v90m_cleardown(v90m_t *m)
{
    if (!m) return V90M_EINVAL;
    /* V.34 (11.7), V.90 (9.7), V.92 (9.11), either role; V.21, V.22, V.22bis,
     * V.32bis and Bell have none in data mode */
    if (ORIGINATING(m)) return orig_cleardown(&m->u.o) == 0 ? V90M_OK : V90M_ESTATE;
    return answer_cleardown(&m->u.a) == 0 ? V90M_OK : V90M_ESTATE;
}

/* the V.23 engine of a half-duplex V.23 call in data mode, else NULL */
static v23_t *v23_half(const v90m_t *m)
{
    const v23_t *v;
    if (ORIGINATING(m)) { if (m->u.o.phase != ORIG_V23) return NULL; v = &m->u.o.e.v23; }
    else { if (m->u.a.phase != ANS_V23) return NULL; v = &m->u.a.u.v23; }
    return v->cfg.plan == V23_HALF && v->state == V23S_DATA ? (v23_t *)v : NULL;
}

int v90m_v23_rts(v90m_t *m, int on)
{
    v23_t *v;
    if (!m) return V90M_EINVAL;
    if (!(v = v23_half(m))) return V90M_ESTATE;
    v23_rts(v, on);
    return V90M_OK;
}

int v90m_v23_turn(const v90m_t *m)
{
    const v23_t *v;
    if (!m) return V90M_EINVAL;
    if (!(v = v23_half(m))) return V90M_ESTATE;
    return v23_turn(v);
}

/* ------------------------------------------- the host's line events (0.8.0) */
#define LINE_AHEAD     8000     /* a position at most this far after the count now */
#define LINE_BACK      8000     /* ... before it (v90m_line_gap, v90m_line_slip) */
#define LINE_HINT_BACK 40000    /* ... before it (v90m_line_hint: an ATA's, seconds late) */

static uint32_t line_now(const v90m_t *m) { return ORIGINATING(m) ? m->u.o.ev.now : m->u.a.ev.now; }
static int line_near(const v90m_t *m, uint32_t at, int32_t back)
{
    int32_t d = (int32_t)(at - line_now(m));
    return d >= -back && d <= LINE_AHEAD;
}
static int line_moving(const v90m_t *m)
{
    int orig = ORIGINATING(m);
    return moving_of(m, orig) && !failed_of(m, orig);
}
static int line_delta_ok(int32_t d) { return d >= -V90M_LINE_SLIP_MAX && d <= V90M_LINE_SLIP_MAX; }

/* one span of the host's fill: a new one joins the one waiting or under
 * way, with the samples between them (live data there stays unheld: the
 * watch's level decides), while the whole is within 2 s; past that the new
 * one alone (two reports that far apart, both still ahead: not a jitter
 * buffer's) */
static void line_gap_add(v90m_t *m, uint32_t first, uint32_t len)
{
    if (m->line.gap_len) {
        uint32_t e0 = m->line.gap_first + m->line.gap_len, e1 = first + len;
        uint32_t a = (int32_t)(first - m->line.gap_first) < 0 ? first : m->line.gap_first;
        uint32_t e = (int32_t)(e1 - e0) > 0 ? e1 : e0;
        if (e - a <= 2u * V90M_LINE_GAP_MAX + LINE_GAP_LEAD + LINE_GAP_TAIL) {
            m->line.gap_first = a; m->line.gap_len = e - a;
            return;
        }
    }
    m->line.gap_first = first; m->line.gap_len = len;
}

int v90m_line_gap(v90m_t *m, uint32_t first_sample, uint32_t n)
{
    if (!m || n < 1 || n > V90M_LINE_GAP_MAX || !line_near(m, first_sample, LINE_BACK)) return V90M_EINVAL;
    if (!line_moving(m)) return V90M_ESTATE;
    /* calling: the PCM downstream's fill watch (orig_line_fill); answering,
     * the receivers ride a fill out by themselves */
    if (ORIGINATING(m)) line_gap_add(m, first_sample - LINE_GAP_LEAD, LINE_GAP_LEAD + n + LINE_GAP_TAIL);
    m->line.n.gaps_host++;
    return V90M_OK;
}

/* A slip at `at` of the count (a report or an alignment-lost hint): to the
 * receiver whose resync answers one (0.8.0 follow-up): V.34's either way
 * (v34dx_slip) and V.90's / V.92's V.34 upstream (p34d_slip), which resync
 * at once if the receiver goes out of lock just after it, and do nothing if
 * it stays in lock (a false report costs nothing; reports never make more
 * resyncs than the line does, under the error watch's own rules). With
 * its size (delta, 0 not known): the V.90 / V.92 calling PCM downstream
 * (orig_line_slip, 0.9.0, line E11), which moves back in step at the
 * slip's sample and undoes it when its decisions say it was wrong. The
 * others count it: no slip hook (line E9, E10), their own watches */
static void line_slip_to(v90m_t *m, uint32_t at, int32_t delta)
{
    int32_t rel = (int32_t)(at - line_now(m));
    if (ORIGINATING(m)) {
        orig_t *o = &m->u.o;
        if (o->phase == ORIG_V34 && o->e.v34.state == V34O_DATA) (void)v34dx_slip(&o->e.v34.dx, rel);
        else if (delta != 0) (void)orig_line_slip(o, delta, rel);
    } else {
        answer_t *a = &m->u.a;
        if (a->phase == ANS_V34 && a->v34.state == V34A_DATA) (void)v34dx_slip(&a->v34.dx, rel);
        else if (a->phase == ANS_V90) (void)p34d_slip(&a->p34, rel);
    }
}

int v90m_line_slip(v90m_t *m, int32_t delta, uint32_t at_sample)
{
    if (!m || delta == 0 || !line_delta_ok(delta) || !line_near(m, at_sample, LINE_BACK)) return V90M_EINVAL;
    if (!line_moving(m)) return V90M_ESTATE;
    m->line.n.slips_host++;
    line_slip_to(m, at_sample, delta);
    return V90M_OK;
}

int v90m_line_hint(v90m_t *m, int32_t approx_delta, uint32_t at_sample)
{
    if (!m || !line_delta_ok(approx_delta) || !line_near(m, at_sample, LINE_HINT_BACK)) return V90M_EINVAL;
    if (!line_moving(m)) return V90M_ESTATE;
    m->line.n.hints++;
    /* alignment lost (0): a slip of unknown size, as a report. A size given
     * is an ATA's figure seconds late: by then the error watch (a second)
     * or the frame watch has acted on it; advice, counted only */
    if (approx_delta == 0) line_slip_to(m, at_sample, 0);
    return V90M_OK;
}

void v90m_get_state(const v90m_t *m, v90m_state *st)
{
    int orig;
    if (!m || !st) return;
    orig = ORIGINATING(m);
    st->connected = connected_of(m, orig);
    st->moving = moving_of(m, orig);
    st->retraining = retraining_of(m, orig);
    st->modulation = (v90m_conn)mod_of(m, orig);
    st->tx_bps = tx_of(m, orig);
    st->rx_bps = rx_of(m, orig);
    st->used_v8 = orig ? m->u.o.used_v8 : m->u.a.used_v8;
    st->odp_bypass = orig ? 0 : answer_odp_bypass(&m->u.a);
    st->end = end_of(m);
}

v90m_conn v90m_get_conn(const v90m_t *m)
{
    int orig;
    if (!m) return V90M_CONN_NONE;
    orig = ORIGINATING(m);
    return (v90m_conn)conn_exact(m, mod_of(m, orig), tx_of(m, orig));
}

void v90m_get_stats(const v90m_t *m, v90m_stats *st)
{
    int orig;
    if (!m || !st) return;
    orig = ORIGINATING(m);
    st->modulation = (v90m_conn)mod_of(m, orig);
    st->tx_bps = tx_of(m, orig);
    st->rx_bps = rx_of(m, orig);
    st->renegotiations = m->renegotiations;
    st->reversals = ORIGINATING(m) ? orig_hst_reversals(&m->u.o) : answer_hst_reversals(&m->u.a);
    /* the last measured while connected stays after the call, until the next one */
    if (orig) {
        const orig_t *o = &m->u.o;
        st->snr_db10 = orig_snr_db10(o);
        st->rtd = orig_rtd(o);
        st->echo_delay = -1;
        st->retrains = (unsigned)orig_retrains(o);
    } else {
        const answer_t *a = &m->u.a;
        st->snr_db10 = a->connected ? answer_snr_db10(a) : -1;
        st->rtd = a->connected ? answer_rtd(a) : -1;
        st->echo_delay = answer_echo_delay(a);
        st->retrains = (unsigned)a->retrains;
    }
    if (st->snr_db10 < 0) st->snr_db10 = m->last_snr;
    if (st->rtd < 0) st->rtd = m->last_rtd;
}

int v90m_get_mp_snr(const v90m_t *m)
{
    if (!m) return -1;
    return ORIGINATING(m) ? orig_mp_snr_db10(&m->u.o) : answer_mp_snr_db10(&m->u.a);
}

void v90m_get_diag(const v90m_t *m, v90m_diag *d)
{
    v90m_end e;
    if (!m || !d) return;
    d->phase = (v90m_phase)m->diag.phase;
    d->selected = (v90m_conn)m->diag.sel;
    d->data_reached = m->data_reached;
    d->sd_phase48 = ORIGINATING(m) ? -1 : m->u.a.p34.sd_ph1 - 1;
    /* an orderly cleardown after data mode is no failure; otherwise the
     * cause, read from the engine that ran last (nothing changes it after
     * the end) */
    e = end_of(m);
    if (m->data_reached && (e == V90M_END_CLEARDOWN_OURS || e == V90M_END_CLEARDOWN_FAR)) d->error = 0;
    else d->error = ORIGINATING(m) ? diag_err_orig(&m->u.o, &m->diag) : diag_err_answer(&m->u.a, &m->diag);
}

void v90m_get_data_end(const v90m_t *m, v90m_data_end *e)
{
    v90m_diag d;
    v90m_end end;
    if (!m || !e) return;
    diag_data_end_none(e);
    end = end_of(m);
    /* a call that ended after data mode; the engines as the end left them */
    if (end == V90M_END_NONE || !m->data_reached) return;
    v90m_get_diag(m, &d);
    if (ORIGINATING(m)) diag_data_end_orig(&m->u.o, &m->diag, d.error, end, e);
    else diag_data_end_answer(&m->u.a, &m->diag, d.error, end, e);
}

void v90m_get_v34_cap(const v90m_t *m, v90m_v34_cap *c)
{
    if (!m || !c) return;
    c->proj_bps = c->ask_bps = c->capped = 0;
    if (!ORIGINATING(m)) answer_v34_tx_cap(&m->u.a, &c->proj_bps, &c->ask_bps, &c->capped);
}

typedef char v90m_check_cause[(SAME(V90M_CAUSE_NONE, CEV_NONE) && SAME(V90M_CAUSE_FAR, CEV_FAR)
                               && SAME(V90M_CAUSE_OURS, CEV_OF(WHY_OURS)) && SAME(V90M_CAUSE_RX_ERRORS, CEV_OF(WHY_RX_ERRORS))
                               && SAME(V90M_CAUSE_RX_LOST, CEV_OF(WHY_RX_LOST)) && SAME(V90M_CAUSE_HOST, CEV_HOST)
                               && SAME(V90M_CAUSE_RX_FRAMES, CEV_OF(WHY_RX_FRAMES))
                               && WHY_FAR == V32_WHY_FAR && WHY_OURS == V32_WHY_OURS
                               && WHY_RX_ERRORS == V32_WHY_RX_ERRORS) ? 1 : -1];  /* v32_t.rt_why */

void v90m_get_restarts(const v90m_t *m, v90m_restarts *r)
{
    const callev_t *ev;
    unsigned rt, rt_ours;
    if (!m || !r) return;
    if (ORIGINATING(m)) {
        ev = &m->u.o.ev;
        rt_ours = (unsigned)m->u.o.rt_ours;
    } else {
        ev = &m->u.a.ev;
        rt = (unsigned)m->u.a.retrains;
        rt_ours = rt - ev->rt_far;
    }
    r->reneg_far = ev->reneg_far;
    r->reneg_ours = m->renegotiations - ev->reneg_far;
    r->retrain_far = ev->rt_far;
    r->retrain_ours = rt_ours;
    r->retrain_host = ev->rt_host;
    r->last = (v90m_cause)ev->last;
    r->last_retrain = (ev->flags & CEV_LAST_RT) != 0;
    r->last_ms = ev->last != CEV_NONE ? ev->last_at / 8u : 0u;
}

/* v90m_k56 from answer_t.k56, one octet (answer_t and v90m_mem_size keep
 * 0.7.1's sizes): every version v8bis_version_of gives fits its field, the
 * flags below it and ANS_K56_MS_V8 (0.7.4) above it; offered is V.8bis's own mask; the option bits are
 * options (bits 16 and up), apart */
typedef char v90m_check_k56[(sizeof(((answer_t *)0)->k56) == 1
                             && (ANS_K56_VER_MASK >> ANS_K56_VER_SHIFT) >= 5 && (ANS_K56_VER_MASK & 0x8fu) == 0
                             && ((ANS_K56_AGREED | ANS_K56_CL | ANS_K56_MS | ANS_K56_DECLINED) & ANS_K56_VER_MASK) == 0
                             && ((ANS_K56_AGREED | ANS_K56_CL | ANS_K56_MS | ANS_K56_DECLINED | ANS_K56_VER_MASK)
                                 & ANS_K56_MS_V8) == 0 && ANS_K56_MS_V8 <= 0xffu
                             && V8B_VERS_1 == 1 && V8B_VERS_2 == 2 && V8B_VER_MASK == 0x1f
                             && (V90M_OPTS & V90M_MOD_ALL) == 0 && (V90M_OPTS & 0xffffu) == 0
                             && (ANS_MODE_K56_V2_ONLY & ANS_MODE_K56_V1) == 0) ? 1 : -1];

void v90m_get_k56(const v90m_t *m, v90m_k56 *k)
{
    unsigned f;
    if (!m || !k) return;
    k->offered = k->exchanged = k->chosen = k->declined = k->agreed = 0;
    k->profile = k->law = k->trn1b = k->js_words = 0;
    if (ORIGINATING(m)) {
        /* calling (0.8.0): the same fields from our side (docs/api.md):
         * offered our MS's versions, exchanged / chosen the server's CL and
         * our choice, declined its NAK, agreed its ACK(1); the training's
         * fields as we saw it */
        const orig_t *o = &m->u.o;
        if (!o->k56_on || !o->k56_res) return;
        /* (from the configuration: the union holds V.34's or V.90's engine
         * once V.8bis is over, unless the client ran) */
        if (o->k56_res != V8R_RES_NO_CL)
            k->offered = (o->cfg.opts & K56C_OPT_V1_ONLY) ? 1 : (o->cfg.opts & K56C_OPT_V1) ? 3 : 2;
        if (o->k56_ran) {
            const k56c_t *c = &o->e.k56;
            k->profile = c->trn1c_n > 12000;
            k->trn1b = c->trn1b;
            k->js_words = c->js_words;
            k->law = c->cfg.alaw != 0;
        }
        k->exchanged = o->k56_ver > 0;
        k->chosen = o->k56_ver;
        k->declined = o->k56_res == V8R_RES_NAK;
        k->agreed = o->k56_res == V8R_RES_AGREED;
        return;
    }
    if (m->k56_ran) {
        /* (u.k56 holds the last K56flex start-up's engine: nothing else
         * uses the union after it in a call) */
        const k56d_t *d = &m->u.a.u.k56;
        k->profile = d->cfg.real != 0;
        k->trn1b = d->tx.prof->trn1b;
        k->js_words = (int)k56tx_js_words(&d->tx);
        k->law = d->cfg.alaw != 0;
    }
    f = m->u.a.k56;
    /* the mask the CL carried (modem/answer.c's k56_offer and V8B_NS_DEFAULT) */
    if (f & ANS_K56_CL)
        k->offered = v8bis_cl_versions(V8B_NS_DEFAULT, (m->u.a.cfg.modes & ANS_MODE_K56_V2_ONLY) ? V8B_VERS_2 : V8B_VERS_BOTH);
    k->exchanged = (f & ANS_K56_MS) != 0;
    k->chosen = (int)((f & ANS_K56_VER_MASK) >> ANS_K56_VER_SHIFT);
    k->declined = (f & ANS_K56_DECLINED) != 0;
    k->agreed = (f & ANS_K56_AGREED) != 0;
}

/* v90m_x2 from answer_t.x2_offered and, once the client's marker came
 * (ANS_X2_STARTED), the x2 engine: after the marker nothing else takes the
 * union, so u.x2 holds the call's figures until v90m_reset */
void v90m_get_x2(const v90m_t *m, v90m_x2 *x)
{
    const answer_t *a;
    const x2d_t *d;
    if (!m || !x) return;
    memset(x, 0, sizeof *x);
    x->marker = -1;
    if (ORIGINATING(m)) {
        /* calling (0.8.0): the same fields from our side, "ours" and "the
         * far end's" as answering (docs/api.md) */
        const orig_t *o = &m->u.o;
        const x2c_t *c = &o->e.x2;
        x->offered = (o->cfg.modes & ORIG_MODE_X2) != 0 && (o->cfg.law != 2 || (o->cfg.opts & X2C_OPT_ALAW));
        if (!o->x2_ran) return;
        x->law = c->cfg.alaw != 0;
        x->marker = X2C_MARKER_BODY;                 /* the marker we sent */
        x->retrains_far = c->retrains - c->retrains_ours; x->retrains_ours = c->retrains_ours;
        x->rec_w0 = c->rec_w0; x->rec_w1 = c->rec_w1;     /* the server's record, as received */
        x->asked_index = c->mp_ever ? (c->reneg_up ? c->new_index : c->index) : 0;
        x->up_bps = c->up_n * 2400;
        return;
    }
    a = &m->u.a;
    x->offered = (a->x2_offered & ANS_X2_OFFERED) != 0;
    if (!(a->x2_offered & ANS_X2_STARTED)) return;
    d = &a->u.x2;
    x->marker = a->v34.p2.x2_marker;
    x->law = d->cfg.alaw != 0;
    x->retrains_far = d->rt_far; x->retrains_ours = d->rt_ours;
    x->rec_w0 = d->tx.rec_w0; x->rec_w1 = d->tx.rec_w1;
    x->asked_index = d->asked_index; x->cap_ignored = d->cap_ignored;
    x->up_bps = d->up_rate;
}

/* v90m_qc from answer_t.v8.qc (modem/v8ans.h, 8 octets carved in v8ans_t)
 * and answer_t.k56: no state of its own. qc.oct is the QC1a's octet once
 * V8A_QC_HEARD (before it, the tracker's candidate copy); V.8 tracks no
 * QC1a after that (v8ans_tick), so it is the one acted on. LM lives in aux
 * bits 3-4, TONEq's ms in tq_lo / tq_hi. */
typedef char v90m_check_qc[(sizeof(((answer_t *)0)->v8.qc) == 8 && V8A_QCX_LM_SHIFT + 2 <= 8
                            && (V8A_QCX_TRACK & (3u << V8A_QCX_LM_SHIFT)) == 0
                            && ((V8A_QCX_OFFER | V8A_QCX_SPENT | V8A_QCX_ONHOLD) & (3u << V8A_QCX_LM_SHIFT)) == 0
                            && (ANS_K56_MS_V8 & 0xffu) == ANS_K56_MS_V8) ? 1 : -1];

void v90m_get_qc(const v90m_t *m, v90m_qc *q)
{
    const answer_t *a;
    unsigned f;
    int wxyz = 0, lapm = 0;
    if (!m || !q) return;
    memset(q, 0, sizeof *q);
    if (ORIGINATING(m)) return;
    a = &m->u.a;
    q->v8bis_ack = (a->k56 & ANS_K56_MS_V8) != 0;
    f = a->v8.qc.flags;
    if (!(f & V8A_QC_HEARD)) return;
    q->heard = 1;
    if (qc1a_parse(a->v8.qc.oct, &wxyz, &lapm) == 0) {
        q->lapm = lapm;
        q->uqts = qc_uqts_ucode(wxyz);          /* -1 for 1111 */
    } else q->uqts = -1;
    q->accepted = (f & V8A_QC_ACCEPTED) != 0;
    if (q->accepted) q->level_db10 = qc_lm_db10((int)((a->v8.qc.aux >> V8A_QCX_LM_SHIFT) & 3u));
    if (f & V8A_QC_TONEQ) q->toneq_ms = a->v8.qc.tq_lo | a->v8.qc.tq_hi << 8;
    q->fallback = (f & V8A_QC_FALLBACK) != 0;
    /* the bypass the call used (F9: after a fallback, V.8's 9.3.1) */
    q->bypass = answer_odp_bypass(a);
    q->short_p2 = (f & V8A_QC_SHORT_FULL) ? 2 : (f & V8A_QC_SHORT) ? 1 : 0;
}

answer_t *v90m__answer(v90m_t *m) { return &m->u.a; }
const sup_t *v90m__sup(const v90m_t *m) { return &m->sup; }
orig_t   *v90m__orig(v90m_t *m) { return &m->u.o; }

/* ------------------------------------------------------------ start-stop */
struct v90m_async { int owned; v14_t v; };

size_t v90m_async_mem_size(void) { return sizeof(struct v90m_async); }
void v90m_async_reset(v90m_async_t *a) { int o; if (!a) return; o = a->owned; memset(a, 0, sizeof *a); a->owned = o; v14_init(&a->v); }
v90m_async_t *v90m_async_init(void *mem, size_t len, int *err)
{
    v90m_async_t *a = mem;
    if (!mem || !aligned(mem)) { seterr(err, V90M_EINVAL); return NULL; }
    if (len < sizeof *a) { seterr(err, V90M_ENOMEM); return NULL; }
    a->owned = 0; v90m_async_reset(a); seterr(err, V90M_OK);
    return a;
}
v90m_async_t *v90m_async_create(int *err)
{
    v90m_async_t *a = malloc(sizeof *a);
    if (!a) { seterr(err, V90M_ENOMEM); return NULL; }
    a->owned = 1; v90m_async_reset(a); seterr(err, V90M_OK);
    return a;
}
void v90m_async_destroy(v90m_async_t *a) { if (a && a->owned) free(a); }
int  v90m_async_getbit(void *a) { return v14_getbit(&((v90m_async_t *)a)->v); }
void v90m_async_putbit(void *a, int bit) { v14_putbit(&((v90m_async_t *)a)->v, bit); }
size_t v90m_async_write(v90m_async_t *a, const uint8_t *buf, size_t n)
{
    if (!a || !buf) return 0;
    return (size_t)v14_write(&a->v, buf, n > 0x7FFFFFFF ? 0x7FFFFFFF : (int)n);
}
size_t v90m_async_read(v90m_async_t *a, uint8_t *buf, size_t max)
{
    if (!a || !buf) return 0;
    return (size_t)v14_read(&a->v, buf, max > 0x7FFFFFFF ? 0x7FFFFFFF : (int)max);
}
size_t v90m_async_tx_pending(const v90m_async_t *a) { return a ? (size_t)v14_tx_pending(&a->v) : 0; }
unsigned long v90m_async_frame_errors(const v90m_async_t *a) { return a ? (unsigned long)a->v.rx_frame_errs : 0; }

/* ------------------------------------------------------------------ V.42 */
struct v90m_ec { int owned; v42ec_t e; };

/* check_ec_cfg, cfg_in, cfg_out and status_out: api/v90modem_fields.h,
 * from its lists of the fields */

void v90m_ec_cfg_default(v90m_ec_cfg *c, int originator)
{
    v42ec_cfg_t i;
    if (!c) return;
    v42ec_cfg_default(&i, originator);
    if (!originator) i.t400_ms = V42EC_T400_ANS_MS;
    cfg_out(c, &i);
}

/* cfg_in, with the answering T400's 0 meaning V42EC_T400_ANS_MS (the
 * engine's own 0 is V.42's 750, still the caller's) */
static void ec_cfg_in(v42ec_cfg_t *c, const v90m_ec_cfg *cfg)
{
    cfg_in(c, cfg);
    if (!c->originator && c->t400_ms <= 0) c->t400_ms = V42EC_T400_ANS_MS;
}

/* ---- the HST link (v90m_ec_link_hst), two-way: the endpoint's get has
 * the modem as its context, and the modem has the endpoint in hst_ec.
 * Every change goes through hst_pair and hst_unpair, which keep the two
 * consistent, so neither side ever holds the address of an object that
 * is gone: the modem's destroy and reset end the link from its side. */
static hst_link_t *api_hst_get(void *ctx, int *state)
{
    v90m_t *m = ctx;
    if (ORIGINATING(m)) return orig_hst_link(&m->u.o, state);     /* calling (#66) */
    return answer_hst_link(&m->u.a, state);
}

/* the modem e is linked to, NULL for none */
static v90m_t *linked_modem(const v90m_ec_t *e)
{
    return v42ec_linked(&e->e) && e->e.link_get == api_hst_get ? (v90m_t *)e->e.link_ctx : NULL;
}

/* end e's link, from either side: the modem's bit goes while it has not
 * decided (it would offer HST with nobody to answer the caller's LR);
 * after that the decision is made and the call keeps it */
static void hst_release(v90m_t *m, const v90m_ec_t *e)
{
    if (!m) return;
    if (m->hst_ec == e) m->hst_ec = NULL;
    if (!ORIGINATING(m) && !answer_hst_decided(&m->u.a)) m->u.a.cfg.modes &= ~ANS_MODE_HST_LINKED;
}

static void hst_unpair(v90m_ec_t *e)
{
    hst_release(linked_modem(e), e);
    v42ec_set_link(&e->e, NULL, NULL);
}

/* the modem's side: its endpoint, if still linked to it, lets go */
static void hst_drop_ec(v90m_t *m)
{
    v90m_ec_t *e = m->hst_ec;
    m->hst_ec = NULL;
    if (e && linked_modem(e) == m) hst_unpair(e);
}

/* a checked configuration: v42ec_reset keeps the HST link (decision 18),
 * so a host's reset at V90M_EV_CONNECTED keeps an LR taken during our
 * training; with MNP off it unlinks */
int v90m_ec_reset(v90m_ec_t *e, const v90m_ec_cfg *cfg)
{
    v42ec_cfg_t c;
    v90m_t *m;
    if (!e || !cfg || check_ec_cfg(cfg) != V90M_OK) return V90M_EINVAL;
    m = linked_modem(e);
    ec_cfg_in(&c, cfg);
    v42ec_reset(&e->e, &c);
    if (m && !v42ec_linked(&e->e)) hst_release(m, e);   /* MNP off: the link ends both ways */
    return V90M_OK;
}

/* a clean start, on memory of any content: no link */
static void ec_start(v90m_ec_t *e, int owned, const v90m_ec_cfg *cfg)
{
    v42ec_cfg_t c;
    ec_cfg_in(&c, cfg);
    memset(e, 0, sizeof *e);
    e->owned = owned;
    v42ec_init(&e->e, &c);
}

size_t v90m_ec_mem_size(void) { return sizeof(struct v90m_ec); }

v90m_ec_t *v90m_ec_init(void *mem, size_t len, const v90m_ec_cfg *cfg, int *err)
{
    v90m_ec_t *e = mem;
    if (!mem || !cfg || !aligned(mem) || check_ec_cfg(cfg) != V90M_OK) { seterr(err, V90M_EINVAL); return NULL; }
    if (len < sizeof *e) { seterr(err, V90M_ENOMEM); return NULL; }
    ec_start(e, 0, cfg); seterr(err, V90M_OK);
    return e;
}

v90m_ec_t *v90m_ec_create(const v90m_ec_cfg *cfg, int *err)
{
    v90m_ec_t *e;
    if (!cfg || check_ec_cfg(cfg) != V90M_OK) { seterr(err, V90M_EINVAL); return NULL; }
    if (!(e = malloc(sizeof *e))) { seterr(err, V90M_ENOMEM); return NULL; }
    ec_start(e, 1, cfg); seterr(err, V90M_OK);
    return e;
}

void v90m_ec_destroy(v90m_ec_t *e)
{
    if (!e) return;
    hst_unpair(e);              /* the modem keeps no address of ours */
    if (e->owned) free(e);
}

int v90m_ec_link_hst(v90m_ec_t *e, v90m_t *m)
{
    /* MNP asked for: an answerer's cfg.mnp.enable, an originator's
     * hst_orig (v42ec_init turns its MNP off: it never hunts for an LR).
     * Roles as the modem's. Calling, HST comes through the XID alone: the
     * link is needed by V.22bis's CONNECTED (orig_hst_link) */
    if (!e || !m) return V90M_EINVAL;
    if (ORIGINATING(m) ? !e->e.cfg.originator || !e->e.hst_orig : e->e.cfg.originator || !e->e.cfg.mnp.enable)
        return V90M_EINVAL;
    if (ORIGINATING(m) ? m->u.o.connected || m->u.o.phase == ORIG_FAILED : answer_hst_decided(&m->u.a)) return V90M_ESTATE;
    hst_unpair(e);              /* from the modem it had, if any */
    hst_drop_ec(m);             /* one endpoint per modem: the one it had lets go */
    m->hst_ec = e;
    if (!ORIGINATING(m)) m->u.a.cfg.modes |= ANS_MODE_HST_LINKED;
    v42ec_set_link(&e->e, api_hst_get, m);
    return V90M_OK;
}
int    v90m_ec_tx_bit(v90m_ec_t *e) { return v42ec_tx_bit(&e->e); }
void   v90m_ec_rx_bit(v90m_ec_t *e, int bit) { v42ec_rx_bit(&e->e, bit); }
/* NULL (the header): every function checks its object but the two per-bit ones */
int v90m_ec_get_link_status(const v90m_ec_t *e, v90m_link_status *status)
{
    const v42watch_t *w;
    if (!e || !status) return V90M_EINVAL;
    memset(status, 0, sizeof *status);
    if (!e->e.watch_live) return V90M_ESTATE;
    w = &e->e.phase.watch;
    status->state = w->state; status->blocked = w->blocked || e->e.stopped;
    status->normal = w->normal; status->limit = w->limit;
    status->stalls = w->stalls; status->polls = w->polls;
    status->cuts = w->cuts; status->raises = w->raises;
    return V90M_OK;
}

static void ec_tick_modem(v90m_ec_t *e, v90m_t *m, unsigned ms)
{
    v42ec_t *ec = &e->e;
    v42ec_tick(ec, ms);
    if (m && !ORIGINATING(m) && m->u.a.phase == ANS_VFC && m->was_moving) {
        vfc_ans_t *v = &m->u.a.u.vfc;
        if (ec->state == V42EC_CONNECTED && ec->protocol == V42EC_PROTO_LAPM && !ec->stopped) {
            const v42watch_t *w = &ec->phase.watch;
            int blocked = w->blocked || !w->seen ||
                (m->sup.m.evid & (SUP_EV_HOST_GAP | SUP_EV_HOST_SLIP | SUP_EV_DEAD | SUP_EV_LOST));
            vfc_ans_feedback(v, w->state == V42WATCH_RETRY || w->state == V42WATCH_POLL,
                             blocked, w->ack);
        } else vfc_ans_feedback(v, 0, 1, 0);
    }
    /* the far end answers nothing while the line looks up (a receiver that
     * is itself lost has its own rules): train again before N400 */
    if (m && m->was_moving && !m->was_ended && v42ec_want_retrain(ec)
        && !(m->sup.m.evid & (SUP_EV_DEAD | SUP_EV_LOST)))
        v42ec_retrain_asked(ec, ask_retrain(m, CEV_EC_DUE) == V90M_OK);
}

int v90m_ec_tick_modem(v90m_ec_t *e, v90m_t *m, unsigned ms)
{
    if (!e || !m || !!ORIGINATING(m) != !!e->e.cfg.originator) return V90M_EINVAL;
    if (m->busy || (m->hst_ec && m->hst_ec != e) ||
        (linked_modem(e) && linked_modem(e) != m)) return V90M_ESTATE;
    ec_tick_modem(e, m, ms);
    return V90M_OK;
}

void v90m_ec_tick(v90m_ec_t *e, unsigned ms)
{
    if (e) ec_tick_modem(e, linked_modem(e), ms);
}
void   v90m_ec_line_stopped(v90m_ec_t *e) { if (e) v42ec_line_stopped(&e->e); }
void   v90m_ec_line_restored(v90m_ec_t *e) { if (e) v42ec_line_restored(&e->e); }
int v90m_ec_set_mnp5(v90m_ec_t *e, int enable)
{
    if (!e || !e->e.cfg.mnp.enable || (enable != 0 && enable != 1)
        || (enable && e->e.cfg.comp_policy == V42COMP_NEVER)) return V90M_EINVAL;
    if (e->e.tx_seen || e->e.protocol == V42EC_PROTO_MNP ||
        (e->e.state != V42EC_DETECT && e->e.state != V42EC_ESTABLISH)) return V90M_ESTATE;
    e->e.mnp5_enabled = (uint8_t)enable;
    return V90M_OK;
}

int    v90m_ec_set_rates(v90m_ec_t *e, int tx_bps, int rx_bps)
{
    if (!e || v42ec_set_rates(&e->e, tx_bps, rx_bps) != 0) return V90M_EINVAL;
    return V90M_OK;
}
size_t v90m_ec_write(v90m_ec_t *e, const uint8_t *d, size_t n) { return e && d ? v42ec_write(&e->e, d, n) : 0; }
size_t v90m_ec_write_space(const v90m_ec_t *e) { return e ? v42ec_write_space(&e->e) : 0; }
size_t v90m_ec_read(v90m_ec_t *e, uint8_t *d, size_t max) { return e && d ? v42ec_read(&e->e, d, max) : 0; }
size_t v90m_ec_read_avail(const v90m_ec_t *e) { return e ? v42ec_read_avail(&e->e) : 0; }
/* the yes-or-no ones give for NULL the answer that ends a wait on them:
 * tx_idle yes (nothing is owed), tx_busy and get_break no */
int    v90m_ec_tx_idle(const v90m_ec_t *e) { return e ? v42ec_tx_idle(&e->e) : 1; }
int    v90m_ec_tx_busy(const v90m_ec_t *e) { return e ? v42ec_tx_busy(&e->e) : 0; }
void   v90m_ec_release(v90m_ec_t *e) { if (e) v42ec_release(&e->e); }
void   v90m_ec_abort(v90m_ec_t *e) { if (e) v42ec_abort(&e->e); }
int    v90m_ec_send_break(v90m_ec_t *e, int opt, int len10ms)
{
    if (!e || (opt != V90M_BRK_NONDESTRUCTIVE_INSEQ && opt != V90M_BRK_NONDESTRUCTIVE_EXPEDITED
               && opt != V90M_BRK_DESTRUCTIVE_EXPEDITED)) return V90M_EINVAL;
    return v42ec_send_break(&e->e, opt, len10ms) == 0 ? V90M_OK : V90M_ESTATE;
}
int    v90m_ec_get_break(v90m_ec_t *e, int *opt, int *len10ms) { return e && opt && len10ms ? v42ec_get_break(&e->e, opt, len10ms) : 0; }
int    v90m_ec_state(const v90m_ec_t *e) { return e ? v42ec_state(&e->e) : V90M_EINVAL; }

void v90m_ec_get_status(const v90m_ec_t *e, v90m_ec_status *st)
{
    v42ec_status_t s;
    if (!e || !st) return;
    v42ec_get_status(&e->e, &s);
    status_out(st, &s, &e->e);
}

/* the endpoint's values are the API's (v42.h, hst_link.h) */
typedef char v90m_check_hst_info[(SAME(V42EC_HST_VIA_NONE, V90M_HST_VIA_NONE) && SAME(V42EC_HST_VIA_LR, V90M_HST_VIA_LR)
                                  && SAME(V42EC_HST_VIA_XID, V90M_HST_VIA_XID) && SAME(HST_XID_BY_NONE, V90M_HST_BY_NONE)
                                  && SAME(HST_XID_BY_DM, V90M_HST_BY_DM) && SAME(HST_XID_BY_CARRIER, V90M_HST_BY_CARRIER)) ? 1 : -1];

int v90m_ec_get_hst_info(const v90m_ec_t *e, v90m_hst_info *info)
{
    v42ec_hst_info_t h;
    if (!e || !info) return V90M_EINVAL;
    v42ec_get_hst_info(&e->e, &h);
    info->via = h.via;
    info->their_flags = h.t_flags; info->their_rates = h.t_rates; info->their_f1 = h.t_f1;
    info->our_flags = h.o_flags; info->our_rates = h.o_rates; info->our_f1 = h.o_f1;
    info->trigger = h.by;
    return V90M_OK;
}

v42ec_t *v90m__ec(v90m_ec_t *e) { return &e->e; }

/* the bounds in the header hold on this platform */
typedef char v90m_check_mem[sizeof(struct v90m) <= V90M_MEM_SIZE ? 1 : -1];
typedef char v90m_check_ec_mem[sizeof(struct v90m_ec) <= V90M_EC_MEM_SIZE ? 1 : -1];
typedef char v90m_check_async_mem[sizeof(struct v90m_async) <= V90M_ASYNC_MEM_SIZE ? 1 : -1];

/* the menus as the engine that ran V.8 has them (nothing changes them
 * after V.8) */
void v90m_get_negotiation(const v90m_t *m, v90m_negotiation *n)
{
    const v8_menu_t *cm, *jm;
    if (!m || !n) return;
    memset(n, 0, sizeof *n);
    n->trying = (v90m_conn)m->neg.trying;
    n->basis = (v90m_basis)m->neg.basis;
    if (ORIGINATING(m)) {
        if (!m->u.o.v8.jm_seen) return;
        cm = &m->u.o.v8.cfg.local; jm = &m->u.o.v8.jm;
    } else {
        if (m->u.a.v8.njm <= 0) return;
        cm = &m->u.a.v8.cm; jm = &m->u.a.v8.jm;
    }
    n->far_menu = 1;
    n->cm_modes = cm->modes; n->jm_modes = jm->modes;
    /* the three bits sent (V8_PCM_NO_V34_DATA is a local menu's own) */
    n->cm_pcm = cm->has_pcm ? cm->pcm & 7u : 0; n->jm_pcm = jm->has_pcm ? jm->pcm & 7u : 0;
}

/* what a sized getter found (t, full octets) into the program's struct of
 * size: as much of it as both know. Each such struct begins with its size_t
 * size, set to what was given; the members of a later program's larger
 * struct, which this library does not know, read 0 */
static int give(void *to, size_t size, void *t, size_t full)
{
    size_t n = size < full ? size : full;
    memcpy(t, &n, sizeof n);
    memcpy(to, t, n);
    if (size > n) memset((uint8_t *)to + n, 0, size - n);
    return (int)full;
}

int v90m_get_v32_start(const v90m_t *m, v90m_v32_start *s, size_t size)
{
    v90m_v32_start t;
    if (!m || !s || size < sizeof t.size) return V90M_EINVAL;
    memset(&t, 0, sizeof t);
    if (ORIGINATING(m) ? m->diag.iphase == ORIG_V32 : m->diag.iphase == ANS_V32) {
        const v32_t *v = ORIGINATING(m) ? &m->u.o.e.leg.v32 : &m->u.a.u.v32;
        t.present = 1;
        t.receiver = v->rx.mode;
        t.turnaround = ORIGINATING(m) ? v->nt : v->mt;
        t.rate_word = v->rx.rate_word;
        t.repeats = v->rx.rate_seen;
        t.e_word = v->rx.e_word;
        t.uncoded = v->rx.mode == V32_RX_DATA && v->rx.rate == 2 && v->rx.uncoded;
        switch (v->state == V32S_FAILED ? (v32_state)v->failed_state : v->state) {
        case V32S_R1: t.waiting = V90M_V32_WAIT_S; break;
        case V32S_WAIT: t.waiting = V90M_V32_WAIT_S_AFTER_MT; break;
        case V32S_RXTRAIN: t.waiting = V90M_V32_WAIT_R2; break;
        case V32S_C_LISTEN: t.waiting = V90M_V32_WAIT_R1; break;
        case V32S_C_R2: t.waiting = V90M_V32_WAIT_R3; break;
        case V32S_R3: case V32S_C_B1: t.waiting = V90M_V32_WAIT_E; break;
        default: break;
        }
    }
    return give(s, size, &t, sizeof t);
}

int v90m_get_step(const v90m_t *m, v90m_step *s, size_t size)
{
    v90m_step t;
    if (!m || !s || size < sizeof t.size) return V90M_EINVAL;
    memset(&t, 0, sizeof t);
    t.step = V90M_CONN_NONE; t.step_ms = -1; t.ans_ms = -1;
    if (!ORIGINATING(m)) {
        const answer_t *a = &m->u.a;
        if (a->ans_ms != ANS_MS_NONE) t.ans_ms = a->ans_ms;
        if (a->step != ANS_MOD_NONE) { t.step = (v90m_conn)a->step; t.step_ms = a->step_ms; }
    }
    return give(s, size, &t, sizeof t);
}

/* v90m_status.tx_sym_rate / rx_sym_rate (0.8.1): the symbols a second of
 * the data mode in force or last reached, read from the engine of the
 * modulation that state.modulation names. That modulation is set only in
 * data mode and only ever names the engine that reached it: the calling
 * side's union changes engine before data mode alone (V.34 to x2 or
 * K56flex), and the answerer's engines that share its union never meet in
 * one call (answer.h). Through a retrain the engine's own stays until its
 * Phase 3 starts the next (V.34's v34dx_init, V.90's p34d_init, ...), so a
 * retrain at a new symbol rate shows it from there, before its data mode;
 * a V.90 retrain into V.92's engine (or back) leaves the other's storage
 * as it was. A PCM direction is 8000 */
#define PCM_SYMS 8000
static void sym_rates_of(const v90m_t *m, int *tx, int *rx)
{
    *tx = *rx = 0;
    if (ORIGINATING(m)) {
        const orig_t *o = &m->u.o;
        switch (o->modulation) {
        case ORIG_MOD_V34: *tx = *rx = o->e.v34.dx.cfg.sym_rate; break;   /* both directions (v34dx.h) */
        case ORIG_MOD_V90: *tx = o->e.v90.mod.sym_rate; *rx = PCM_SYMS; break;
        case ORIG_MOD_V92: *tx = *rx = PCM_SYMS; break;                     /* PCM upstream */
        case ORIG_MOD_X2:  *tx = o->e.x2.mod.sym_rate; *rx = PCM_SYMS; break;
        case ORIG_MOD_K56: *tx = o->e.k56.mod.sym_rate; *rx = PCM_SYMS; break;
        default: break;                                 /* no V.34-family data mode */
        }
        return;
    }
    switch (m->u.a.modulation) {
    case ANS_MOD_V34: *tx = *rx = m->u.a.v34.dx.cfg.sym_rate; break;         /* V.90's INFO1a's V.34 too */
    case ANS_MOD_V90: *tx = PCM_SYMS; *rx = m->u.a.p34.cfg.sym_rate; break;   /* V.92 with V.34 upstream too */
    case ANS_MOD_V92: *tx = *rx = PCM_SYMS; break;
    case ANS_MOD_X2:  *tx = PCM_SYMS; *rx = m->u.a.u.x2.sym_rate; break;
    case ANS_MOD_K56: *tx = PCM_SYMS; *rx = K56D_SYM_RATE; break;
    default: break;
    }
}

static void echo_of(const v90m_t *m, v90m_echo *e)
{
    v34dx_echo_t x;
    int r = ORIGINATING(m) ? orig_v34_echo(&m->u.o, &x) : answer_v34_echo(&m->u.a, &x);
    if (r != 0 && !ORIGINATING(m)) r = answer_p34_echo(&m->u.a, &x);
    memset(e, 0, sizeof *e);
    e->size = sizeof *e;
    if (r != 0) {
        e->in_db10 = e->res_db10 = e->near_delay = e->near_peak = e->near_loss_db10 = -1;
        e->far_delay = e->far_peak = e->far_loss_db10 = -1;
        return;
    }
    e->valid = 1;
    e->in_db10 = x.in_db10; e->res_db10 = x.res_db10;
    e->near_delay = x.near_delay; e->near_peak = x.near_peak; e->near_loss_db10 = x.near_loss_db10;
    e->far_delay = x.far_delay; e->far_peak = x.far_peak; e->far_loss_db10 = x.far_loss_db10;
}

int v90m_get_echo(const v90m_t *m, v90m_echo *e, size_t size)
{
    v90m_echo t;
    if (!m || !e || size < sizeof t.size) return V90M_EINVAL;
    echo_of(m, &t);
    return give(e, size, &t, sizeof t);
}

/* V.FC's frames (vfc/vfc_ans.h, vfc/vfc_call.h): the engine's own record,
 * there while the answerer's union holds it (its phase now, or the last
 * before the end); calling, from our 800 Hz on */
static void vfc_of_call(const v90m_t *m, v90m_vfc *f)
{
    const orig_t *o = &m->u.o;
    const vfc_call_t *v = &o->vfc;
    int i;
    if (o->phase != ORIG_VFC && m->diag.iphase != ORIG_VFC) return;
    f->valid = 1;
    for (i = 0; i < 5; i++) { f->c[i] = vfc_c8_fixed[i]; f->c_copies[i] = v->c_sent[i]; }
    for (i = 0; i < 7; i++) f->a[i] = v->af[i];
    f->c_other = v->af_other;
    if (v->alt_at >= 0) f->onset_ms = (int)(v->alt_at / 8);
}
static void vfc_of(const v90m_t *m, v90m_vfc *f)
{
    const vfc_ans_t *v = &m->u.a.u.vfc;
    int i;
    memset(f, 0, sizeof *f);
    f->size = sizeof *f;
    f->idle_bits = f->onset_ms = -1;
    if (ORIGINATING(m)) { vfc_of_call(m, f); return; }
    if (m->u.a.phase != ANS_VFC && m->diag.iphase != ANS_VFC) return;
    f->valid = 1;
    for (i = 0; i < 5; i++) { f->c[i] = v->cf[i]; f->c_copies[i] = v->cf_n[i]; }
    f->c_other = v->cf_other;
    for (i = 0; i < 7; i++) f->a[i] = vfc_a8_fixed[i];
    if (v->state != VFCA_ANS) {
        f->idle_bits = v->a8.n_idle;
        if (v->onset_at >= 0) f->onset_ms = v->onset_at / 8;
    }
}

int v90m_get_vfc(const v90m_t *m, v90m_vfc *f, size_t size)
{
    v90m_vfc t;
    if (!m || !f || size < sizeof t.size) return V90M_EINVAL;
    vfc_of(m, &t);
    return give(f, size, &t, sizeof t);
}

/* sum, the squares of n samples of what the canceller left, as dBm0 x 10
 * (vfc_ans.c's floors: a mean square of 78000 is -35 dBm0); -999 none (n
 * 0). A sum of 0 counts as 1: under any line's noise */
#define VFC_DBM10_NONE (-999)
static int vfc_dbm10(int64_t sum, int64_t n)
{
    int d;
    if (n <= 0) return VFC_DBM10_NONE;
    d = probe_db10(sum > 0 ? sum : 1, n * 78000) - 350;
    return d < VFC_DBM10_NONE + 1 ? VFC_DBM10_NONE + 1 : d;
}

/* V.FC's answerer's start-up (vfc/vfc_ans.h): the engine's record as it
 * stands, frozen at a failure (vfc_ans_tick runs no more) and kept, as
 * vfc_of's, while the answerer's union holds it. Its error is the
 * start-up's: latched at data mode, where the caller's E is heard
 * (rx_data_at; nothing fails between it and our E), so a connected
 * call's end (VFCA_ERR_CLEARDOWN, VFCA_ERR_LOST) leaves it 0 */
static void vfc_start_of(const v90m_t *m, v90m_vfc_start *s)
{
    const vfc_ans_t *v = &m->u.a.u.vfc;
    memset(s, 0, sizeof *s);
    s->size = sizeof *s;
    s->rx_sw = -1; s->line_db10 = -1;
    s->s_ms = -1; s->s_dbm10 = s->res_dbm10 = VFC_DBM10_NONE; s->e_after_sw = -1;
    if (ORIGINATING(m) || (m->u.a.phase != ANS_VFC && m->diag.iphase != ANS_VFC)) return;
    s->valid = 1;
    s->error = v->err && v->rx_data_at < 0 ? V90M_DIAG_CODE(DG_VFC, v->err) : 0;
    if (v->s_at >= 0) s->s_ms = v->s_at / 8;
    if (v->s_peak > 0) s->s_dbm10 = vfc_dbm10(v->s_peak, 40);      /* a 5 ms block (vfc_ans.c E_BLOCK) */
    s->res_dbm10 = vfc_dbm10(v->res_acc, v->res_n);
    if (v->rx_data_at >= 0 && v->rx_sw >= 0) s->e_after_sw = v->rx_data_at - 1 - v->rx_sw;
    s->rx_sw = v->rx_sw;
    s->r_far = v->r_far;
    s->r_ours = v->r_ours;
    if (v->r_ours) s->line_db10 = v->line_db10;
    s->known_bad = (int)v->known_bad;
    if (v->t1_sw) s->t1_sw = (int)v->t1_sw - (VFC_S1_LEN + VFC_SBAR_LEN);
    s->webtv = v->webtv;
    s->c0 = v->cf[0];
    s->c0_webtv = v->cf_n[0] && v->cf[0] == VFC_C0_WEBTV;
    s->cx = v->cx;
    s->win = v->win;
    s->win_bits = v->nbits < 64 ? (int)v->nbits : 64;
    s->s_late = v->s_late;
    s->s_drops = v->s_drops;
    s->drop_bad = v->drop_bad;
    s->n_rec = v->msg.n;
    { int i; for (i = 0; i < 6; i++) s->rec[i] = v->msg.rec[i]; }
    s->clock_ppm = v->clock_ppm;
    s->rockwell = v->rockwell;
    s->post_ones = v->post_ones & 0x7FFFu;
    if (s->post_ones > 4096) s->post_ones = 4096;
    s->r_repeated = v->r_repeat != 0;
    s->retrain_requests = v->rn_n;
    s->retrain_retries = v->rn_retry;
    s->retrain_rx = v->rn_rx;
    s->retrain_r = v->rn_r;
    s->retrain_e = v->rn_e;
    s->retrain_symbols = (int)v->rn_sym;
}

int v90m_get_vfc_start(const v90m_t *m, v90m_vfc_start *s, size_t size)
{
    v90m_vfc_start t;
    if (!m || !s || size < sizeof t.size) return V90M_EINVAL;
    vfc_start_of(m, &t);
    return give(s, size, &t, sizeof t);
}

int v90m_link_report(v90m_t *m, const v90m_link_counts *c)
{
    v90m_link_counts t;
    dec_link_t *l;
    if (!m || !c || c->size < sizeof t.size) return V90M_EINVAL;
    memset(&t, 0, sizeof t);
    memcpy(&t, c, c->size < sizeof t ? c->size : sizeof t);
    l = &m->dec.link;
    l->have = 1; l->peer_busy = t.peer_busy != 0;
    l->i_sent = t.i_sent; l->i_again = t.i_again; l->rej_sent = t.rej_sent; l->rej_got = t.rej_got;
    l->bad = t.bad; l->t401 = t.t401;
    return V90M_OK;
}

static int na_or(int v, int scale) { return v == SUP_NA ? V90M_NA : v * scale; }

int v90m_get_decision(v90m_t *m, v90m_decision *d, size_t size)
{
    v90m_decision t;
    const dec_rec_t *r;
    if (!m || !d || size < sizeof t.size) return V90M_EINVAL;
    if (!m->dec.n) return V90M_ESTATE;
    r = &m->dec.q[m->dec.head];
    memset(&t, 0, sizeof t);
    t.seq = r->seq; t.ms = r->meas.ms; t.shadow = r->shadow;
    /* r->mod is the exact name (conn); modulation as before 0.9.0's records, V.32bis for the family */
    t.conn = (v90m_conn)r->mod;
    t.modulation = t.conn == V90M_CONN_V32 || t.conn == V90M_CONN_V32TERBO ? V90M_CONN_V32BIS : t.conn;
    t.cause = (v90m_cause)r->cause; t.action = (v90m_action)r->action;
    t.rule = (v90m_rule)r->rule;
    t.rx_bps = r->rx_bps; t.tx_bps = r->tx_bps; t.rx_bps_to = r->to100 * 100;
    t.snr_db10 = na_or(r->meas.snr_db10, 1); t.avg_db10 = na_or(r->meas.avg_db10, 1);
    t.margin_db10 = na_or(r->meas.margin_db10, 1); t.fit_bps = na_or(r->meas.fit_bps100, 100);
    t.step_db10 = na_or(r->meas.step_db10, 1); t.best_db10 = na_or(r->meas.best_db10, 1);
    t.level_db10 = na_or(r->meas.level_db10, 1); t.below_best_s = r->meas.below_best_s;
    t.since_hole_ms = r->meas.since_hole_ms == SUP_NONE_MS ? -1 : r->meas.since_hole_ms;
    t.evid = r->meas.evid | (r->b1 ? SUP_EV_B1_BAD : 0u);
    t.echo_move = r->meas.echo_move;
    if (r->link.have) {
        t.link.size = sizeof t.link; t.link.peer_busy = r->link.peer_busy;
        t.link.i_sent = r->link.i_sent; t.link.i_again = r->link.i_again;
        t.link.rej_sent = r->link.rej_sent; t.link.rej_got = r->link.rej_got;
        t.link.bad = r->link.bad; t.link.t401 = r->link.t401;
    }
    m->dec.head = (uint8_t)((m->dec.head + 1) % DEC_Q); m->dec.n--;
    return give(d, size, &t, sizeof t);
}

const char *v90m_action_name(v90m_action a)
{
    static const char *const names[] = { "none", "coast", "repair", "reneg_same", "rate_down", "retrain", "rate_up", "give_up" };
    return (unsigned)a < sizeof names / sizeof names[0] ? names[a] : "?";
}

typedef char dec_check_rules[(int)V90M_RULE_RESYNC == SUPR_RESYNC && (int)V90M_RULE_UP_REFUSED == SUPR_UP_REFUSED
                              && (int)V90M_RULE_V90A_UP == SUPR_V90A_UP && (int)V90M_RULE_V32_GIVE_UP == SUPR_V32_GIVE_UP
                              && (int)V90M_RULE_X2_DEAF == SUPR_X2_DEAF && (int)V90M_RULE_V22_LOST == SUPR_V22_LOST
                              && (int)V90M_RULE_HST_ASK == SUPR_HST_ASK && (int)V90M_RULE_SUP_DEAD == SUPR_SUP_DEAD
                              && (int)V90M_RULE_SUP_ROOM == SUPR_SUP_ROOM && (int)V90M_RULE_ECHO_WAIT == SUPR_ECHO_WAIT
                              && (int)V90M_RULE_ECHO_RENEG == SUPR_ECHO_RENEG && (int)V90M_RULE_V32_SLIP == SUPR_V32_SLIP
                              && (int)V90M_RULE_NOISY_TRAINING == SUPR_NOISY_TRAINING
                              && (int)V90M_RULE_V92_OFF == SUPR_V92_OFF && (int)V90M_RULE_V92_FRAMES == SUPR_V92_FRAMES
                              && (int)V90M_RULE_V90A_SLIP == SUPR_V90A_SLIP
                              && (int)V90M_RULE_HST_CAP == SUPR_HST_CAP && (int)V90M_RULE_HST_LOUDER == SUPR_HST_LOUDER
                              && (int)V90M_RULE_VFC_LOST == SUPR_VFC_LOST && (int)V90M_RULE_V90D_SLIP == SUPR_V90D_SLIP
                              && (int)V90M_RULE_V92D_SLIP == SUPR_V92D_SLIP && (int)V90M_RULE_V34_SLIP == SUPR_V34_SLIP
                              && (int)V90M_RULE_ECHO_ARMED == SUPR_ECHO_ARMED
                              && (int)V90M_RULE_V92_NO_RATE == SUPR_V92_NO_RATE
                              && (int)V90M_RULE_VFC_TX_TRIAL == SUPR_VFC_TX_TRIAL
                              && (int)V90M_RULE_VFC_TX_RESTORE == SUPR_VFC_TX_RESTORE
                              && (int)V90M_RULE_V92_GARBLED == SUPR_V92_GARBLED
                              && SUPR_V92_GARBLED + 1 == SUPR_COUNT ? 1 : -1];

const char *v90m_rule_name(v90m_rule rule)
{
    static const char *const names[] = {
        "none", "b1_ours_step", "b1_far_retrain", "b1_fail", "dead", "slow_frames", "resync", "resync_bypass",
        "resync_f19", "drop", "lost", "frames", "host_slip", "host_slip_bypass", "host_slip_refused",
        "up_step", "far_restore", "up_refused",
        "v90a_level", "v90a_collapse", "v90a_regrace", "v90a_spent", "v90a_noise", "v90a_up",
        "v32_drop", "v32_up", "v32_retrain", "v32_give_up",
        "x2_b1", "x2_frames", "x2_lost", "x2_deaf",
        "v22_no_sync", "v22_no_answer", "v22_lost",
        "hst_ask",
        "sup_dead", "sup_lost", "sup_slip", "sup_hole", "sup_step", "sup_long", "sup_unknown", "sup_noise", "sup_room",
        "echo_wait", "echo_b1_wait", "echo_moved", "echo_b1_resume", "echo_tx_slip", "echo_reneg",
        "v32_slip", "noisy_training", "v92_off", "v92_mild", "v92_frames", "v90a_slip", "hst_cap", "hst_quieter",
        "hst_louder", "vfc_lost", "v90d_slip", "v92d_slip", "v34_slip", "echo_armed", "v92_no_rate",
        "vfc_tx_trial", "vfc_tx_restore", "v92_garbled" };
    typedef char rows[sizeof names / sizeof names[0] == SUPR_COUNT ? 1 : -1];
    (void)sizeof(rows);
    return (unsigned)rule < sizeof names / sizeof names[0] ? names[rule] : "?";
}

/* API-I1 (owner D-F3): every getter's struct, filled by the getter itself,
 * in one; a smaller size gets its prefix (a program built against an
 * earlier, shorter v90m_status) */
int v90m_get_status(const v90m_t *m, v90m_status *s, size_t size)
{
    v90m_status t;
    if (!m || !s || size < sizeof t.size) return V90M_EINVAL;
    memset(&t, 0, sizeof t);
    v90m_get_state(m, &t.state);
    v90m_get_stats(m, &t.stats);
    v90m_get_diag(m, &t.diag);
    v90m_get_v34_cap(m, &t.v34_cap);
    v90m_get_restarts(m, &t.restarts);
    v90m_get_k56(m, &t.k56);
    v90m_get_x2(m, &t.x2);
    v90m_get_qc(m, &t.qc);
    v90m_get_data_end(m, &t.data_end);
    v90m_get_negotiation(m, &t.negotiation);
    t.line = m->line.n;
    sym_rates_of(m, &t.tx_sym_rate, &t.rx_sym_rate);
    echo_of(m, &t.echo);
    vfc_of(m, &t.vfc);
    return give(s, size, &t, sizeof t);
}

/* an INFO0 as v90m_info0 has it: i, and its bits from 12 to last */
static void info0_of(const info0_t *i, int ours, v90m_info0 *o)
{
    uint8_t bits[INFO_MAX_BITS];
    int k, last = ours ? 41 : 28;
    if (ours) (void)info0d_build(i, bits); else (void)info0a_build(i, bits);
    o->bits = 0;
    for (k = 12; k <= last; k++) o->bits |= (uint32_t)(bits[k] & 1) << (k - 12);
    o->sr2743 = i->sr2743; o->sr2800 = i->sr2800; o->sr3429 = i->sr3429;
    o->allow3429 = i->allow3429; o->max_sr_diff = i->max_sr_diff; o->c1664 = i->c1664;
    o->v92 = i->v92; o->up3429 = ours ? i->up3429 : 0;
}

/* 0.9.0: the answerer's V.90 / V.92 Phase 2 (p2d_t), as include/v90modem.h
 * describes v90m_phase2_t */
int v90m_get_phase2(const v90m_t *m, v90m_phase2_t *p, size_t size)
{
    static const int32_t sr_hz[6] = { 2400, 2743, 2800, 3000, 3200, 3429 };
    v90m_phase2_t t;
    const answer_t *a;
    const p2d_t *d;
    info0_t i0;
    int k;
    if (!m || !p || size < sizeof t.size) return V90M_EINVAL;
    if (ORIGINATING(m)) return V90M_ENOTSUP;
    a = &m->u.a; d = &a->p2;
    /* done in this call (a V.8 call that chose V.34, x2 or K56flex never
     * runs p2d: v90m_init and v90m_reset leave it zeroed, P2D_INFO0) */
    if (d->state != P2D_DONE) return V90M_ESTATE;
    memset(&t, 0, sizeof t);
    t.mode = d->mode == P2D_MODE_V92 ? V90M_P2_V92 : d->mode == P2D_MODE_V90 ? V90M_P2_V90 : V90M_P2_V34;
    t.short_p2 = (d->v92 & P2D_V92_SHORT_RAN) != 0;
    t.info0_exchanged = d->n_info0d > 0;
    p2d_info0d(d, 0, &i0);
    info0_of(&i0, 1, &t.ours);
    info0_of(&d->info0a, 0, &t.peer);
    if (!t.short_p2) {
        for (k = 0; k < 6; k++) {
            t.info1d[k].max_rate = d->info1d.sr[k].max_rate;
            t.info1d[k].hi_carrier = d->info1d.sr[k].hi_carrier;
            t.info1d[k].preemph = d->info1d.sr[k].preemph;
        }
        t.info1d_min_pwr_red = d->info1d.min_pwr_red;
        t.info1d_add_pwr_red = d->info1d.add_pwr_red;
        t.info1d_freq_off = d->info1d.freq_off;
        /* as send_info1d chose the form */
        t.info1d_table17 = (d->v92 & P2D_V92_ON) && d->peer_v92;
        t.info1d_pcm_up = t.info1d_table17 && d->pcm_up;
        t.probed = 1;
        t.tilt_valid = p2d_tilt_db10(d->rx_level, &k);
        t.tilt_db10 = k;
    }
    t.up_sr = d->info1a.up_sr;
    t.up_sym_rate = d->info1a.up_sr <= 5 ? sr_hz[d->info1a.up_sr] : d->info1a.up_sr == 6 ? PCM_SYMS : 0;
    if (d->info1a.up_sr <= 5 && !t.short_p2) {
        t.up_hi_carrier = d->info1d.sr[d->info1a.up_sr].hi_carrier;
        t.up_preemph = d->info1d.sr[d->info1a.up_sr].preemph;
        t.up_max_rate = d->info1d.sr[d->info1a.up_sr].max_rate;
    }
    t.down_sr = d->info1a.v90 ? 6 : d->info1a.down_sr;
    t.info1a_hi_carrier = d->info1a.hi_carrier;
    t.info1a_preemph = d->info1a.preemph;
    t.info1a_max_rate = d->info1a.max_rate;
    t.info1a_md_len = d->info1a.md_len;
    t.info1a_uinfo = d->info1a.v90 ? d->info1a.uinfo : 0;
    t.info1a_freq_off = d->info1a.pcm ? 0 : d->info1a.freq_off;
    t.build_tilt_db10 = P2D_3429_TILT_DB10;
    t.build_force3429 = P2D_3429_FORCE;
    /* (0.9.4) Phase 2 done with INFO1a's Table 18 starts v92d in the same
     * tick (ans_v90.c start_v92), and nothing else takes the union until
     * the next Phase 2 is done: u.v92 is this start-up's engine */
    t.b1u_fit = t.mode == V90M_P2_V92 ? a->u.v92.b1u_fit : -1;
    t.build_b1u_min = V92D_B1U_REJECT ? V92D_UP_EST + 1 : V92D_B1U_MIN;
    {
        v90m_state st;
        v90m_get_state(m, &st);
        t.up_bps = st.rx_bps;
        t.down_bps = st.tx_bps;
    }
    if (a->modulation == ANS_MOD_V90) {
        const p34d_t *q = &a->p34;
        t.mp_up_max_bps = q->mp.max_rate * 2400;
        t.mp_up_rates = q->mp.rates;
        t.cp_up_rates = q->peer_up_rates;
        t.cp_down_bps = q->down_rate;   /* from the caller's last CP (p34d's on_cp) */
    }
    return give(p, size, &t, sizeof t);
}
