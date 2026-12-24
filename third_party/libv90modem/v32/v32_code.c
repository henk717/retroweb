/* V.32bis coding: scramblers (4), differential and trellis encoding and
 * signal mapping (2.3), rate sequences (5.3). */
#include "v32_priv.h"
#include "v34.h"

/* the scrambler of V.34 clause 7 (v34.h), the same polynomials: GPA
 * (1 + x^-5 + x^-23) for the answering modem, GPC (1 + x^-18 + x^-23) for
 * the calling one; reg bit 0 = the most recent bit, x^-n is bit n-1 */
static int scr(v32_scr_t *s, int answer, int bit, int descramble)
{
    v34_scr_t t;
    int out;
    v34_scr_init(&t, answer ? V34_GPA : V34_GPC);
    t.sr = s->reg;
    out = descramble ? v34_descramble(&t, bit) : v34_scramble(&t, bit);
    s->reg = t.sr;
    return out;
}

int v32_scramble(v32_scr_t *s, int answer, int di) { return scr(s, answer, di, 0); }
int v32_descramble(v32_scr_t *s, int answer, int ds) { return scr(s, answer, ds, 1); }

/* Figure 2-5: A 00, B 01, C 11, D 10 */
const uint8_t v32_abcd_label[4] = { 0, 1, 3, 2 };
const uint8_t v32_label_abcd[4] = { 0, 1, 3, 2 };

/* the Figure 2-1-scale constellation of a rate index: V.32bis's five.
 * V.32terbo's two (5, 6) and anything else: NULL (not another rate's: a
 * silent wrong table is worse than none); terbo's are v32_constel_q's */
const int8_t (*v32_constel(int rate))[2]
{
    switch (rate) {
    case 0:  return v32_c4800;
    case 1:  return v32_c7200;
    case 2:  return v32_c9600;
    case 3:  return v32_c12000;
    case 4:  return v32_c14400;
    default: return NULL;
    }
}

const int16_t (*v32_constel_q(int rate))[2]
{
    switch (rate) {
    case 5:  return v32_c16800;
    case 6:  return v32_c19200;
    default: return NULL;
    }
}

/* labels at a rate: 4 at 4800, 2^(3 + rate) coded */
static int npoints(int rate) { return rate == 0 ? 4 : 1 << (3 + rate); }

void v32_point(int rate, int label, int *x, int *y)
{
    const int8_t (*c)[2] = v32_constel(rate);
    if (!c) { *x = *y = 0; return; }
    *x = c[label][0]; *y = c[label][1];
}

void v32_point_q(int rate, int label, int *x, int *y)
{
    const int8_t (*c)[2];
    const int16_t (*t)[2];
    if (label < 0 || label >= npoints(rate)) { *x = *y = 0; return; }
    if ((c = v32_constel(rate)) != NULL) { *x = c[label][0] * V32_PQ; *y = c[label][1] * V32_PQ; return; }
    if ((t = v32_constel_q(rate)) != NULL) { *x = t[label][0]; *y = t[label][1]; return; }
    *x = *y = 0;
}

void v32_state_point(int abcd, int *x, int *y)
{
    v32_point(0, v32_abcd_label[abcd & 3], x, y);
}

/* Figure 1. Delay elements a, b, c from left to right, c = Y0:
 *   a' = c
 *   b' = a + Y1 + Y2 + c.(b + Y2)
 *   c' = b + Y2 + Y1.c                       (+ is exclusive-or, . is and) */
int v32_trellis_next(int st, int y12)
{
    int a = (st >> 2) & 1, b = (st >> 1) & 1, c = st & 1;
    int y1 = (y12 >> 1) & 1, y2 = y12 & 1;
    int p = b ^ y2;
    int nb = a ^ y1 ^ y2 ^ (c & p);
    int nc = p ^ (y1 & c);
    return (c << 2) | (nb << 1) | nc;
}

