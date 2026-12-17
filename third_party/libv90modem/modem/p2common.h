/* What the three Phase 2 exchanges share: p2d (V.90 9.2.1, digital modem),
 * p2ans (V.34 11.2.1.2, answer modem) and p2call (V.34 11.2.1.1 and V.90
 * 9.2.2, call / analogue modem). Their timing constants, V.34 Tables 1, 2
 * and 8, the tone hunt over our own probing signal, and the projection of
 * the probing result (p2call's INFO1c, p2d's INFO1d). For their .c files
 * only: the short names (MS ...)
 * would clash with other files' own. */
#ifndef V90D_MODEM_P2COMMON_H
#define V90D_MODEM_P2COMMON_H
#include <stdint.h>
#include "probe.h"

#define MS(x) ((x) * 8)
#define TONE_SEEN 160           /* 20 ms of steady carrier = tone detected */
#define TURN 320                /* the 40 ms turn-round */
#define TAIL 80                 /* 10 ms of tone after a reversal */
/* A reversal we owe is due: at act_at, or at once when act_at had passed
 * before the state that sends it began. That happens when our own sample
 * path (io_delay) is longer than the turn-round leaves room for: act_at is
 * heard + TURN - DPSK_RX_REV_DELAY - DPSK_TX_DELAY - io_delay, which is
 * heard + 203 - io_delay, and the sending state's first tick is heard + 1,
 * so from io_delay 203 on act_at has passed by then (over 202 samples; the
 * reversal is io_delay - 202 late; v90d's HT813 FXO has 295). go() zeroes t
 * and the tick's end counts it, so a state's first tick sees t == 1. */
#define REV_DUE(p) ((p)->now == (p)->act_at || ((p)->t <= 1 && (p)->now > (p)->act_at))
/* L2 analysed by the answering sides, p2d and p2ans */
#define PROBE_BLOCKS 23         /* 460 ms of L2 analysed (not to exceed 500 ms) */
/* L2 analysed by the calling side, p2call: read from 10 ms in for 280 ms,
 * our tone 290 ms after L2 began. V.34 11.2.1.1.5 and V.90 9.2.2.1.8 allow
 * up to 500 ms; the far end waits for our tone 600 ms (V.34 11.2.2.2.3;
 * V.90's digital modem 650 ms, 9.2.1.2.5) plus a round trip from the start
 * of its L2, and so has 300 ms or more to hear it over the echo of its own
 * L2, where 500 ms left 100. A real answering modem used nearly all of the
 * 100 ms that 500 ms leave (its tone A came 92 to 103 ms after ours
 * arrived) and ignored the reversal that followed (live calls reported by
 * an independent softmodem, which reads 300 ms). 14 blocks of 20 ms still
 * average one or two jitter-buffer slips. */
#define PROBE_BLOCKS_CALL 14

/* L1 is sent for 160 ms. P2D_L1 (and p2call's P2L_L1, P2L_A_L1) ends at
 * t >= MS(160) - 1, P2N_L1 at t >= MS(160): one sample apart, deliberately
 * left so, since moving either moves the L1 / L2 boundary on the line and
 * every handshake recorded after it. */

/* V.34 Table 1: the symbol rates, Hz (2743 and 3429 rounded) */
extern const int16_t p2_sr[6];
/* V.34 Table 2: the carriers as d / e of the symbol rate, [index][low /
 * high] = { d, e } */
extern const int8_t p2_car[6][2][2];
/* V.34 Table 8: the highest data rate per symbol rate, units of 2400 bit/s */
extern const int8_t p2_top[6];

/* a tone (bin m) standing out of our own probing echo for two blocks
 * running: prx takes x; tone_blocks counts the blocks */
int tone_under_probe(proberx_t *prx, int *tone_blocks, int16_t x, int m);

/* 10^(d/100) for d in 0.1 dB, 0..600: 2^(d * 0.0332193); 1 for d <= 0 */
uint32_t db10_lin(int d);
/* 10^(d/100) in Q16, d in 0.1 dB, -300..300 */
uint32_t lin_q16(int d);
/* the pre-emphasis templates of Figures 1 and 2 (Tables 3, 4) at f Hz for
 * symbol rate s, 0.1 dB */
int template_db10(int idx, int f, int s);
/* each tone's power against the whole probing signal spread over 4 kHz in
 * the analyser's 50 Hz (80 bins), 0.1 dB, from the tones' levels
 * (rx_level, RMS): where the floor of the noise that follows the signal
 * stands for that tone (band's share). share: PROBE_NBIN + 1 entries; 0
 * for an empty bin, a silent tone, or no signal at all */
void band_shares(const int *rx_level, int *share);
/* What a linear equaliser makes of symbol rate k (0..5) on carrier c, the
 * sender using pre-emphasis filter idx and r dB less power, from the
 * per-tone SNRs and levels of the probing result (snr, rx_level:
 * PROBE_NBIN + 1 entries, 0.1 dB and RMS) and each tone's share of the
 * whole signal (share: band_shares), 0.1 dB. The tones counted are the
 * band's and those within half a spacing (75 Hz) of its edges, the
 * nearest witnesses of the edges */
int band(const int *snr, const int *rx_level, int k, int c, int idx, int r, int f_db10, const int *share);
/* band() counting the tones within reach Hz of the band's edges instead of
 * 75 (p2d's 3429: its band ends at 3673 Hz, the 3750 Hz tone 77 Hz out) */
int band_reach(const int *snr, const int *rx_level, int k, int c, int idx, int r, int f_db10, const int *share,
               int reach);

#endif
