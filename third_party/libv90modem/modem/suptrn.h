/* The link supervisor's training watch (0.9.0, #30; V90M_OPT_RETRAIN_CLEAN),
 * shared by V.34's rules (sup34.c, for v34dx) and the V.90 digital modem's
 * (sup90d.c, for p34d's V.34 upstream).
 *
 * The echo cancellers learn our echo in the start-up, while the far end is
 * silent (V.34's Phase 3 TRN, V.90's TRN1d), and adapt no more in data
 * mode. A start-up that meets a burst of noise learns the noise as well:
 * the canceller's model then takes a copy of our own signal into the
 * receiver for as long as the call lasts. Simulated (test/api/test_slips,
 * a retrain in a 6 s burst at RMS 250): V.34's near canceller placed on a
 * phantom 59 ms out with 27.7 dB of modelled loss, the clean line read at
 * 28.8 dB where it gave 38.1, the rate back only to 21600 where it was
 * 31200; V.90's upstream at 35.6 dB and 28800. The equaliser is not it:
 * the cancellers cleared by hand, both came back to 37-38 dB and 31200. No
 * renegotiation trains a canceller, and the up-steps cannot pass what the
 * receiver measures; a retrain on the clean line can.
 *
 * So: a start-up whose measure is SUP_NOISY_DB10 or more under the call's
 * best (the best of its start-ups' measures) trained in noise. Once the
 * receiver's mean in data mode is SUP_CLEAN_DB10 over that measure (the
 * noise has gone: a line that stayed noisy never gets there) and still
 * fits a lower rate than the call's best (the lower of the best measure's
 * rate and the best rate the call reached), for SUP_CLEAN_S in a row: a
 * retrain. SUP_NOISY_RTS a call at most, each waiting twice as long as the
 * last (a burst that comes back in each retrain costs one retrain more,
 * then two, at most). Nothing runs on a call whose start-ups all measured
 * within SUP_NOISY_DB10 of its best. No dependencies but v34up.h. */
#ifndef V90D_MODEM_SUPTRN_H
#define V90D_MODEM_SUPTRN_H
#include <stdint.h>
#include "v34up.h"

#define SUP_NOISY_DB10  60      /* a start-up this far under the call's best trained in noise */
#define SUP_CLEAN_DB10  30      /* the data's mean this far over that start-up's: the noise gone
                                   (a burst that stays: within 1 dB of it; one gone after a
                                   light burst, RMS 175: 6.0 dB, 60 a coin toss) */
#define SUP_CLEAN_S     10      /* ... and the rate short of the best's this long (units of
                                   8192 samples, 1.024 s), doubled by each retrain of the watch */
#define SUP_NOISY_RTS   3       /* the watch's retrains a call at most */
/* the engine's noisy_fl, kept through retrains but for SUP_NF_ON */
#define SUP_NF_RN   0x0Fu       /* the best receive rate the call reached, units of 2400 bit/s */
#define SUP_NF_RT1  0x10u       /* the watch's retrains this call (bits 4:5) */
#define SUP_NF_RTS  0x30u
#define SUP_NF_ON   0x40u       /* this data mode's start-up trained in noise: the watch runs */

/* a retrain's new engine: fl as the last one left it, with n (units of 2400
 * bit/s) the best receive rate it reached; the watch not on */
static inline uint8_t sup_noisy_carry(uint8_t fl, int n)
{
    int rn = (int)(fl & SUP_NF_RN);
    if (n > 15) n = 15;
    if (n > rn) rn = n;
    return (uint8_t)((fl & SUP_NF_RTS) | (unsigned)rn);
}

/* a start-up's measure (snr_db10, 0.1 dB) at the clock now (units of 8192
 * samples): the call's best (*best, 0 none yet) and the watch's state */
static inline void sup_noisy_trained(int16_t *best, int16_t *clean, uint8_t *fl, uint16_t *at, int32_t snr_db10, uint16_t now)
{
    *fl = (uint8_t)(*fl & ~SUP_NF_ON);
    if (*best > 0 && snr_db10 <= *best - SUP_NOISY_DB10 && (*fl & SUP_NF_RTS) < SUP_NOISY_RTS * SUP_NF_RT1)
        *fl = (uint8_t)(*fl | SUP_NF_ON);
    *clean = (int16_t)(snr_db10 + SUP_CLEAN_DB10);
    if (snr_db10 > *best) *best = (int16_t)snr_db10;
    *at = now;
}

/* In data mode, the watch on (SUP_NF_ON), on a symbol with nothing else to
 * do: mean_db10 the receiver's mean, cur the receive rate in force (units
 * of 2400 bit/s). 1: retrain now (the watch off, its retrains one more);
 * 0: not yet, *at the last time the line was not clean */
static inline int sup_noisy_due(int16_t best, int16_t clean, uint8_t *fl, uint16_t *at, uint16_t now,
                                int32_t mean_db10, int cur, int sym_rate)
{
    int top = v34up_rate_n(best, sym_rate), rn = (int)(*fl & SUP_NF_RN);
    if (rn < top) top = rn;
    if (mean_db10 < clean || cur >= top || v34up_rate_n(mean_db10, sym_rate) >= top) { *at = now; return 0; }
    if ((uint16_t)(now - *at) < (uint16_t)(SUP_CLEAN_S << ((*fl & SUP_NF_RTS) >> 4))) return 0;
    *fl = (uint8_t)((*fl & ~SUP_NF_ON) + SUP_NF_RT1);
    return 1;
}

#endif