int v32_encode(v32_enc_t *e, int rate, int q, int *x, int *y)
{
    int n = 2 + rate, q12 = (q >> (n - 2)) & 3, rest = q & ((1 << (n - 2)) - 1);
    int label;
    if (rate == 0) {
        /* Table 2: phase quadrant change +90, 0, +180, +270 for 00, 01, 10, 11 */
        static const int adv[4] = { 1, 0, 2, 3 };
        int s = (v32_label_abcd[e->y] + adv[q12]) & 3;
        e->y = v32_abcd_label[s];
        label = e->y;
    } else {
        /* Table 1: with v = Y1 + 2.Y2, v[n] = v[n-1] + Q1 + 2.Q2 modulo 4 */
        int v = ((e->y >> 1) | ((e->y & 1) << 1)) + ((q12 >> 1) | ((q12 & 1) << 1));
        int y0 = e->st & 1;
        v &= 3;
        e->y = ((v & 1) << 1) | (v >> 1);
        label = (y0 << n) | (e->y << (n - 2)) | rest;
        e->st = v32_trellis_next(e->st, e->y);
    }
    /* V.32bis's rates the way v32_point read them before the terbo tables
     * (one table lookup a symbol: HST's forward channel is this encoder,
     * and cost-hst's fwdhold had grown 1.35 % with v32_point_q here) */
    if (rate < V32_NRATES_BIS) {
        const int8_t (*c)[2] = v32_constel(rate);
        if (c) { *x = c[label][0] * V32_PQ; *y = c[label][1] * V32_PQ; }
        else *x = *y = 0;
    } else v32_point_q(rate, label, x, y);
    return label;
}

/* Figure 1/V.32. In quadrant A, Q4 selects the outer column and
 * Q3 the outer row. Rotate both coordinates through the quadrant
 * produced by Table 1 (the same differential pair as at 4800). */
void v32_nr_encode(v32_enc_t *e, int q, int *x, int *y)
{
    int u, v, k;
    v32_encode(e, 0, q >> 2, &u, &v);
    u = -2 - 4 * (q & 1); v = -2 - 2 * (q & 2);
    for (k = v32_label_abcd[e->y]; k; k--) {
        int tmp = u;
        u = -v; v = tmp;
    }
    *x = u * V32_PQ; *y = v * V32_PQ;
}

int v32_nr_slice(int x, int y, int unit, int *dx, int *dy)
{
    int h = x >= 0, v = y >= 0;
    int col = x < -4 * unit || x >= 4 * unit;
    int row = y < -4 * unit || y >= 4 * unit;
    *dx = (h ? 1 : -1) * (2 + 4 * col);
    *dy = (v ? 1 : -1) * (2 + 4 * row);
    return ((2 * v + h) << 2) | (h == v ? 2 * row + col : 2 * col + row);
}

int v32_nr_decode(int label, int *prev)
{
    return (v32_decode_bits(0, label >> 2, prev) << 2) | (label & 3);
}

uint16_t v32_rate_word(unsigned rates)
{
    uint16_t w = V32_RW_BASE;
    if (rates & V32_R4800)  w |= 1u << 10;      /* B5 */
    if (rates & V32_R9600)  w |= 1u << 9;       /* B6 */
    if (rates & V32_R7200)  w |= 1u << 6;       /* B9 */
    if (rates & V32_R12000) w |= 1u << 5;       /* B10 */
    if (rates & V32_R14400) w |= 1u << 3;       /* B12 */
    /* V.32terbo (docs/v32terbo-spec.md, G1): two of the bits V.32bis
     * reserves (Table 5, Note 2) */
    if (rates & V32_R16800) w |= 1u << 2;       /* B13 */
    if (rates & V32_R19200) w |= 1u << 1;       /* B14 */
    return w;
}

int v32_word_bis(uint16_t w)
{
    return (w & V32_RW_B4) && (w & V32_RW_B8);
}

unsigned v32_word_rates_far(uint16_t w)
{
    unsigned r;
    if (v32_word_bis(w)) return v32_word_rates(w);
    r = (w & (1u << 10)) ? V32_R4800 : 0u;
    if (w & (1u << 9)) r |= V32_R9600;
    return r;
}

uint16_t v32_rate_word_v32(unsigned rates)
{
    uint16_t w = V32_RW_BASE & ~(V32_RW_B4 | V32_RW_B8);   /* B7 B11 B15 */
    if (rates & V32_R4800) w |= 1u << 10;                    /* B5 */
    if (rates & V32_R9600) w |= (1u << 9) | V32_RW_B8;       /* B6, trellis coded */
    return w;
}

unsigned v32_word_rates(uint16_t w)
{
    unsigned r = 0;
    if (w & (1u << 10)) r |= V32_R4800;
    if (w & (1u << 9))  r |= V32_R9600;
    if (w & (1u << 6))  r |= V32_R7200;
    if (w & (1u << 5))  r |= V32_R12000;
    if (w & (1u << 3))  r |= V32_R14400;
    if (w & (1u << 2))  r |= V32_R16800;
    if (w & (1u << 1))  r |= V32_R19200;
    return r;
}
