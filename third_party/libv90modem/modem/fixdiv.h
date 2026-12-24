/* Exact integer divisions cheaper than C's 64-bit one on a 32-bit target
 * (ARMv5 divides in software: some 250 instructions for a 64-bit divide)
 * (audit Task 31).
 *
 *   divlu(u1, u0, v)     (u1 2^32 + u0) / v, for u1 < v (the quotient then
 *                        fits 32 bits): by v's 32-bit reciprocal, formed
 *                        from a table of 512 and two Newton steps, then one
 *                        product and two corrections: no division at all
 *                        (Moeller and Granlund, "Improved division by
 *                        invariant integers", algorithms 2 and 4)
 *   div_s64_u32(n, d)    n / d truncated as C truncates, d > 0; one 32-bit
 *                        division when |n| < 2^32, divlu when |n| / d fits
 *                        32 bits, C's division otherwise (audit 2, CPU-P1)
 *
 * Both give C's quotient for every input in their domain. */
#ifndef V90M_FIXDIV_H
#define V90M_FIXDIV_H

#include <stdint.h>
#include "compiler.h"

/* floor((2^24 - 2^14 + 2^9) / (512 + i)), i the 9 bits under the divisor's
 * top one (v34/v34_nl.c, which every user of divlu links) */
extern const uint16_t fixdiv_tab[512];

static inline uint32_t divlu(uint32_t u1, uint32_t u0, uint32_t v)
{
    int s = V90M_CLZ32(v);           /* v != 0, as u1 < v */
    uint32_t d, d0, d31, d21, v0, v1, v2, v3, e, q1, q0, r, un1, un0;
    uint64_t p;
    d = v << s;                      /* normalised: the top bit set */
    un1 = s ? (u1 << s) | (u0 >> (32 - s)) : u1;
    un0 = u0 << s;
    /* v3 = floor((2^64 - 1) / d) - 2^32, exact; every step modulo 2^32 */
    d0 = d & 1; d21 = (d >> 11) + 1; d31 = (d >> 1) + d0;
    v0 = fixdiv_tab[(d >> 22) - 512];
    v1 = (v0 << 4) - (uint32_t)(((uint64_t)(v0 * v0) * d21) >> 32) - 1;
    e = ((v1 >> 1) & (0u - d0)) - v1 * d31;
    v2 = (v1 << 15) + (uint32_t)((((uint64_t)v1 * e) >> 32) >> 1);
    p = (uint64_t)v2 * d + d;
    v3 = v2 - ((uint32_t)(p >> 32) + d);
    /* the quotient within one either way, then the two corrections */
    p = (uint64_t)v3 * un1 + (((uint64_t)un1 << 32) | un0);
    q1 = (uint32_t)(p >> 32) + 1; q0 = (uint32_t)p;
    r = un0 - q1 * d;
    if (r > q0) { q1--; r += d; }
    if (r >= d) q1++;
    return q1;
}

static inline int64_t div_s64_u32(int64_t n, uint32_t d)
{
    uint64_t u = n < 0 ? (uint64_t)0 - (uint64_t)n : (uint64_t)n, q;
    q = (u >> 32) == 0 ? (uint32_t)u / d
      : (u >> 32) < d ? divlu((uint32_t)(u >> 32), (uint32_t)u, d) : u / d;
    if (n >= 0) return (int64_t)q;
    /* -q without converting a q of 2^63 (n = INT64_MIN, d = 1) to int64_t */
    return q ? -(int64_t)(q - 1) - 1 : 0;
}

#endif
