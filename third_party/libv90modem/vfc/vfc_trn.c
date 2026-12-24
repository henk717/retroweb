/* v90d/vfc - the 3429-baud start-up's symbols (spec 5.2, 6.2, 6.3): S,
 * S-bar, the 2-point and absolute segments from their seeds, the
 * differential segment, and what it carries in sequence 2 (the message, R
 * and E); and their receiver's side, the differential decoder. */
#include "vfc_priv.h"

/* spec 5.2: the seeds, bits 0..22 of their segment in time order */
static const char *const seed_str[2][2] = {
    [V34_GPC] = { "00000000100100000100001", "00001000111101101000010" },
    [V34_GPA] = { "00101001010110101101010", "10111011110001010010100" },
};

void vfc_trn_init(vfc_trn_t *t, int poly, unsigned n_s)
{
    v34_scr_init(&t->scr, poly);
    t->poly = (uint8_t)poly; t->n_s = (uint16_t)n_s;
    t->seg = VFC_TS_S; t->k = 0; t->q = 0;
}

/* the next scrambled bit of a 2-point or absolute segment: its seed's bit
 * k, then the scrambler on ones (start-up convention), the seed being its
 * register */
static unsigned seg_bit(vfc_trn_t *t, unsigned k)
{
    if (k < 23) {
        unsigned b = (unsigned)(seed_str[t->poly][t->seg == VFC_TS_ABS][k] - '0');
        t->scr.sr = ((t->scr.sr << 1) | b) & 0x7FFFFFu;
        return b;
    }
    return (unsigned)vfc_scr_startup(&t->scr, 1);
}

unsigned vfc_trn_next(vfc_trn_t *t, unsigned d)
{
    /* spec 5.2's maps: absolute (first, second) -> q, differential step */
    static const uint8_t abs_q[4] = { 2, 1, 3, 0 };     /* index first | second << 1 */
    static const uint8_t step[4] = { 3, 0, 2, 1 };
    unsigned q;
    switch (t->seg) {
    case VFC_TS_S:
        q = t->k & 1u;
        if (++t->k == t->n_s) { t->seg = VFC_TS_SBAR; t->k = 0; }
        break;
    case VFC_TS_SBAR:
        q = 2u + (t->k & 1u);
        if (++t->k == VFC_SBAR_LEN) { t->seg = VFC_TS_TWO; t->k = 0; }
        break;
    case VFC_TS_TWO:
        q = (t->q + 2u * seg_bit(t, t->k)) & 3u;
        if (++t->k == VFC_TWO_LEN) { t->seg = VFC_TS_ABS; t->k = 0; }
        break;
    case VFC_TS_ABS: {
        unsigned b1 = seg_bit(t, 2u * t->k), b2 = seg_bit(t, 2u * t->k + 1u);
        q = abs_q[b1 | b2 << 1];
        if (++t->k == VFC_ABS_LEN) { t->seg = VFC_TS_DIFF; t->k = 0; }
        break;
    }
    default: {
        unsigned b1 = (unsigned)vfc_scr_startup(&t->scr, (int)(d & 1u));
        unsigned b2 = (unsigned)vfc_scr_startup(&t->scr, (int)((d >> 1) & 1u));
        q = (t->q + step[b1 | b2 << 1]) & 3u;
        if (t->k < 0xFFFFu) t->k++;
        break;
    }
    }
    t->q = (uint8_t)q;
    return q;
}

/* ---- our cleardown (vfc.h) ---- */

unsigned vfc_rn_q(vfc_trn_t *t, unsigned i, int answering, unsigned w)
{
    unsigned j;
    if (i < VFC_CD_PRE + VFC_CD_REV) {
        /* t->q, the last training symbol's, holds until the pattern's last */
        unsigned q = (t->q + (answering ? 2u * (i & 1u) : 0u) + (i >= VFC_CD_PRE ? 2u : 0u)) & 3u;
        if (i == VFC_CD_PRE + VFC_CD_REV - 1) t->q = (uint8_t)q;
        return q;
    }
    j = (2u * (i - VFC_CD_PRE - VFC_CD_REV)) & 15u;
    return vfc_trn_next(t, ((w >> j) & 1u) | ((w >> (j + 1u)) & 1u) << 1);
}

