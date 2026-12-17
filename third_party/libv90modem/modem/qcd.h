/* V.92 short Phase 1, the digital modem's side (9.2.4.1, 9.2.4.3), once the
 * caller's QC1a has been taken (modem/v8ans V8A_RES_QC): QCA1d (Table 13)
 * on V.21(H), 75 ms of silence, QTS and QTS\ (8.3.6), then ANSpcm (8.3.1)
 * while TONEq (980 Hz, 8.2.5) is listened for; on TONEq, 75 ms of silence
 * and Phase 2 (QCD_TONEQ). No TONEq within 2 s of QCA1d's end: QCD_NO_TONEQ,
 * ANSam again and V.8 (the answerer's part). Values: docs/history/
 * qc-facts.md ("Short Phase 1", "QTS", "ANSpcm", "Timing", "Readings" 5).
 *
 * One G.711 octet out per received sample, 8000 samples/s. TONEq is taken
 * after TONEDET_BLOCKS blocks of 980 Hz (tonedet) held QCD_TONEQ_HOLD_MS
 * more: at least 100 ms, longer than any run of V.21(L) marks in a CM (a
 * caller that missed QCA1d goes on with CM). The 2 s deadline applies to
 * the start of a run: a run under way at the deadline is followed to its
 * end. Fixed point, no allocation; every wait bounded. */
#ifndef V90D_MODEM_QCD_H
#define V90D_MODEM_QCD_H
#include <stdint.h>
#include "v21.h"
#include "tonedet.h"

typedef enum {
    QCD_QCA,        /* QCA1d, 70 bits of V.21(H) */
    QCD_SIL,        /* 75 ms of silence (Ucode 0) */
    QCD_QTS,        /* QTS, QTS\ */
    QCD_ANSPCM,     /* ANSpcm, TONEq listened for */
    QCD_POST,       /* TONEq taken: 75 ms of silence */
    QCD_TONEQ,      /* done: Phase 2 follows */
    QCD_NO_TONEQ    /* no TONEq: ANSam again (9.2.4.3) */
} qcd_state;

#define QCD_SIL_MS        75
#define QCD_TONEQ_WAIT_MS 2000  /* from QCA1d's end */
#define QCD_TONEQ_HOLD_MS 40    /* after tonedet's TONEDET_BLOCKS blocks: >= 100 ms of 980 Hz */
#define QCD_QTS_SYMS      816   /* QTS 768 and QTS\ 48 */
#define QCD_MAXBITS       128   /* QCA2d's frame: 32 ones, 3 flags, 2 octets and the FCS
                                   stuffed, a flag: at most 104 */

/* t: samples in ANS_QC; since_qca: samples since QCA1d's last (1 on the
 * first after it); n: the state's own count (bits, samples, codewords);
 * ucode: QTS's UQTS; bits/nbits/pos: QCA1d's frame; tq: TONEq's detector
 * (from QCD_ANSPCM on), hold: samples of its run past TONEDET_BLOCKS;
 * qts_first: 1 on the sample of QTS's first symbol only; tq_ms: ms from
 * QCA1d's end to the start of the latest TONEq run (-1 none); ak, ab:
 * ANSpcm's place, counted (qc_anspcm_octet's n % and n / without the
 * divisions; audit 2, ANS-P2) */
typedef struct {
    qcd_state state;
    int32_t   t, since_qca, n;
    int       alaw, lm, ucode;
    v21mod_t  mod;
    uint8_t   bits[QCD_MAXBITS];  /* QCA1d's 70, or QCA2d's V.8bis frame (qcd_init_v8bis) */
    int       nbits, pos;
    int16_t   amp;
    tonedet_t tq;
    tonedet_less_t tql;     /* our ANSpcm's echo, out of tq's power (ANS-B2) */
    int32_t   hold;
    int       qts_first;
    int32_t   tq_ms;
    int32_t   ak, ab;       /* ANSpcm: n % QC_ANSPCM_PERIOD, (n / QC_ANSPCM_PERIOD) % 24 */
    int       v8bis;        /* begun with QCA2d after our CRe (qcd_init_v8bis): 9.2.4.3's
                               fall-back goes on to 9.2.4.1, a QC1a still taken */
} qcd_t;

/* alaw: the law; amp: QCA1d's amplitude (as our JM's); wxyz, lapm: the
 * caller's QC1a, as qc1a_parse gives them (its UQTS and P: our P mirrors
 * it); lm: ANSpcm's level (qc_lm_at), also in QCA1d */
void    qcd_init(qcd_t *q, int alaw, int16_t amp, int wxyz, int lapm, int lm);
/* the same after our CRe (V.92 9.2.4.2, 0.8.0 F9): QCA2d (Table 14) as a
 * V.8bis frame (modem/v8bismsg) on V.21(L), the caller having sent QC2a,
 * in place of QCA1d on V.21(H); then the same 75 ms, QTS and ANSpcm, and
 * TONEq within 2 s of QCA2d's end (9.2.4.3) */
void    qcd_init_v8bis(qcd_t *q, int alaw, int16_t amp, int wxyz, int lapm, int lm);
/* one received sample in (linear), the octet to send out */
uint8_t qcd_tick(qcd_t *q, int16_t rx);

#endif
