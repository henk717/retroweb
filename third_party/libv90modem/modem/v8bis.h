/* K56flex's Phase 1 on the answering side: V.8bis with us as the initiating
 * station (V.8bis 9.3), in front of V.8 (docs/history/k56-facts.md "V.8bis
 * signals", "V.8bis messages", "MS test"):
 *   at least 400 ms of silence after answering (10.2.2; ruling C6);
 *   CRe as the real server sent it (ruling C1): 1375 + 2002 Hz for 290 ms
 *     (the shortened first segment, 7.1.3), 400 Hz for 100 ms, 14.6 dB below
 *     our messages;
 *   the client's CRd (1529 + 2225 Hz, then 1900 Hz): its pair must have
 *     begun within V8B_CRD_DEADLINE_MS of CRe's end, and a CRd begun is
 *     received to its end;
 *   V8B_CL_GAP_MS after CRd, our CL (modem/v8bismsg) on V.21 channel 1
 *     (980 / 1180 Hz);
 *   the client's MS on channel 2 (1650 / 1850 Hz), until V8B_MS_WAIT_MS
 *     after our CL ended; V8B_ACK_GAP_MS after it, ACK(1) to an MS that
 *     carries the K56flex block (v8bis_ms_is_k56), NAK(1) to an invalid
 *     frame (7.2.9, 9.8; ruling C6); to an MS for data that leaves the
 *     modulation to V.8 (v8bis_ms_v8, V8B_RES_V8: BinModem's +A8E MS),
 *     ACK(1) when it asks for it (V.8bis 9.7, 9.9.1), else nothing;
 *     nothing to any other valid frame;
 *     NAK(3) (9.5: a mode we do not support or have disabled) to an MS
 *     whose block selects version 1 alone when our CL offered it among
 *     others and accept_v1 is clear (docs/history/k56-facts.md
 *     "Versions": we run version 2's start-up only).
 * The reverse of v8ans' V.21 setup: here we send on the low channel and
 * hear the high one. From CRe's first sample to a CRd, channel 2 is also
 * heard for a QC2a (V.92 9.2.4.2, 0.8.0 F9): one ends CRe at once and the
 * exchange, V8B_RES_QC2A, for the answerer's short Phase 1 (QCA2d).
 * Done in every case; V.8 follows (v8ans, from its own
 * silence), with K56flex agreed or not.
 * Sample-driven, fixed-point, 8000 samples/s, no allocation. */
#ifndef V90D_MODEM_V8BIS_H
#define V90D_MODEM_V8BIS_H
#include <stdint.h>
#include "v21.h"
#include "v8bismsg.h"

typedef enum {
    V8B_SIL,        /* silence after answering */
    V8B_CRE,        /* our CRe (ruling C1: CRe, not MRe) */
    V8B_WAIT_CRD,   /* listening for the client's CRd */
    V8B_CRD,        /* its pair held: until its 1900 Hz ends */
    V8B_GAP_CL, V8B_CL,
    V8B_WAIT_MS,    /* listening for its MS on channel 2 */
    V8B_GAP_ACK, V8B_ACK,   /* ACK(1), NAK(1) to an invalid frame, NAK(3) to version 1 */
    V8B_DONE
} v8b_state;

#define V8B_RES_NONE   0
#define V8B_RES_AGREED 1    /* its MS carried the K56flex block; we sent ACK(1) */
#define V8B_RES_NO_CRD 2
#define V8B_RES_NO_MS  3    /* no MS in time; or a message that is neither an MS with the K56flex
                               block nor an MS for V.8 data (v8bis_ms_v8): nothing sent; or an
                               invalid frame: NAK(1) */
#define V8B_RES_DECLINED 4  /* its MS carried the block but selected version 1: NAK(3) */
#define V8B_RES_V8     5    /* its MS was for data, the modulation left to V.8 (v8bis_ms_v8):
                               ACK(1) when it asked for it (ms_v8 2), else nothing */
#define V8B_RES_QC2A   6    /* V.92 9.2.4.2: its QC2a (v8bis_qc2a_parse) during or after our
                               CRe, before any CRd: CRe stopped at once; qc_wxyz, qc_lapm */

#define V8B_SIL_MS          400
#define V8B_CRE_DUAL_MS     290
#define V8B_CRE_TONE_MS     100
#define V8B_CRD_DEADLINE_MS 1000    /* from the end of CRe: CRd's pair begun by then */
#define V8B_CRD_MAX_MS      1000    /* from the pair held to its 1900 Hz ended */
#define V8B_CL_GAP_MS       120     /* from the end of CRd */
#define V8B_MS_WAIT_MS      1500    /* from the end of our CL */
#define V8B_ACK_GAP_MS      180     /* from the end of its MS */

