/* v90d/vfc - the 3429-baud modulator (spec 5.1, 7.6):
 *   out[n] = Re{ exp(j 2 pi 12 n / 49) * SUM_k a[k] g[3 (n - 20) - 7 k] }
 * as SUM_j Re{ vfc_pb[n mod 49][j] a[floor(3 n / 7) - j] } (tools/gen_tabs.py);
 * (0.9.0) at a Rockwell modem's clock, 539 / 540 of that, with a shaped
 * root raised cosine pulse of its own, as
 * SUM_j Re{ vfc_pb_rw[n mod 180][j] a[floor(77 n / 180) - j] } */
#include "vfc_priv.h"

void vfc_mod_init(vfc_mod_t *m, int gain_q12)
{
    unsigned i;
    for (i = 0; i < VFC_MOD_HIST; i++) m->a[i][0] = m->a[i][1] = 0;
    m->nsym = 0; m->khi = 0; m->ph = 0; m->r7 = 0; m->rw = m->b3200 = 0;
    m->gain = (int16_t)(gain_q12 < 0 ? 0 : gain_q12 > 32767 ? 32767 : gain_q12);
}

void vfc_mod_3200(vfc_mod_t *m)
{
    m->b3200 = 1;
}

void vfc_mod_rockwell(vfc_mod_t *m)
{
    m->rw = 1;
}

void vfc_mod_push(vfc_mod_t *m, int re_q11, int im_q11)
{
    unsigned i = m->nsym & (VFC_MOD_HIST - 1);
    m->a[i][0] = (int16_t)re_q11; m->a[i][1] = (int16_t)im_q11;
    m->nsym++;
}

void vfc_mod_push_q(vfc_mod_t *m, unsigned q)
{
    static const int8_t jq[4][2] = { { 1, 0 }, { 0, 1 }, { -1, 0 }, { 0, -1 } };
    vfc_mod_push(m, jq[q & 3u][0] * VFC_ONE, jq[q & 3u][1] * VFC_ONE);
}

void vfc_mod_push_pt(vfc_mod_t *m, const vfc_rate_t *rate, vfc_pt_t p, unsigned rot)
{
    /* the unit in Q15, the symbol in Q11, rounded (14400's unit is VFC_U
     * times 16: exactly VFC_U's products) */
    int re = (p.x * rate->u_re - p.y * rate->u_im + 8) >> 4, im = (p.x * rate->u_im + p.y * rate->u_re + 8) >> 4, t;
    for (rot &= 3u; rot > 0; rot--) { t = re; re = -im; im = t; }
    vfc_mod_push(m, re, im);
}

int16_t vfc_mod_out(vfc_mod_t *m)
{
    const int16_t (*h)[2] = m->b3200 ? vfc_pb_3200[m->ph] : m->rw ? vfc_pb_rw[m->ph] : vfc_pb[m->ph];
    unsigned j, nt = m->b3200 ? VFC_PB_TAPS : m->rw ? vfc_pb_rw_n[m->ph] : vfc_pb_n[m->ph], k = m->khi;
    int32_t acc = 0, y;
    while (m->nsym <= m->khi) vfc_mod_push(m, 0, 0);
    /* |h| < 2^13, |a| < 2^12, at most 18 taps, two products each: < 2^31 */
    for (j = 0; j < nt; j++, k--) {
        const int16_t *a = m->a[k & (VFC_MOD_HIST - 1)];
        acc += (int32_t)h[j][0] * a[0] - (int32_t)h[j][1] * a[1];
    }
    /* Q12 to sample units, rounded, then the gain (Q12) */
    y = (acc + 2048) >> 12;
    y = (int32_t)(((int64_t)y * m->gain + 2048) >> 12);
    /* the next sample */
    if (m->b3200) {
        if (++m->ph == VFC_PB_3200_PH) m->ph = 0;
        m->r7 = (uint8_t)(m->r7 + 2);
        if (m->r7 >= 5) { m->r7 = (uint8_t)(m->r7 - 5); m->khi++; }
    } else if (m->rw) {
        /* 77 / 180 of a symbol a sample (the sum in unsigned: up to 256) */
        unsigned r = m->r7 + 77u;
        if (++m->ph == VFC_PB_RW_PH) m->ph = 0;
        if (r >= 180u) { r -= 180u; m->khi++; }
        m->r7 = (uint8_t)r;
    } else {
        if (++m->ph == VFC_PB_PH) m->ph = 0;
        m->r7 = (uint8_t)(m->r7 + 3);
        if (m->r7 >= 7) { m->r7 = (uint8_t)(m->r7 - 7); m->khi++; }
    }
    return (int16_t)(y > 32767 ? 32767 : y < -32768 ? -32768 : y);
}
