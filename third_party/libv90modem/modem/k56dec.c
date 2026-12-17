/* See k56dec.h. Written from docs/history/k56-facts.md ("Data", "Robbed
 * bits", "A-law"); line B's k56enc does the frame. */
#include <string.h>
#include "k56dec.h"
#include "k56tab.h"
#include "../v90/v90_pcm.h"

static const int32_t pad_gain[3] = { 32768, 23198, 16423 };

/* the octet sent for magnitude index m and sign (as k56enc's) */
static uint8_t sent_octet(int alaw, int m, int positive)
{
    if (alaw) return (uint8_t)(((positive ? 0x80 : 0) | m) ^ 0x55);
    return (uint8_t)(positive ? 0xff - m : 0x7f - m);
}

/* the mu-law octet o arrives as behind pad (G.711's segment rule after the
 * scaled magnitude), the last bit forced on a robbed symbol */
static uint8_t arrive(uint8_t o, int pad, int robbed)
{
    if (pad > 0 && pad <= 2) {
        int32_t v = v90_octet_linear(0, o);
        uint32_t a = (uint32_t)(v < 0 ? -v : v), seg = 0;
        a = (uint32_t)(((uint64_t)a * (uint32_t)pad_gain[pad] + 16384) >> 15);
        a >>= 2;
        if (a > 8158u) a = 8158u;
        a += 33u;
        while ((a >> (seg + 6)) != 0 && seg < 7) seg++;
        o = (uint8_t)((v >= 0 ? 0xFF : 0x7F) ^ ((seg << 4) | ((a >> (seg + 1)) & 15u)));
    }
    return robbed ? (uint8_t)(o | 1) : o;
}

int32_t k56dec_level(int pad, int m)
{
    return v90_octet_linear(0, arrive((uint8_t)(0xff - (m & 0x7f)), pad, 0));
}

void k56dec_init(k56dec_t *d, int rate, int pad, uint8_t rbs, int alaw, int sign_neg)
{
    const uint8_t *bios;
    int n, k, s, r, o;
    memset(d, 0, sizeof *d);
    k56enc_init(&d->e, rate, pad, rbs);
    k56enc_set_line(&d->e, alaw, sign_neg);
    if (rate < 1 || rate > K56_NRATES_OURS || pad < 0 || pad > 2 || !d->e.rate) return;
    bios = k56_bios_any(rate, pad);
    n = k56_rate(rate)->M[pad] << (k56_rate(rate)->u - 1);
    d->ok = 1;
    for (r = 0; r < 2; r++) {
        uint8_t set[256];
        /* on a robbed symbol the server sends only points whose bit 0 is
         * clear (k56-facts.md "Robbed bits"; none to rob at u = 1) */
        int step = r && k56_rate(rate)->u > 1 ? 2 : 1;
        memset(set, 0, sizeof set);
        for (k = 0; k < n; k += step)
            for (s = 0; s < 2; s++) {
                uint8_t sent = sent_octet(alaw, bios[k], s);
                uint8_t a = alaw ? (uint8_t)(r ? sent | 1 : sent) : arrive(sent, pad, r);
                if (!set[a]) { d->inv[r][a] = sent; set[a] = 1; }
            }
        /* an octet no point arrives as: the point arriving nearest it */
        for (o = 0; o < 256; o++) {
            int32_t x = v90_octet_linear(alaw, (uint8_t)o), best = -1;
            if (set[o]) continue;
            d->inv[r][o] = (uint8_t)o;
            for (k = 0; k < n; k += step) {
                int pos = x >= 0;
                uint8_t sent = sent_octet(alaw, bios[k], pos);
                uint8_t a = alaw ? (uint8_t)(r ? sent | 1 : sent) : arrive(sent, pad, r);
                int32_t e = v90_octet_linear(alaw, a) - x;
                if (e < 0) e = -e;
                if (best < 0 || e < best) { best = e; d->inv[r][o] = sent; }
            }
        }
    }
}

int k56dec_bits(const k56dec_t *d) { return k56enc_bits(&d->e); }

int k56dec_frame(k56dec_t *d, const uint8_t *oct, uint8_t *bits)
{
    uint8_t in[K56ENC_N];
    int i;
    if (!d->ok) return -1;
    for (i = 0; i < K56ENC_N; i++) {
        int robbed = (int)((d->e.rob >> (d->e.frame * K56ENC_N + i)) & 1u);
        in[i] = d->inv[robbed][oct[i]];
    }
    return k56enc_unframe(&d->e, in, bits);
}