unsigned vfc_cd_q(vfc_trn_t *t, unsigned i, int answering) { return vfc_rn_q(t, i, answering, VFC_RATE_NONE); }

void vfc_cd_push(vfc_mod_t *mod, vfc_trn_t *trn, vfc_enc_t *enc, const vfc_rate_t *rate,
                 uint16_t *sym, uint8_t *ext, int far_cd, int answering)
{
    if (*sym < VFC_CD_DATA)
        vfc_mod_push_pt(mod, rate, vfc_enc_symbol(enc), (trn->q + 2u) & 3u);
    else if (*sym < VFC_CD_DATA + VFC_CD_LEN)
        vfc_mod_push_q(mod, vfc_cd_q(trn, *sym - VFC_CD_DATA, answering));
    else if (far_cd && *sym == VFC_CD_DATA + VFC_CD_LEN) {
        /* straight on from the R (not once the tail has begun): its last 8
         * symbols over again, unbroken */
        vfc_mod_push_q(mod, vfc_cd_q(trn, VFC_CD_LEN - 8u + (*ext & 7u), answering));
        ++*ext;
        return;
    } else
        vfc_mod_push(mod, 0, 0);
    if (*sym < VFC_CD_END) ++*sym;
}

/* ---- sequence 2's content (spec 6.2, 6.3) ---- */

/* the message: a 16-bit header, a 4-bit field and 20 zeros, six times */
static const char msg_hdr[] = "1101010110011011";
static const char *const msg_field[VFC_MSG_BLOCKS] = { "0101", "1001", "0001", "0100", "1000", "0000" };

unsigned vfc_msg_bit(unsigned i)
{
    unsigned j = i % 40u, b = i / 40u;
    if (b >= VFC_MSG_BLOCKS) return 1;
    if (j < 16) return (unsigned)(msg_hdr[j] - '0');
    if (j < 20) return (unsigned)(msg_field[b][j - 16] - '0');
    return 0;
}

int vfc_seq2_bit(const vfc_seq2_t *c, uint32_t i)
{
    uint32_t n = c->ones1;
    if (i < n) return 1;
    if (i < n + VFC_MSG_BITS) return (int)vfc_msg_bit(i - n);
    n += VFC_MSG_BITS;
    if (i < n + c->ones2) return 1;
    n += c->ones2;
    if (i < n + 8) return (int)((i - n) & 1u);          /* 01010101 */
    n += 8;
    if (i < n + 16u * c->r_reps) return (c->r >> ((i - n) & 15u)) & 1;
    n += 16u * c->r_reps;
    if (i < n + 16u * c->e_reps) return (c->e >> ((i - n) & 15u)) & 1;
    return -1;
}

uint32_t vfc_seq2_len(const vfc_seq2_t *c)
{
    return (uint32_t)c->ones1 + VFC_MSG_BITS + c->ones2 + 8u + 16u * c->r_reps + 16u * c->e_reps;
}

/* ---- the far end's message (spec 6.2) ---- */

#define MSG_HDR16 0xD59Bu       /* 1101010110011011, the first bit high */
enum { MSGRX_SEEK, MSGRX_REC, MSGRX_HDR, MSGRX_DONE };

void vfc_msgrx_init(vfc_msgrx_t *m)
{
    unsigned i;
    m->hsr = 0; m->acc = 0; m->state = MSGRX_SEEK; m->n = 0; m->bits = 0; m->bad = 0;
    for (i = 0; i < VFC_MSG_BLOCKS; i++) m->rec[i] = 0;
}

