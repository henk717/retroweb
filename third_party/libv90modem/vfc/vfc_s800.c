/* v90d/vfc - V.FC's 800-baud start-up, the answerer's side (vfc_s800.h;
 * vfc_impl_spec.md 2-4). */
#include "vfc_s800.h"
#include "../modem/sintab.h"

/* spec 3.4: (first, second) channel bits -> quadrant step: 00 +3, 10 0,
 * 11 +1, 01 +2; indexed first | second << 1 */
static const uint8_t step_of[4] = { 3, 0, 2, 1 };
/* ... and back: step -> first | second << 1 */
static const uint8_t bits_of[4] = { 1, 3, 2, 0 };

/* ---- the modulator ---- */

void vfc_m8_init(vfc_m8_t *m, const int16_t (*p)[2], unsigned half, int32_t n_first)
{
    unsigned i;
    m->p = p; m->half = (uint8_t)half; m->n = n_first; m->k_next = 0;
    for (i = 0; i < 8; i++) m->q[i] = (uint8_t)VFC_M8_OFF;
}

int32_t vfc_m8_out(vfc_m8_t *m)
{
    int32_t n = m->n, h = m->half, acc = 0, k, lo;
    /* the symbols within half of n: k from ceil((n - half) / 10), k >= 0 */
    lo = n - h <= 0 ? 0 : (n - h + 9) / 10;
    for (k = lo; k < m->k_next && 10 * k <= n + h; k++) {
        const int16_t *t = m->p[n - 10 * k + h];
        switch (m->q[k & 7]) {
        case 0: acc += t[0]; break;     /* Re{ j^q (re + j im) } */
        case 1: acc -= t[1]; break;
        case 2: acc -= t[0]; break;
        case 3: acc += t[1]; break;
        default: break;
        }
    }
    m->n++;
    return acc;
}

/* ---- the ID (spec 2) ---- */

#define ID_BURST    2240u       /* the first frame's first channel bit */
#define ID_BURST_N  1201u       /* 18 whole frames and 49 bits of a 19th */
static const char id_tail[] = "101100111110001011100100";

/* the scrambler's input for channel bit i: ones, the ROCK frames, the tail */
static int id_data(uint32_t i)
{
    static const uint8_t first[8] = { 0x52, 0x4F, 0x43, 0x4B, 0x00, 0x00, 0x00, 0x00 };
    static const uint8_t later[8] = { 0x52, 0x4F, 0x43, 0x4B, 0x01, 0x01, 0x01, 0x01 };
    if (i < ID_BURST) return 1;
    i -= ID_BURST;
    if (i < ID_BURST_N) {
        const uint8_t *f = i < 64 ? first : later;
        return (f[(i & 63) >> 3] >> (i & 7)) & 1;       /* octets LSB first */
    }
    i -= ID_BURST_N;
    if (i < sizeof id_tail - 1) return id_tail[i] - '0';
    return 1;
}

void vfc_id_init(vfc_id_t *s)
{
    vfc_m8_init(&s->m, vfc_id_pb, 20, -8);      /* symbol 0 at the tone's onset + 8 */
    v34_scr_init(&s->scr, V34_GPA);
    s->scr.sr = 0x7FFFFF;                       /* the register all ones (spec 2) */
    s->bit = 0; s->q = 0;
}

int32_t vfc_id_tx(vfc_id_t *s)
{
    while (vfc_m8_want(&s->m)) {
        uint32_t k = (uint32_t)s->m.k_next;
        if (k > 0) {
            int b1 = vfc_scr_startup(&s->scr, id_data(s->bit));
            int b2 = vfc_scr_startup(&s->scr, id_data(s->bit + 1));
            s->bit += 2;
            s->q = (uint8_t)((s->q + step_of[b1 | b2 << 1]) & 3u);
        }
        /* 2000 Hz is 2.5 cycles a symbol: the carrier's (-1)^k */
        vfc_m8_push(&s->m, (s->q + 2u * (k & 1u)) & 3u);
    }
    return vfc_m8_out(&s->m);
}

/* ---- the answerer's start-up (spec 3.2-3.5, 4) ---- */

#define A8_MARKER   VFC_A8_MARKER
#define A8_PROBE    1560
#define A8_GAP      3320
#define A8_CHAN     VFC_A8_CHAN /* the channel's first sample; symbol 0 at + 30 */
#define A8_ALT      81          /* alternation symbols */
#define A8_MSG      183         /* fill 25, preamble 70, the 88-bit block */
#define A8_FRAMES_BITS (6u * 160u + 3u * 40u + 39u)
static const char a8_fill[] = "0101011110110010011011001";
static const char a8_pre[] = "1100010110";
static const char a8_block[] =
    "1011111001101001101100100101110010011010100000100110011010110010011000100100001111111010";
