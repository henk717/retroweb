/* libv90modem: the start-up spectrogram (include/v90modem.h, docs/api.md
 * "The start-up spectrogram"). Integer only: a Q15 Hann window from the
 * library's sine table, a 256-point real FFT as a 128-point complex
 * radix-2 one and its split, the power of bin pairs, a table's log. Each
 * slice is scaled to its own peak first (block floating point), so that a
 * quiet slice keeps the transform's precision. */
#include <string.h>
#pragma GCC visibility push(default)
#include "../include/v90modem.h"
#pragma GCC visibility pop
#include "v90m_spec.h"
#include "../modem/sintab.h"

#define WIN   256                   /* the window, samples */
#define HOP   160                   /* a slice every HOP samples: 50 a second */
#define KEEP  (WIN - HOP)           /* the last slice's samples the next one keeps */
#define NC    (WIN / 2)             /* the complex FFT's points */

typedef char spec_check_hop[(HOP * V90M_SPEC_RATE == 8000 && NC == 2 * V90M_SPEC_BANDS
                             && sizeof(((v90m_spec_t *)0)->win) == WIN * sizeof(int16_t)
                             && sizeof(((v90m_spec_t *)0)->work) == WIN * sizeof(int32_t)) ? 1 : -1];

/* cos and sin of 2 pi k / 1024 in Q15 (32767 for 1) */
static int32_t q15cos(unsigned k) { return sintab[(k + 256u) & SIN_MASK]; }
static int32_t q15sin(unsigned k) { return sintab[k & SIN_MASK]; }

/* log2(1 + (i + 0.5) / 64) in Q16, i = 0..63: the mantissa's six bits after
 * its leading one, read at the middle of their step (error under 0.012,
 * 0.035 dB). round(65536 * log2(1 + (i + 0.5) / 64)) */
static const uint16_t log2_mant[64] = {
      736,  2190,  3623,  5034,  6425,  7795,  9146, 10477, 11791, 13086, 14363, 15624,
    16868, 18096, 19308, 20505, 21687, 22854, 24007, 25146, 26272, 27384, 28484, 29571,
    30645, 31707, 32758, 33797, 34825, 35841, 36847, 37842, 38827, 39802, 40767, 41722,
    42667, 43603, 44530, 45448, 46357, 47258, 48150, 49034, 49909, 50776, 51636, 52488,
    53332, 54169, 54998, 55820, 56635, 57443, 58245, 59039, 59827, 60609, 61384, 62152,
    62915, 63671, 64421, 65166
};

/* the highest set bit of v > 0 */
static int msb64(uint64_t v)
{
    int b = 0;
    if (v >> 32) { v >>= 32; b += 32; }
    if (v >> 16) { v >>= 16; b += 16; }
    if (v >> 8)  { v >>= 8;  b += 8; }
    if (v >> 4)  { v >>= 4;  b += 4; }
    if (v >> 2)  { v >>= 2;  b += 2; }
    if (v >> 1)  b += 1;
    return b;
}

/* log2(v) in Q16, v > 0 */
static int32_t log2_q16(uint64_t v)
{
    int b = msb64(v);
    unsigned f = b >= 6 ? (unsigned)(v >> (b - 6)) & 63u : (unsigned)(v << (6 - b)) & 63u;
    return (int32_t)b * 65536 + log2_mant[f];
}

/* The level byte of a band's power p, the sum of 4 |Y_k|^2 over its two
 * bins of the scaled transform (Y of the windowed samples times
 * 2^(15 + sh): the window's Q15 and the slice's scaling). The signal's
 * power is sum over k = 0..127 of |Y_k|^2 x 16 / (3 N^2) (Parseval over
 * half the spectrum, the Hann window's mean square 3/8, N = 256), and
 * 0 dBm0 is 15770^2, so
 *   byte = 2 (dBm0 + 100) = 20 log10(P) - 49.7029,
 *   P = p / 4 / 2^(2 (15 + sh)),
 * with 20 log10(2) = 6.0206 per bit of log2 (394566 in Q16) and 49.7029 as
 * 3257329 in Q16 (2 (10 log10(12288) + 20 log10(15770)) - 200). */
#define DB2_PER_LOG2_Q16 394566
#define BYTE_OFFSET_Q16  3257329
static uint8_t level_of(uint64_t p, int sh)
{
    int64_t lg, v;
    if (!p) return 0;
    lg = (int64_t)log2_q16(p) - (int64_t)(32 + 2 * sh) * 65536;      /* log2(P), Q16 */
    v = ((lg * DB2_PER_LOG2_Q16) >> 16) - BYTE_OFFSET_Q16;           /* the byte, Q16 */
    if (v <= 0) return 0;
    v = (v + 32768) >> 16;
    return (uint8_t)(v > 200 ? 200 : v);
}

/* the 128-point complex FFT of w (re, im interleaved), in place:
 * decimation in time, radix 2, Q15 twiddles e^(-2 pi i k / 128). The
 * input's components under 2^21: its outputs stay under 2^28.5 */
