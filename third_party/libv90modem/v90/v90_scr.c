/* V.34 clause 7 scrambler. See v90_scr.h: the scrambler of v34.h, its
 * register kept here (bit 0 the previous bit, x^-k is bit k-1). */
#include "v90_scr.h"
#include "v34.h"

void v90_scr_init(v90_scr_t *s) { s->reg = 0; }

static int scr(v90_scr_t *s, int bit, int poly, int descramble)
{
    v34_scr_t t;
    int out;
    v34_scr_init(&t, poly);
    t.sr = s->reg;
    out = descramble ? v34_descramble(&t, bit) : v34_scramble(&t, bit);
    s->reg = t.sr;
    return out;
}

int v90_scramble_gpc(v90_scr_t *s, int bit)   { return scr(s, bit, V34_GPC, 0); }
int v90_descramble_gpc(v90_scr_t *s, int bit) { return scr(s, bit, V34_GPC, 1); }
int v90_scramble_gpa(v90_scr_t *s, int bit)   { return scr(s, bit, V34_GPA, 0); }
int v90_descramble_gpa(v90_scr_t *s, int bit) { return scr(s, bit, V34_GPA, 1); }

/* eight bits at a time through v34_scramble_n / v34_descramble_n.
 * Whole octets are packed and unpacked without a loop: 1.1 % of cost-v92a
 * (ARMv5, 34666 bit/s up) */
static void scr_bits(v90_scr_t *s, uint8_t *bits, int n, int poly, int descramble)
{
    v34_scr_t t;
    v34_scr_init(&t, poly);
    t.sr = s->reg;
    for (; n >= 8; bits += 8, n -= 8) {
        unsigned w = (bits[0] & 1u) << 7 | (bits[1] & 1u) << 6 | (bits[2] & 1u) << 5 | (bits[3] & 1u) << 4
                   | (bits[4] & 1u) << 3 | (bits[5] & 1u) << 2 | (bits[6] & 1u) << 1 | (bits[7] & 1u);
        w = descramble ? v34_descramble_n(&t, w, 8) : v34_scramble_n(&t, w, 8);
        bits[0] = (uint8_t)(w >> 7 & 1); bits[1] = (uint8_t)(w >> 6 & 1);
        bits[2] = (uint8_t)(w >> 5 & 1); bits[3] = (uint8_t)(w >> 4 & 1);
        bits[4] = (uint8_t)(w >> 3 & 1); bits[5] = (uint8_t)(w >> 2 & 1);
        bits[6] = (uint8_t)(w >> 1 & 1); bits[7] = (uint8_t)(w & 1);
    }
    if (n > 0) {
        int k;
        unsigned w = 0;
        for (k = 0; k < n; k++) w = (w << 1) | (bits[k] & 1u);
        w = descramble ? v34_descramble_n(&t, w, n) : v34_scramble_n(&t, w, n);
        for (k = n - 1; k >= 0; k--, w >>= 1) bits[k] = (uint8_t)(w & 1);
    }
    s->reg = t.sr;
}

void v90_scramble_gpc_bits(v90_scr_t *s, uint8_t *bits, int n)   { scr_bits(s, bits, n, V34_GPC, 0); }
void v90_descramble_gpc_bits(v90_scr_t *s, uint8_t *bits, int n) { scr_bits(s, bits, n, V34_GPC, 1); }
void v90_scramble_gpa_bits(v90_scr_t *s, uint8_t *bits, int n)   { scr_bits(s, bits, n, V34_GPA, 0); }
void v90_descramble_gpa_bits(v90_scr_t *s, uint8_t *bits, int n) { scr_bits(s, bits, n, V34_GPA, 1); }
