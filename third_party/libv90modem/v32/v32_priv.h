/* V.32bis internals shared between the sources. */
#ifndef V90D_V32_PRIV_H
#define V90D_V32_PRIV_H
#include <stddef.h>
#include "v32.h"

void v32_nr_encode(v32_enc_t *e, int q, int *x, int *y);
int v32_nr_slice(int x, int y, int unit, int *dx, int *dy);
int v32_nr_decode(int label, int *prev);
void v32_coding(v32_t *m, uint16_t word);

extern const int8_t  v32_c4800[4][2], v32_c7200[16][2], v32_c9600[32][2],
                     v32_c12000[64][2], v32_c14400[128][2];
extern const int16_t v32_txh[10][V32_TXL][2], v32_ech[10][V32_TXL][2];
extern const int32_t v32_tx_rms_q12;
extern const int16_t v32_rxg[V32_RXP][V32_RXN][2];

/* V.32terbo's (v32_tabs_terbo.c, tools/gen_terbo.py): V32_PQ units */
extern const int16_t v32_c16800[256][2], v32_c19200[512][2];

/* v32_vit_search's subset slicer at 14400, 16800 and 19200 (v32_slice_tabs.c,
 * tools/gen_slice.c): the input square (zr >> 2, zi >> 2, held to +-16
 * units) in V32_SLICE_N by V32_SLICE_N cells, and for each cell and subset
 * the points that can be nearest there. NULL off for any other rate */
#define V32_SLICE_N 16
extern const uint16_t v32_slice_off14400[], v32_slice_off16800[], v32_slice_off19200[];
extern const uint8_t  v32_slice_idx14400[], v32_slice_idx16800[], v32_slice_idx19200[];

/* the Figure 2-1-scale table of a rate: V.32bis's five; NULL for any other
 * (V.32terbo's points are not on that grid: v32_constel_q) */
const int8_t (*v32_constel(int rate))[2];
/* V.32terbo's tables, V32_PQ units: rates 5 and 6; NULL for any other */
const int16_t (*v32_constel_q(int rate))[2];

/* the widest rate's labels and bits fit where they are kept: a Viterbi
 * history entry is label << 3 | state in 16 bits (a label is 3 + index
 * bits), and a held symbol's bits (2 + index) are one octet */
typedef char v32_check_hist[((1 << (3 + V32_NRATES - 1)) << 3) <= 65536 ? 1 : -1];
typedef char v32_check_held[(2 + V32_NRATES - 1) <= 8 ? 1 : -1];

/* Y1Y2 label of a synchronising state (Figure 2-5) and back */
extern const uint8_t v32_abcd_label[4], v32_label_abcd[4];

/* ---- shared by the answering (v32.c) and calling (v32_call.c) sequencers ---- */
#define MS(ms) ((uint32_t)(ms) * 8)
/* samples per symbol = 10/3 */
#define SYM2SAMP(n) ((int32_t)(n) * 10 / 3)

#define TRN1_MIN   1280          /* 5.2.3: at least 1280 symbols */
#define TRN1_MAX   8192          /* 5.2.3: at most 8192 symbols */
#define C_TRN_MIN  2560          /* the calling modem's TRN, at least (v32_call.c) */
#define T_REVERSAL MS(4000)      /* CA (from our first reversal, repeats and all) / second AC unanswered */
/* MT and NT include the far end's 64 +- 2 T even on a zero-delay line.
 * Allow two more symbols for estimating the pulse centre at the receiver. */
#define TURN_MIN   SYM2SAMP(60)
/* NT (the caller's), or the longest of this call that led to data mode if
 * that is longer: the round trip does not change, a retrain asked for again
 * can measure it short */
#define NT_LONGEST(m) ((m)->nt > (m)->nt_max ? (m)->nt : (m)->nt_max)
/* The answerer's AC before its AC-CA reversal: 6.2 asks for at least 128 T,
 * an even count (and the caller's 1800 Hz seen 64 T). A Rockwell V.32bis
 * caller (a WebTV box) never answered a reversal after about 140 T of AC,
 * and a USR Courier missed one in four calls on the bench. Repeats of the
 * reversal: CA (or AC, after one repeat) with no reversal in reply REREV_T
 * after ours, reverse again when AA is present and time the next reply
 * from that one, at most REREV_MAX repeats within T_REVERSAL (at 1.5 and
 * 3 s for continuous AA). A repeat comes
 * after 1.5 s more of AC or CA, so a caller that qualifies AC for a while
 * before it listens for the reversal has had that by then. (AC1_MIN 512
 * would spare such a caller the 1.5 s, at 160 ms on every call; held at
 * 128 for now: v32/README.md decision 20) */
