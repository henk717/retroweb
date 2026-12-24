/* MNP class 5 wire format, references and test provenance in docs/mnp5.md. */
#include <string.h>
#include "mnp5.h"

void mnp5_init(mnp5_t *s)
{
    unsigned i;
    memset(s, 0, sizeof *s);
    for (i = 0; i < 256; i++) s->symbol[i] = s->rank[i] = (uint8_t)i;
}

/* Stable frequency order. There are at most 255 positions to move.
 * Division by two preserves this order, including newly formed ties. */
static void observe(mnp5_t *s, uint8_t b)
{
    unsigned i = s->rank[b];
    s->freq[b]++;
    while (i && s->freq[b] > s->freq[s->symbol[i-1]]) {
        uint8_t other = s->symbol[i-1];
        s->symbol[i] = other; s->rank[other] = (uint8_t)i;
        i--;
    }
    s->symbol[i] = b; s->rank[b] = (uint8_t)i;
    if (s->freq[b] == 255)
        for (i = 0; i < 256; i++) s->freq[i] >>= 1;
    s->run = b == s->last ? s->run + 1 : 1;
    s->last = b;
}

/* MSB first. A rank is its binary width minus one in three bits,
 * then the rank without its leading one. Ranks 0..3 all take four
 * bits. Rank 255 carries an extra zero to distinguish it from flush. */
static void put(mnp5_t *s, unsigned value)
{
    unsigned n = 4, code = value;
    if (value == 255) { code = 2046; n = 11; }
    else if (value >= 4) {
        unsigned k = 2;
        while ((2u << k) <= value) k++;
        n = 3 + k;
        code = (k << k) | (value - (1u << k));
    }
    s->bits = (s->bits << n) | code;
    s->nbits += n;
}

static void drain(mnp5_t *s, uint8_t *out, size_t cap, size_t *len)
{
    while (s->nbits >= 8 && *len < cap) {
        s->nbits -= 8;
        out[(*len)++] = (uint8_t)(s->bits >> s->nbits);
        s->out++;
    }
}

size_t mnp5_encode(mnp5_t *s, const uint8_t *p, size_t n, uint8_t *out, size_t cap, size_t *len)
{
    size_t i = 0;
    drain(s, out, cap, len);
    while (i < n && *len < cap) {
        uint8_t b = p[i++];
        if (s->run >= 3) {
            if (s->run < 253 && b == s->last) { s->run++; continue; }
            put(s, s->run - 3);
            s->run = 0;
        }
        /* At most 7 residual bits, a 10-bit count and an 11-bit rank. */
        put(s, s->rank[b]);
        observe(s, b);
        s->dirty = 1;
        drain(s, out, cap, len);
    }
    s->in += i;
    return i;
}

int mnp5_flush(mnp5_t *s, uint8_t *out, size_t cap, size_t *len)
{
    drain(s, out, cap, len);
    if (s->nbits >= 8) return 0;
    if (s->dirty) {
        unsigned pad;
        if (s->run >= 3) put(s, s->run - 3);
        /* 11 ones and one-fill to the end of the octet, 32 bits at most
         * including the residual bits and the run count. */
        pad = 11 + ((0u - s->nbits - 11) & 7);
        s->bits = (s->bits << pad) | ((1u << pad) - 1);
        s->nbits += pad;
        s->dirty = 0; s->run = 0;
        drain(s, out, cap, len);
    }
    return s->nbits == 0;
}

/* Width of the next complete code, zero for a partial one. */
static unsigned width(const mnp5_t *s)
{
    unsigned k, n;
    if (s->nbits < 4) return 0;
    k = (s->bits >> (s->nbits - 3)) & 7;
    n = k < 2 ? 4 : 3 + k;
    if (n == 10 && s->nbits >= 10 && ((s->bits >> (s->nbits - 10)) & 1023) == 1023) n++;
    return n <= s->nbits ? n : 0;
}

int mnp5_pending(const mnp5_t *s) { return s->repeat || width(s); }

int mnp5_decode(mnp5_t *s, const uint8_t *p, size_t n, size_t *used,
                uint8_t *out, size_t cap, size_t *len)
{
    *used = *len = 0;
    for (;;) {
        unsigned w, value;
        if (s->repeat) {
            size_t k = cap - *len;
            if (!k) break;
            if (k > s->repeat) k = s->repeat;
            memset(out + *len, s->last, k);
            s->repeat -= (unsigned)k; s->out += k; *len += k;
        }
        if (s->repeat) break;
        w = width(s);
        if (!w) {
            if (*used == n) break;
            s->bits = (s->bits << 8) | p[(*used)++];
            s->nbits += 8; s->in++;
            continue;
        }
        s->nbits -= w;
        value = (s->bits >> s->nbits) & ((1u << w) - 1);
        if (w == 11 && value == 2047) {
            /* Flush can stand in for count zero after exactly three
             * matching literals on older peers. No dictionary reset. */
            unsigned mask = (1u << s->nbits) - 1;
            if ((s->bits & mask) != mask) return -1;
            s->run = s->nbits = 0;
            continue;
        }
        if (w == 11) value = 255;
        else if (w > 4) value = (1u << (w-3)) | (value & ((1u << (w-3)) - 1));
        if (s->run == 3) {
            if (value > 250) return -1;
            s->repeat = value;
            s->run = 0;
        } else {
            observe(s, s->symbol[value]);
            s->repeat = 1;
        }
    }
    return 0;
}
