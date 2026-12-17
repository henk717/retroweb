/* Linear sample to the nearest G.711 codeword (V.90 Table 1 levels), for the
 * parts of a call that are generated as linear samples (V.8, Phase 2, the
 * slow modulations). Integer only. */
#ifndef V90D_MODEM_PCMENC_H
#define V90D_MODEM_PCMENC_H
#include <stdint.h>
#include "compiler.h"

uint8_t pcm_encode(int alaw, int16_t v);

/* A first guess at the Ucode of a level m >= 0 (V.90 Table 1, through
 * v90_ucode_linear) from m's segment, for a search that puts it right by
 * the levels themselves (pcm_encode, v92_dsn_qvar; audit 2, CPU-P3/P5/R1).
 * Chord c >= 1 of A-law, and every chord of mu-law with 132 added, has the
 * levels (2s + 33) 2^(c + 2), s = 0..15, about [2^(c + 7), 2^(c + 8));
 * A-law's chord 0 is (2s + 1) 8. */
static inline unsigned pcm_ucode_guess(int alaw, uint32_t m)
{
    uint32_t x = m + (alaw ? 0u : 132u), t;
    int c;
    if (alaw && x < 256) return x >= 8 ? ((x >> 3) - 1) >> 1 : 0u;
    c = 31 - V90M_CLZ32(x) - 7;                     /* x in [2^(c + 7), 2^(c + 8)), c >= 0 */
    if (c > 7) c = 7;
    t = x >> (c + 2);                               /* 32 .. 64 */
    return 16u * (unsigned)c + (t <= 33 ? 0u : t >= 63 ? 15u : (t - 33) >> 1);
}

#endif