#define A8_HDR 0x121Bu          /* 001001000011011, frame bit 0 in bit 14 */

/* spec 4.2, bits 15-39 (transmission order) as bit i = frame bit 15 + i */
const uint32_t vfc_a8_fixed[VFC_A8_FRAMES] = {
    /* A0 0000111101111100100000111  A1 1010101001111010010001111
     * A2 1000011001110010000000101  A3 0100100001111110100000101
     * A4 1100000001110000000000111  A5 1110000001110000000000011
     * A6 1110111101111110000001001  (test_s800 checks these against the strings) */
    0x1C13EF0u, 0x1E25E55u, 0x1404E61u, 0x1417E12u, 0x1C00E03u, 0x1800E07u, 0x1207EF7u
};

void vfc_a8_init(vfc_a8_t *s)
{
    vfc_m8_init(&s->m, vfc_a8_pb, 30, -30);
    v34_scr_init(&s->scr, V34_GPA);
    /* the alternation's channel bits, 0 then 1 a symbol, fill the register:
     * the newest (bit 0) a 1 */
    s->scr.sr = 0x555555u & 0x7FFFFF;
    s->n = 0; s->bit = 0; s->n_idle = -1; s->q = 0;
}

/* the scrambler's input for data bit i (after the alternation); -1 past
 * the last */
static int a8_data(vfc_a8_t *s, uint32_t i)
{
    uint32_t j, f, w;
    if (i < 25) return a8_fill[i] - '0';
    if (i < 95) return a8_pre[(i - 25) % 10] - '0';
    if (i < A8_MSG) return a8_block[i - 95] - '0';
    i -= A8_MSG;
    if (s->n_idle < 0) {
        if (i < VFC_A8_IDLE_DEF) return 1;
        s->n_idle = VFC_A8_IDLE_DEF;
    }
    if (i < (uint32_t)s->n_idle) return 1;
    j = i - (uint32_t)s->n_idle;
    if (j >= A8_FRAMES_BITS) return -1;
    f = j / 160u; w = j % 40u;
    return w < 15 ? (int)((A8_HDR >> (14 - w)) & 1u) : (int)((vfc_a8_fixed[f] >> (w - 15)) & 1u);
}

int vfc_a8_marker_in(vfc_a8_t *s, int32_t in)
{
    if (s->n >= A8_MARKER) return 0;
    s->n = A8_MARKER - (in < 0 ? 0 : in);
    return 1;
}

int vfc_a8_place_a0(vfc_a8_t *s, int32_t a0)
{
    int32_t n_idle, sent;
    if (s->n_idle >= 0) return 0;
    /* A0's centre is VFC_A8_A0(0) + 5 n_idle: the nearest even n_idle */
    n_idle = a0 - VFC_A8_A0(0) + 5;
    n_idle = n_idle < 0 ? 0 : n_idle / 10 * 2;
    sent = (int32_t)s->bit - A8_MSG;            /* idle ones already out (or due) */
    if (sent > n_idle) n_idle = (sent + 1) & ~1;
    if (n_idle > 32000) n_idle = 32000;
    s->n_idle = (int16_t)n_idle;
    return 1;
}

int32_t vfc_a8_tx(vfc_a8_t *s)
{
    int32_t n = s->n++;
    if (n < A8_MARKER) return 0;
    if (n < A8_PROBE) return vfc_a8_marker[(n - A8_MARKER) % 20];
    if (n < A8_GAP) return vfc_a8_probe[(n - A8_PROBE) % 160];
    if (n < A8_CHAN) return 0;
    while (vfc_m8_want(&s->m)) {
        int32_t k = s->m.k_next;
        unsigned q = VFC_M8_OFF;
        if (k > 0 && k < A8_ALT) q = s->q = (uint8_t)((s->q + 2u) & 3u);
        else if (k == 0) q = 0;
        else {
            int d1 = a8_data(s, s->bit), d2 = d1 < 0 ? -1 : a8_data(s, s->bit + 1);
            if (d1 >= 0 && d2 >= 0) {
                int b1 = vfc_scr_startup(&s->scr, d1), b2 = vfc_scr_startup(&s->scr, d2);
                s->bit += 2;
                q = s->q = (uint8_t)((s->q + step_of[b1 | b2 << 1]) & 3u);
            }
        }
        vfc_m8_push(&s->m, q);
    }
    return vfc_m8_out(&s->m);
}

