/* See x2demap.h. Written from docs/history/x2-facts.md ("Mapping", "Pads",
 * spec X4). */
#include <string.h>
#include "x2demap.h"
#include "../v90/v90_pcm.h"

/* the pads' gains, Q15: 0, 3 and 6 dB (x2-facts.md "Pads") */
static const int32_t pad_gain[3] = { 32768, 23198, 16423 };

void x2demap_init(x2demap_t *d, int index, int pad_mode, int levels_a, int alaw)
{
    memset(d, 0, sizeof *d);
    x2map_init(&d->m, index, pad_mode, levels_a);
    d->alaw = alaw != 0;
}

void x2demap_set(x2demap_t *d, int index, int pad_mode, int levels_a)
{
    d->m.index = index; d->m.pad_mode = pad_mode; d->m.levels_a = levels_a;
}

/* the magnitude, 16-bit scale, at which level octet v (positive, mu-law)
 * arrives: levels A through the pad */
static int32_t level_mag(const x2demap_t *d, uint8_t v)
{
    int32_t a = v90_octet_linear(0, (uint8_t)(v | 0x80));
    if (d->m.levels_a && d->m.pad_mode > 0 && d->m.pad_mode <= 2)
        a = (int32_t)(((int64_t)a * pad_gain[d->m.pad_mode] + 16384) >> 15);
    return a;
}

/* the positive mu-law octet at which positive octet o arrives behind pad
 * m: the network's model (x2-facts.md "Pads"): decoded, its magnitude
 * scaled in Q15 and rounded, encoded again by G.711's segment rule */
static uint8_t pad_arrive(uint8_t o, int m)
{
    uint32_t a = (uint32_t)v90_octet_linear(0, (uint8_t)(o | 0x80)), seg = 0;
    if (m <= 0 || m > 2) return (uint8_t)(o | 0x80);
    a = (uint32_t)(((uint64_t)a * (uint32_t)pad_gain[m] + 16384) >> 15);
    a >>= 2;
    if (a > 8158u) a = 8158u;
    a += 33u;
    while ((a >> (seg + 6)) != 0 && seg < 7) seg++;
    return (uint8_t)(0xFF ^ ((seg << 4) | ((a >> (seg + 1)) & 15u)));
}

uint8_t x2demap_level(const x2demap_t *d, int pos, uint8_t o, int64_t *e2)
{
    const uint8_t *rv, *sn;
    int32_t x = v90_octet_linear(0, o), ax = x < 0 ? -x : x, best = -1;
    int n = x2map_list(&d->m, pos, &rv, &sn), j, bj = 0;
    /* the data levels behind a pad: the octet sent for a level may arrive a
     * code off it (x2-facts.md "Pads"); where o is exactly what one of them
     * arrives as, that is its level */
    if (!d->m.levels_a && d->m.pad_mode > 0)
        for (j = 0; j < n; j++)
            if (pad_arrive(sn[j], d->m.pad_mode) == (uint8_t)(o | 0x80)) {
                if (e2) *e2 = 0;
                return (uint8_t)((o & 0x80) ? rv[j] : (rv[j] & 0x7f));
            }
    for (j = 0; j < n; j++) {
        int32_t e = ax - level_mag(d, rv[j]);
        if (e < 0) e = -e;
        if (best < 0 || e < best) { best = e; bj = j; }
    }
    if (e2) *e2 = best < 0 ? 0 : (int64_t)best * best;
    if (n == 0) return o;
    return (uint8_t)((o & 0x80) ? rv[bj] : (rv[bj] & 0x7f));
}

int x2demap_frame(x2demap_t *d, const uint8_t oct[X2MAP_N], uint8_t *bits)
{
    uint8_t lv[X2MAP_N];
    int i;
    if (!x2map_bits(&d->m)) return -1;
    for (i = 0; i < X2MAP_N; i++) {
        int64_t e2;
        uint8_t o = d->alaw ? (uint8_t)(oct[i] ^ 0x2A) : oct[i];
        lv[i] = x2demap_level(d, i, o, &e2);
        d->err2 += e2; d->nerr++;
        if (d->nerr >= (1 << 24)) { d->err2 >>= 1; d->nerr >>= 1; }     /* a mean, not a wrap */
    }
    return x2map_unframe(&d->m, lv, bits);
}

int32_t x2demap_dmin(int index, int pad_mode)
{
    x2map_t m;
    const uint8_t *rv, *sn;
    int32_t dmin = 0;
    int pos, j, n;
    x2map_init(&m, index, pad_mode, 0);
    for (pos = 0; pos < X2MAP_N; pos++) {
        n = x2map_list(&m, pos, &rv, &sn);
        if (!n) return 0;
        /* largest first; the smallest also against its mirror, -x */
        for (j = 0; j < n; j++) {
            int32_t a = v90_octet_linear(0, (uint8_t)(rv[j] | 0x80));
            int32_t b = j + 1 < n ? v90_octet_linear(0, (uint8_t)(rv[j + 1] | 0x80)) : -a;
            int32_t g = a - b;
            if (g < 0) g = -g;
            if (dmin == 0 || g < dmin) dmin = g;
        }
    }
    return dmin;
}