/* the CRd detector (0.8.0, spec K8): 10 ms windows every 5 ms (two
 * windows of V8B_CRD_BLOCK samples, staggered by half of one), the share
 * of each window's power at 1529, 2225 and 1900 Hz. A Cisco gateway was
 * seen muting the dual tone of V.8bis after 23 to 40 ms; a detector of
 * fixed 20 ms blocks then caught it on 24 % of calls, one of windows like
 * these that span 20 ms on all [spec K8, HW]. Before 0.8.0: 10 ms blocks,
 * the pair held 150 ms (D-Modem's server's 15 blocks) */
#define V8B_CRD_NONE 0
#define V8B_CRD_TONE 1      /* the 1529 + 2225 Hz pair in V8B_CRD_SPAN windows in a row
                               (20 ms), or its 1900 Hz in V8B_CRD_1900_SPAN (60 ms) */
#define V8B_CRD_END  2      /* then its 1900 Hz ended: about a window ago */
#define V8B_CRD_BLOCK 80    /* a window: 10 ms */
#define V8B_CRD_HOP   40    /* a window ends every 5 ms */
#define V8B_CRD_SPAN  3     /* windows in a row with the pair: 20 ms of it */
#define V8B_CRD_1900_SPAN 11    /* ... with 1900 Hz alone: 60 ms ([OURS]: under the 100 ms sent,
                                   for a CRd whose pair was muted) */

typedef struct {
    uint32_t ph[3];
    int32_t  re[2][3], im[2][3];    /* the two windows' sums */
    int64_t  pw[2];
    int      n[2];          /* samples in each window (the second starts V8B_CRD_HOP late) */
    int      run;           /* windows in a row with the pair */
    int      run1900;       /* ... with 1900 Hz alone */
    int      phase;         /* 0 looking, 1 the pair held, 2 in its 1900 Hz */
    int      miss;          /* windows with another signal since the pair (silence: none) */
    int      pair_now;      /* the last whole window had the pair */
} v8bis_crd_t;

void v8bis_crd_init(v8bis_crd_t *d);
/* one received sample; V8B_CRD_TONE and V8B_CRD_END once each, at the end
 * of the block that decided it */
int  v8bis_crd_tick(v8bis_crd_t *d, int16_t x);

typedef struct {
    v8b_state   state;
    int32_t     t;              /* samples in this state */
    int16_t     amp;            /* the messages' peak */
    int16_t     a_dual, a_tone; /* CRe's, each tone's peak */
    uint32_t    ph1, ph2;
    v8bis_crd_t crd;
    v21mod_t    mod;
    v21demod_t  dem;
    int64_t     squelch;
    int         level;          /* the demodulator's last line level */
    int32_t     clk;            /* bit clock: + 300 a sample, a bit at 8000 */
    v8bis_rx_t  rx;
    uint8_t     bits[V8B_MAXBITS];
    int         nbits, pos;
    uint8_t     msg[V8B_MAXOCT];
    int         ns_form;
    int         vers;           /* the versions our CL offers (V8B_VERS_*), as sent
                                   (v8bis_cl_versions: the 7-octet block, version 1) */
    int         accept_v1;      /* an MS selecting version 1 is acknowledged too */
    int         cl_sent;        /* our CL went out */
    int         ms_ver;         /* the version octet of its MS's K56flex block, -1 none */
    int         ms_v8;          /* v8bis_ms_v8 of its MS (2: ACK(1) asked for), 0 none */
    int         qc_wxyz, qc_lapm;   /* its QC2a's (V8B_RES_QC2A) */
    int         result;
} v8bis_t;

/* ---- the responding station (0.8.0 calling plan C5: the K56flex client) ----
 *
 * The calling modem's side of the same exchange (V.8bis transaction 10 or
 * 12; docs/history/k56-facts.md "V.8bis signals", "NS block", "Versions"):
 *   listening for the initiator's CRe or MRe: its 1375 + 2002 Hz pair in
 *     V8R_CRE_SPAN windows of 10 ms in a row (20 ms), then its second
 *     segment (400 Hz CRe, 650 Hz MRe) to its end (or the pair gone into
 *     silence for V8R_SEG2_MS: a muted second segment);
 *   V8R_CRD_GAP_MS later our CRd: 1529 + 2225 Hz for 400 ms (each tone at
 *     half the messages' peak), 1900 Hz for 100 ms at their peak;
 *   the initiator's CL on V.21 channel 1 (980 / 1180 Hz), until
 *     V8R_CL_WAIT_MS after our CRd: its K56flex block (v8bis_cl_is_k56) and
 *     the versions it offers; none in common with ours (vers): nothing sent
 *     (the WebTV controller's rule, "Versions"), V8R_RES_NO_COMMON;
 *   V8R_MS_GAP_MS after it our MS on channel 2 (1650 / 1850 Hz):
 *     v8bis_ms_octets, the highest common version selected;
 *   the initiator's ACK(1) (V8R_RES_AGREED) or a NAK (V8R_RES_NAK) on
 *     channel 1 within V8R_ACK_WAIT_MS of our MS, else V8R_RES_NO_ACK.
 * Then V8R_DONE, silent: V.8 follows (the owner's). The initiator paths
 * above are not used and do not change. */