static void fft128(int32_t *w)
{
    unsigned i, j, len;
    for (i = 1, j = 0; i < NC; i++) {           /* bit reversal of 7 bits */
        unsigned bit = NC >> 1;
        for (; j & bit; bit >>= 1) j ^= bit;
        j |= bit;
        if (i < j) {
            int32_t t = w[2 * i]; w[2 * i] = w[2 * j]; w[2 * j] = t;
            t = w[2 * i + 1]; w[2 * i + 1] = w[2 * j + 1]; w[2 * j + 1] = t;
        }
    }
    for (len = 2; len <= NC; len <<= 1) {
        unsigned half = len >> 1, step = 1024u / len, k;
        for (k = 0; k < half; k++) {
            int32_t wr = q15cos(k * step), ws = q15sin(k * step);
            for (i = k; i < NC; i += len) {
                int32_t *a = w + 2 * i, *b = w + 2 * (i + half);
                /* t = b (wr - i ws) */
                int32_t tr = (int32_t)(((int64_t)b[0] * wr + (int64_t)b[1] * ws + 16384) >> 15);
                int32_t ti = (int32_t)(((int64_t)b[1] * wr - (int64_t)b[0] * ws + 16384) >> 15);
                b[0] = a[0] - tr; b[1] = a[1] - ti;
                a[0] += tr;       a[1] += ti;
            }
        }
    }
}

/* one slice from the window: its 64 levels in s->lvl[s->n] */
static void slice(v90m_spec_t *s)
{
    int32_t *w = s->work;
    uint8_t *out = s->lvl[s->n];
    uint32_t peak = 0;
    unsigned k;
    int sh;
    /* the window, Q15: (1 - cos) / 2 */
    for (k = 0; k < WIN; k++) {
        int32_t h = (32767 - q15cos(4 * k) + 1) >> 1;
        int32_t v = (int32_t)s->win[k] * h;
        uint32_t a = v < 0 ? (uint32_t)0 - (uint32_t)v : (uint32_t)v;
        w[k] = v;
        if (a > peak) peak = a;
    }
    if (!peak) { memset(out, 0, V90M_SPEC_BANDS); s->n++; return; }
    /* the peak to 2^20 .. 2^21 - 1 (a right shift rounds; a left one is a
     * multiplication, defined for negative values) */
    sh = 20 - msb64(peak);
    if (sh > 0) { int32_t m = (int32_t)1 << sh; for (k = 0; k < WIN; k++) w[k] *= m; }
    else if (sh < 0) { int r = -sh; int32_t h = (int32_t)1 << (r - 1); for (k = 0; k < WIN; k++) w[k] = (w[k] + h) >> r; }
    /* the real sequence as 128 complex points: u[2n] + i u[2n + 1] is
     * already where the FFT wants it */
    fft128(w);
    /* the split: 2 Y_k = E - i W^k O, E = Z_k + conj Z_(128-k),
     * O = Z_k - conj Z_(128-k), W = e^(-2 pi i / 256); bins 0..127 */
    {
        uint64_t prev = 0;
        for (k = 0; k < NC; k++) {
            unsigned c = (NC - k) & (NC - 1);
            int32_t zr = w[2 * k], zi = w[2 * k + 1], cr = w[2 * c], ci = -w[2 * c + 1];
            int32_t er = zr + cr, ei = zi + ci, or_ = zr - cr, oi = zi - ci;
            int32_t wc = q15cos(4 * k), ws = q15sin(4 * k);
            int32_t yr = er + (int32_t)(((int64_t)wc * oi - (int64_t)ws * or_ + 16384) >> 15);
            int32_t yi = ei - (int32_t)(((int64_t)wc * or_ + (int64_t)ws * oi + 16384) >> 15);
            uint64_t p = (uint64_t)((int64_t)yr * yr) + (uint64_t)((int64_t)yi * yi);
            if (k & 1) out[k >> 1] = level_of(prev + p, sh);
            else prev = p;
        }
    }
    s->n++;
}

void v90m_spec_init(v90m_spec_t *s)
{
    if (s) memset(s, 0, sizeof *s);
}

void v90m_spec_put(v90m_spec_t *s, const int16_t *pcm, unsigned n)
{
    if (!s || (n && !pcm)) return;
    while (n && !s->frozen && s->n < V90M_SPEC_SLICES) {
        unsigned take = HOP - s->hop;
        if (take > n) take = n;
        memcpy(s->win + KEEP + s->hop, pcm, take * sizeof *pcm);
        s->hop = (uint16_t)(s->hop + take);
        s->fed += take;
        pcm += take; n -= take;
        if (s->hop == HOP) {
            slice(s);
            memmove(s->win, s->win + HOP, KEEP * sizeof s->win[0]);
            s->hop = 0;
        }
    }
}

void v90m__spec_feed(v90m_spec_t *s, const int16_t *pcm, unsigned n, uint32_t t0)
{
    if (s->frozen || !n) return;
    if (!s->fed) s->start_ms = t0 / 8;
    v90m_spec_put(s, pcm, n);
}

void v90m_spec_freeze(v90m_spec_t *s)
{
    if (!s) return;
    s->frozen = 1;
    s->hop = 0;
    memset(s->win, 0, sizeof s->win);
    memset(s->work, 0, sizeof s->work);
}

size_t v90m_spec_write(const v90m_spec_t *s, uint8_t *buf, size_t len)
{
    size_t n, need, k;
    if (!s) return 0;
    n = s->n <= V90M_SPEC_SLICES ? s->n : V90M_SPEC_SLICES;
    need = V90M_SPEC_HDR + n * V90M_SPEC_BANDS;
    if (!buf || len < need) return need;
    buf[0] = 'V'; buf[1] = '9'; buf[2] = 'S'; buf[3] = 'P';
    buf[4] = 1; buf[5] = V90M_SPEC_BANDS; buf[6] = V90M_SPEC_RATE; buf[7] = 0;
    buf[8] = (uint8_t)(n & 0xFF); buf[9] = (uint8_t)(n >> 8);
    for (k = 0; k < 4; k++) buf[10 + k] = (uint8_t)(s->start_ms >> (8 * k));
    memcpy(buf + V90M_SPEC_HDR, s->lvl, n * V90M_SPEC_BANDS);
    return need;
}