#define AC1_MIN    128
#define REREV_T    3600          /* symbols: 1.5 s */
#define REREV_MAX  2
typedef char v32_check_ac1[AC1_MIN >= 128 && !(AC1_MIN & 1) && !(REREV_T & 1) ? 1 : -1];
#define T_TRAIN    MS(10000)     /* no S / R2 / E */
#define CD_LOSS_MS 2500          /* data mode: no signal so long ends the call (400 until 0.9.10) */
#define CLAMP_MS   60            /* ... and so long clamps circuit 104 (a lost packet or three does not) */
#define CLAMP_BACK 24            /* ... until so many symbols after it is back */
int v32_silent(v32_t *m);
/* samples from a reversed symbol's pulse centre arriving at the line to the
 * answering receiver's tone detector firing: filter bank centre 16, two
 * symbols of averaging, and "three of the four newest T/2 samples"
 * (measured: test_startup) */
#define RX_REV_LAT 19
/* three times |y|^2 of the receive filter output is compared with the
 * tone detectors' -43 dBm0 threshold of v32_rx.c (2512^2): 4.8 dB below it */
#define CD_OFF     ((int64_t)2512 * 2512)

/* mean-square error (as v32rx_t.mse) up to which a rate is taken, and where
 * a rate in use is given up */
extern const int32_t v32_rate_mse[V32_NRATES], v32_retrain_mse[V32_NRATES];
/* a rate signal naming `rates` for this far end: V.32's format once it has
 * shown itself a V.32 modem (or we are one: v32_only), else V.32bis's */
uint16_t v32_word_for(const v32_t *m, unsigned rates);
/* the highest rate of `common` the receiver's error allows, else the lowest */
int     v32_pick_rate(const v32_t *m, unsigned common);
/* 10 log10(a / b) in tenths of a dB */
int32_t v32_db10(int64_t a, int64_t b);

/* half symbols of the far tone (AA, AC) that ask for a retrain: over 128 T
 * (7.1, 7.2) */
#define V32_RT_TONE (2 * 128 + 16)
/* a retrain one of whose steps failed begins again, this often in a row;
 * data mode clears the count. (Not AC1's and C_AA's limit, below: to begin
 * again there would be to go on the same.) */
#define RT_AGAIN   3
/* the far end's requests taken in the middle of a retrain, in a row: more
 * than a modem in trouble makes, and an end to it if something on the line
 * only looks like them */
#define RT_ASKED   8
/* retrains one in the other, from the first one's beginning until data moves:
 * this long in all, then the end of the call (V32_ERR_TRAIN), whatever the
 * far end does */
#define T_RETRAINS MS(60000)
/* AC1, C_AA: the far end's tone (or the answerer's reversal in it) not there:
 * 20 s; in a retrain begun again because a step of ours failed 8 s (the
 * longest wait seen in one that went on to data is 3.3 s, at a round trip of
 * 800 ms), so that a far modem that has gone is given up 12 to 20 s after */
#define T_NO_TONE  MS(20000)
#define T_NO_TONE2 MS(8000)
#define NO_TONE(m) ((m)->t_state > ((m)->rt_again ? T_NO_TONE2 : T_NO_TONE))

/* state changes, either mode (v32.c): the next state; the end of the call
 * with error; a retrain from data mode or a renegotiation, or begun again
 * (why: V32_WHY_*); a step of a start-up or a retrain that failed */
void v32_go(v32_t *m, v32_state s);
void v32_fail(v32_t *m, int error);
void v32_restart(v32_t *m, int why);
void v32_step_failed(v32_t *m, int error);

/* call mode (v32_call.c): its start, and what v32_tick runs for it */
void v32c_start(v32_t *m);
void v32c_tx_control(v32_t *m);
void v32c_rx_control(v32_t *m);

/* rate renegotiation (8) and data mode's decisions, either mode (v32_rn.c) */
#define T_RN       MS(3000)      /* a renegotiation not over (data moving) in this and the round trip: retrain */
#define T_RN_ANS   MS(1000)      /* ours: no far preamble in this and the round trip: unanswered */
void v32rn_init(v32_t *m);       /* at v32_init / v32_init_call */
/* data mode, connected, none under way: the far preamble, a renegotiation
 * of its own (1: heard and begun, the rest of data mode's sample skipped) */
int  v32rn_heard(v32_t *m);
void v32rn_watch(v32_t *m);      /* data mode, connected, none under way, every sample: the policy */
void v32rn_tx(v32_t *m);         /* tx_control in a V32S_RN_* state */
void v32rn_rx(v32_t *m);         /* rx_control in a V32S_RN_* state, or V32S_DATA with one under way */
/* the end of rx_control, every sample: the far E of a renegotiation, 104
 * unclamped, and connected again once data moves both ways */
void v32rn_tail(v32_t *m);

#endif
