/* V.34 Table 1's symbol rates as exact ratios: S = (a / c) 2400, which is
 * a whole number of symbols a second for 2400, 2800, 3000 and 3200, and
 * 24000 / 7 for 3429 (19200 / 7 for 2743). The engines take the symbol
 * rate by its rounded name (3429); whatever is paced by it on the line
 * (samples a symbol, the carrier's turn a sample, a delay in samples) is
 * worked out from num / den here: 8000 / 3429 is 7 / 3 samples a symbol,
 * and the rounded name would be 125 ppm off, a timing loop's whole pull
 * range at the far receiver (0.8.0 F19). Header only. */
#ifndef V90D_MODEM_V34SR_H
#define V90D_MODEM_V34SR_H
#include <stdint.h>

/* S = v34sr_num(s) / v34sr_den(s) symbols a second, s the rate's name */
static inline int32_t v34sr_num(int s) { return s == 3429 ? 24000 : s == 2743 ? 19200 : s; }
static inline int32_t v34sr_den(int s) { return s == 3429 || s == 2743 ? 7 : 1; }

/* n samples at 8 kHz of the rate's symbols, rounded down: n * 8000 / S */
static inline int32_t v34sr_samples(int s, int32_t n)
{
    return (int32_t)(((int64_t)n * 8000 * v34sr_den(s)) / v34sr_num(s));
}

#endif
