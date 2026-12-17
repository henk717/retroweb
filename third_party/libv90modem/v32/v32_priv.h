/* V.32bis internals shared between the sources. */
#ifndef V90D_V32_PRIV_H
#define V90D_V32_PRIV_H
#include <stddef.h>
#include "v32.h"

extern const int8_t  v32_c4800[4][2], v32_c7200[16][2], v32_c9600[32][2],
                     v32_c12000[64][2], v32_c14400[128][2];
extern const int16_t v32_txh[10][V32_TXL][2], v32_ech[10][V32_TXL][2];
extern const int32_t v32_tx_rms_q12;
extern const int16_t v32_rxg[V32_RXP][V32_RXN][2];

/* V.32terbo's (v32_tabs_terbo.c, tools/gen_terbo.py): V32_PQ units */
extern const int16_t v32_c16800[256][2], v32_c19200[512][2];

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
#define T_REVERSAL MS(4000)      /* CA / second AC unanswered */
#define T_TRAIN    MS(10000)     /* no S / R2 / E */
#define CD_LOSS_MS 400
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
/* the highest rate of `common` the receiver's error allows, else the lowest */
int     v32_pick_rate(const v32_t *m, unsigned common);
/* 10 log10(a / b) in tenths of a dB */
int32_t v32_db10(int64_t a, int64_t b);

/* state changes, either mode (v32.c): the next state; the end of the call
 * with error; a retrain from data mode or a renegotiation (why: V32_WHY_*) */
void v32_go(v32_t *m, v32_state s);
void v32_fail(v32_t *m, int error);
void v32_restart(v32_t *m, int why);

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