void vfc_msgrx_bit(vfc_msgrx_t *m, unsigned bit)
{
    m->hsr = (m->hsr << 1) | (bit & 1u);
    switch (m->state) {
    case MSGRX_SEEK:
        if ((m->hsr & 0xFFFFFFu) == (0xFF0000u | MSG_HDR16)) { m->state = MSGRX_REC; m->bits = 0; m->acc = 0; }
        break;
    case MSGRX_REC:
        m->acc = (m->acc << 1) | (bit & 1u);
        if (++m->bits == 24) {
            m->rec[m->n++] = m->acc;
            m->state = m->n == VFC_MSG_BLOCKS ? MSGRX_DONE : MSGRX_HDR;
            m->bits = 0;
        }
        break;
    case MSGRX_HDR:
        if (++m->bits == 16) {
            if ((m->hsr & 0xFFFFu) == MSG_HDR16) { m->state = MSGRX_REC; m->bits = 0; m->acc = 0; }
            else { m->bad = 1; m->state = MSGRX_DONE; }
        }
        break;
    default:
        break;
    }
}

int vfc_msgrx_done(const vfc_msgrx_t *m) { return m->state == MSGRX_DONE; }

int vfc_msgrx_zero(const vfc_msgrx_t *m)
{
    unsigned i;
    if (m->n != VFC_MSG_BLOCKS || m->bad) return 0;
    for (i = 0; i < VFC_MSG_BLOCKS; i++) if (m->rec[i] & 0xFFFFFu) return 0;
    return 1;
}

/* ---- the differential segment received ---- */

void vfc_tdem_init(vfc_tdem_t *d, int poly, unsigned q_prev)
{
    v34_scr_init(&d->scr, poly);
    d->q = (uint8_t)(q_prev & 3u); d->w = 0; d->n = 0;
}

unsigned vfc_tdem_put(vfc_tdem_t *d, unsigned q)
{
    /* the step back to the scrambled bits (spec 5.2): +3 00, 0 10, +1 11, +2 01 */
    static const uint8_t bits[4] = { 1, 3, 2, 0 };      /* [step] -> first | second << 1 */
    unsigned b = bits[(q - d->q) & 3u];
    unsigned d1 = (unsigned)vfc_descr_startup(&d->scr, (int)(b & 1u));
    unsigned d2 = (unsigned)vfc_descr_startup(&d->scr, (int)(b >> 1));
    d->q = (uint8_t)(q & 3u);
    d->w = (d->w << 2) | d1 << 1 | d2;      /* bit 0: the newest */
    d->n += 2;
    return d1 | d2 << 1;
}

/* ---- R and E (spec 6.3): B0 in bit 0 ---- */

#define RATE_SYNC  0x000Fu      /* B3..B0: 0101 in R, 1010 in E */
#define RATE_FRAME 0x8880u      /* B7, B11, B15: 1 in R, 0 in E */
#define RATE_ZERO  0x0030u      /* B4, B5 */
#define RATE_BITS  0x7740u      /* B6, B8, B9, B10, B12, B13, B14 */

int vfc_rate_ok(unsigned r)
{
    r &= 0xFFFFu;
    return (r & RATE_SYNC) == 0x5u && (r & RATE_FRAME) == RATE_FRAME && (r & RATE_ZERO) == 0 && (r & RATE_BITS) != 0;
}

int vfc_rate_e_bps(unsigned e)
{
    static const struct { uint16_t bit; uint16_t kbps10; } rates[7] = {
        { 1u << 6, 1440 }, { 1u << 8, 1680 }, { 1u << 9, 1920 }, { 1u << 10, 2160 },
        { 1u << 12, 2400 }, { 1u << 13, 2640 }, { 1u << 14, 2880 },
    };
    unsigned i;
    e &= 0xFFFFu;
    if ((e & RATE_SYNC) != 0xAu || (e & (RATE_FRAME | RATE_ZERO)) != 0) return 0;
    for (i = 0; i < 7; i++)
        if ((e & RATE_BITS) == rates[i].bit) return rates[i].kbps10 * 10;
    return 0;       /* none, or more than one */
}