typedef enum {
    V8R_LISTEN,     /* waiting for CRe / MRe */
    V8R_SEG2,       /* its pair held: until its second segment ends */
    V8R_GAP_CRD, V8R_CRD,
    V8R_WAIT_CL,
    V8R_GAP_MS, V8R_MS,
    V8R_WAIT_ACK,
    V8R_DONE
} v8r_state;

#define V8R_RES_NONE      0
#define V8R_RES_AGREED    1     /* ACK(1) to our MS */
#define V8R_RES_NAK       2     /* a NAK to our MS (nak: its octet) */
#define V8R_RES_NO_CL     3     /* no CL, or a message other than a K56flex CL */
#define V8R_RES_NO_COMMON 4     /* its CL offers no version of ours: no MS sent */
#define V8R_RES_NO_ACK    5     /* nothing after our MS */

#define V8R_CRE_SPAN     3      /* windows of the pair in a row: 20 ms */
#define V8R_SEG2_MS      150    /* the pair gone, no second segment: taken as ended [OURS] */
#define V8R_CRE_MISS     4      /* windows of neither the pair nor the second segment between them */
#define V8R_CRD_GAP_MS   60     /* CRe's end to our CRd [OURS: the real client's was about 70] */
#define V8R_CRD_DUAL_MS  400
#define V8R_CRD_TONE_MS  100
#define V8R_CL_WAIT_MS   1500   /* from our CRd's end */
#define V8R_MS_GAP_MS    100    /* from the CL's end [OURS: the real client's about 220 at the line] */
#define V8R_ACK_WAIT_MS  2000   /* from our MS's end */

typedef struct {
    uint32_t ph[4];
    int32_t  re[2][4], im[2][4];
    int64_t  pw[2];
    int      n[2];
    int      run;           /* windows in a row with the pair */
    int      phase;         /* 0 looking, 1 the pair held, 2 in its second segment */
    int      quiet;         /* windows of silence since the pair */
    int      miss;          /* windows of neither since the pair */
    int      mre;           /* its second segment was 650 Hz (MRe) */
} v8bis_cre_t;

typedef struct {
    v8r_state   state;
    int32_t     t;              /* samples in this state */
    int16_t     amp;            /* our messages' peak */
    int         vers;           /* the versions we take (V8B_VERS_*) */
    int         alaw;           /* our line is A-law (our MS's law octet) */
    int32_t     crd_mute;       /* tests: the first this many samples of our CRd's pair silent */
    uint32_t    ph1, ph2;
    v8bis_cre_t cre;
    v21mod_t    mod;
    v21demod_t  dem;
    int64_t     squelch;
    int         level;
    int32_t     clk;
    v8bis_rx_t  rx;
    uint8_t     bits[V8B_MAXBITS];
    int         nbits, pos;
    uint8_t     msg[V8B_MAXOCT];
    int         cl_vers;        /* the versions its CL offered, -1 none */
    int         ms_ver;         /* the version our MS selected, 0 none */
    int         nak;            /* the NAK's octet, 0 none */
    int         mre;            /* the initiating signal was MRe */
    int         result;
} v8bisr_t;

/* amp: our messages' peak; vers: the versions we take (V8B_VERS_2, or
 * V8B_VERS_BOTH with V90M_OPT_K56_V1); alaw: our line's law */
void      v8bisr_init(v8bisr_t *r, int16_t amp, int vers, int alaw);
v8r_state v8bisr_tick(v8bisr_t *r, int16_t rx, int16_t *tx);

/* amp: the peak of our messages (as v8ans' JM); ns_form: V8B_NS9 or
 * V8B_NS7; vers: the versions our CL offers (V8B_VERS_BOTH, or V8B_VERS_2
 * as the real server and 0.7.1 did; the 7-octet block offers version 1
 * alone whatever vers says); accept_v1: acknowledge an MS that selects
 * version 1 (else, with version 1 offered among others, it gets NAK(3)) */
void      v8bis_init(v8bis_t *b, int16_t amp, int ns_form, int vers, int accept_v1);
/* one sample in, one out; the state after this sample */
v8b_state v8bis_tick(v8bis_t *b, int16_t rx, int16_t *tx);
/* V8B_RES_*: final once the state is V8B_DONE */
int       v8bis_result(const v8bis_t *b);

#endif
