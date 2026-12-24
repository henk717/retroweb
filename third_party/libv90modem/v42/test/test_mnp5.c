/* Wire vectors from an independent MNP5 peer (see docs/mnp5.md). */
#include <stdint.h>
#include <string.h>
#include "test.h"
#include "mnp5.h"

static uint8_t input[32000], wire[44000], plain[32000];

static void round_trip(const uint8_t *src, size_t n, const char *hex, size_t count, uint32_t hash)
{
    static const char digit[] = "0123456789abcdef";
    size_t i, j, pos, w = 0, r = 0;
    mnp5_t enc, dec;
    uint32_t h = 2166136261u;
    int rc;
    mnp5_init(&enc);
    mnp5_init(&dec);
    /* Fragment both directions at every octet, including inside escapes,
     * a 250-byte repeat and the final flush. */
    for (pos = 0; pos < n && w < sizeof wire;) {
        size_t out = 0;
        pos += mnp5_encode(&enc, src + pos, 1, wire + w, 1, &out);
        w += out;
    }
    do {
        size_t out = 0;
        rc = mnp5_flush(&enc, wire + w, 1, &out);
        w += out;
    } while (!rc && w < sizeof wire);
    CHECK_EQ_I(w, count); CHECK_EQ_I(enc.in, n); CHECK_EQ_I(enc.out, w);
    for (i = 0; i < w; i++) {
        h = (h ^ wire[i]) * 16777619u;
        if (hex && i < count) {
            CHECK_EQ_I(digit[wire[i] >> 4], hex[2*i]);
            CHECK_EQ_I(digit[wire[i] & 15], hex[2*i+1]);
        }
    }
    if (!hex) CHECK(h == hash);
    for (j = pos = 0; j < w + n + 2 && (pos < w || mnp5_pending(&dec)); j++) {
        size_t used, out = 0;
        rc = mnp5_decode(&dec, wire + pos, pos < w, &used, plain + r, r < n, &out);
        if (rc || (!used && !out)) break;
        pos += used; r += out;
    }
    CHECK_EQ_I(pos, w); CHECK_EQ_I(r, n); CHECK(!memcmp(plain, src, n));
    CHECK_EQ_I(dec.in, w); CHECK_EQ_I(dec.out, n);
    CHECK_EQ_I(dec.nbits, 0); CHECK(!mnp5_pending(&dec));
}

static void bad(void)
{
    /* Three zero literals then count 251. A flush with a zero pad bit. */
    static const uint8_t bad_count[] = {0, 0x0f, 0xec};
    static const uint8_t bad_flush[] = {0xff, 0xfe};
    static const uint8_t qx[] = {0, 0x0f, 0xff}; /* three zero literals, implicit count */
    size_t used, out = 0;
    mnp5_t d;
    mnp5_init(&d);
    CHECK(mnp5_decode(&d, bad_count, sizeof bad_count, &used, plain, 100, &out) < 0);
    mnp5_init(&d);
    CHECK(mnp5_decode(&d, bad_flush, sizeof bad_flush, &used, plain, 100, &out) < 0);
    mnp5_init(&d);
    CHECK_EQ_I(mnp5_decode(&d, qx, sizeof qx, &used, plain, 100, &out), 0);
    CHECK_EQ_I(out, 3); CHECK_EQ_I(d.nbits, 0);
}

int main(void)
{
    int k;
    const unsigned mask[] = { 1, 7, 255 };
    const size_t counts[] = { 16030, 18184, 36034 };
    const uint32_t hashes[] = { 0xa413fa1au, 0xa514de60u, 0x6f4c6120u };
#define VECTOR(s, hex) round_trip((const uint8_t *)(s), sizeof(s)-1, hex, (sizeof(hex)-1)/2, 0)
    VECTOR("AAA", "c08007ff");
    VECTOR("AB\0\1", "c0e088ffff");
    VECTOR("abracadabra!", "d0e8b641a40d28090537ff");
    VECTOR("\xff\0\xff", "ffc21fff");
    VECTOR("abcabcdebbbcdbbc", "d0e8b46025a4d2880011800fff");
    VECTOR("11112222333", "b1001b2111b3220fff");
    memset(input, 'A', 254);
    round_trip(input, 253, "c0807f5fff", 5, 0);
    round_trip(input, 254, "c0807f41ffff", 6, 0);
    for (k = 0; k < 3; k++) {
        uint32_t x = 1;
        size_t i;
        for (i = 0; i < sizeof input; i++) {
            x = x * 1664525u + 1013904223u;
            input[i] = (uint8_t)((x >> 24) & mask[k]);
        }
        round_trip(input, sizeof input, NULL, counts[k], hashes[k]);
    }
    bad();
    T_REPORT("mnp5");
}