/* ---- the frame receiver ---- */

void vfc_f8rx_init(vfc_f8rx_t *r, unsigned fc_hz, int poly)
{
    unsigned i;
    r->ph = 0; r->dph = (uint32_t)(((uint64_t)fc_hz << 32) / VFC_FS);
    for (i = 0; i < VFC_F8_TAPS; i++) r->zr[i] = r->zi[i] = 0;
    for (i = 0; i < 10; i++) r->e[i] = 0;
    r->yr = r->yi = 0;
    r->pos = 0; r->p = 0; r->best = 0; r->have = 0;
    v34_scr_init(&r->scr, poly);
    r->win = 0; r->nbits = 0; r->since = 40; r->frame = 0; r->nframes = 0;
}

/* one data bit in: 1 when it ends a frame */
static int f8_bit(vfc_f8rx_t *r, int b)
{
    uint32_t v = 0;
    unsigned i;
    r->win = (r->win << 1) | (uint64_t)(vfc_descr_startup(&r->scr, b) & 1);
    r->nbits++;
    if (r->since < 0xFFFFFFFFu) r->since++;
    if (r->nbits < 40 || r->since < 40) return 0;
    /* frame bit j at bit 39 - j: the header in 39..25, bits 23-26 in 16..13 */
    if (((r->win >> 25) & 0x7FFFu) != A8_HDR || ((r->win >> 13) & 0xFu) != 0x7u) return 0;
    for (i = 0; i < 25; i++) v |= (uint32_t)((r->win >> (24 - i)) & 1u) << i;
    r->frame = v; r->nframes++; r->since = 0;
    return 1;
}

void vfc_f8rx_lp(vfc_f8rx_t *r, int16_t x, int32_t *yr, int32_t *yi)
{
    int32_t c = sintab[((r->ph >> 22) + SIN_N / 4) & SIN_MASK], s = sintab[(r->ph >> 22) & SIN_MASK];
    int32_t ar = 0, ai = 0;
    unsigned i, j;
    r->ph += r->dph;
    /* x e^{-j wt}, then the lowpass */
    r->zr[r->pos] = (int16_t)(((int32_t)x * c) >> 15);
    r->zi[r->pos] = (int16_t)(-((int32_t)x * s) >> 15);
    r->pos = (uint8_t)(r->pos + 1 == VFC_F8_TAPS ? 0 : r->pos + 1);
    for (i = 0, j = r->pos; i < VFC_F8_TAPS; i++, j = j + 1 == VFC_F8_TAPS ? 0 : j + 1) {
        ar += vfc_f8_lp[i] * r->zr[j]; ai += vfc_f8_lp[i] * r->zi[j];
    }
    *yr = ar >> 14; *yi = ai >> 14;
}

int vfc_f8rx_dec(vfc_f8rx_t *r, int32_t ar, int32_t ai, int pick)
{
    unsigned i, p = r->p;
    int got = 0;
    /* the symbol phase: the most energy over the last 64 symbols or so,
     * moved only for 20 % more (a move costs one decision) */
    if (pick) {
        r->e[p] += (int64_t)ar * ar + (int64_t)ai * ai - (r->e[p] >> 6);
        if (p == 9) {
            unsigned b = 0;
            for (i = 1; i < 10; i++) if (r->e[i] > r->e[b]) b = i;
            if (5 * r->e[b] > 6 * r->e[r->best]) r->best = (uint8_t)b;
        }
    }
    if (p == r->best) {
        if (r->have) {
            /* y conj(y_prev): the quadrant step nearest its angle */
            int64_t dr = (int64_t)ar * r->yr + (int64_t)ai * r->yi, di = (int64_t)ai * r->yr - (int64_t)ar * r->yi;
            int64_t adr = dr < 0 ? -dr : dr, adi = di < 0 ? -di : di;
            unsigned st = adr >= adi ? (dr >= 0 ? 0u : 2u) : (di >= 0 ? 1u : 3u), bb = bits_of[st];
            got |= f8_bit(r, (int)(bb & 1u));
            got |= f8_bit(r, (int)(bb >> 1));
        }
        r->yr = ar; r->yi = ai; r->have = 1;
    }
    r->p = (uint8_t)(p == 9 ? 0 : p + 1);
    return got;
}

int vfc_f8rx_tick(vfc_f8rx_t *r, int16_t x)
{
    int32_t ar, ai;
    vfc_f8rx_lp(r, x, &ar, &ai);
    return vfc_f8rx_dec(r, ar, ai, 1);
}
