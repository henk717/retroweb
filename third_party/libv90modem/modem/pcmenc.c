#include "pcmenc.h"
#include "compiler.h"
#include "../v90/v90_pcm.h"

uint8_t pcm_encode(int alaw, int16_t v)
{
    /* the largest Ucode whose level is at most |v| (0 if none), then the
     * nearer of it and the next (the lower on a tie). The levels rise with
     * the Ucode: a first guess from |v|'s segment, put right by the levels
     * themselves (audit 2, CPU-P3; it was a binary search) */
    int32_t m = v < 0 ? -(int32_t)v : v, a, b;
    unsigned lo = pcm_ucode_guess(alaw, (uint32_t)m);
    while (lo < 127 && v90_ucode_linear(alaw, lo + 1) <= m) lo++;
    while (lo > 0 && v90_ucode_linear(alaw, lo) > m) lo--;
    a = m - v90_ucode_linear(alaw, lo);
    if (lo < 127) {
        b = v90_ucode_linear(alaw, lo + 1) - m;
        if (b < a) lo++;
    }
    return v90_pcm_octet(alaw, lo, v >= 0);
}
