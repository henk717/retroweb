/* v90d/vfc - the data mode's codes: the rates, constellations and cosets
 * (spec 7.4), the shell mapper's tables (7.3), and the encoder (7.1, 7.2,
 * 7.5). */
#include "vfc_priv.h"
#include "../modem/probe.h"

unsigned vfc_coset(int x, int y) { return vfc_coset_of(x, y); }

vfc_pt_t vfc_point(unsigned pair, unsigned coset)
{
    vfc_pt_t out = { 0, 0 };
    if (pair < VFC_NPAIRS) { out.x = vfc_pts[pair][coset & 7u][0]; out.y = vfc_pts[pair][coset & 7u][1]; }
    return out;
}

int vfc_pair(int x, int y)
{
    unsigned v;
    if (x < -VFC_LIM || x > VFC_LIM || y < -VFC_LIM || y > VFC_LIM || !(x & 1) || !(y & 1)) return -1;
    v = vfc_pair_grid[(x + VFC_LIM) / 2][(y + VFC_LIM) / 2];
    return v == 0xFF ? -1 : (int)v;
}

const vfc_rate_t *vfc_rate_of_bps(int bps)
{
    unsigned i;
    for (i = 0; i < VFC_NRATES; i++) if (vfc_rates[i].bps == bps) return &vfc_rates[i];
    return NULL;
}

const vfc_rate_t *vfc_rate_best(unsigned bits)
{
    unsigned i;
    for (i = VFC_NRATES; i-- > 0;) if (bits & vfc_rates[i].bit) return &vfc_rates[i];
    return NULL;
}

unsigned vfc_rates_for(int snr_db10, int max_bps)
{
    unsigned i, bits = VFC_R14400->bit;
    for (i = 1; i < VFC_NRATES; i++)
        if (snr_db10 >= vfc_need_db10(vfc_rates[i].bps) && (max_bps <= 0 || vfc_rates[i].bps <= max_bps))
            bits |= vfc_rates[i].bit;
    return bits;
}

int vfc_line_db10(int32_t mse, int64_t echo, int64_t far)
{
    /* the noise as a share of the signal, Q16 (65536 the signal): the
     * training's, or the echo's left over the far signal if more. Not the
     * sum: the line's noise is in both (the residue is heard with the far
     * end silent, noise and all), and the sum would count it twice */
    int64_t n = mse > 0 ? mse : 1;
    if (echo >= 0 && far > 0 && (echo << 16) / far > n) n = (echo << 16) / far;
    return probe_db10(65536, n);
}

void vfc_shell_init(v34_params_t *p, const vfc_rate_t *rate) { v34_shell_tables(p, rate->m); }

void vfc_enc_init(vfc_enc_t *e, const v34_params_t *shell, const vfc_rate_t *rate, int poly,
                  v34_getbit_fn get, void *user)
{
    e->shell = shell; e->rate = rate; e->get = get; e->user = user;
    v34_scr_init(&e->scr, poly);
    e->v = 0; e->w = 0; e->f5 = 0; e->pos = VFC_FRAME;
}

/* one mapping frame: its bits in time order (spec 7.1: symbol i's lo, its
 * hi, its Q bits from the LSB, then its shell bits; the shell bits are R0
 * from the LSB up), through the scrambler, the shell mapper, the
 * differential code and the trellis (the transmitter of spec 7.5, steps 1
 * to 7); ring m and Q give pair m 2^q + Q */
static void enc_frame(vfc_enc_t *e)
{
    const vfc_rate_t *rt = e->rate;
    unsigned k = vfc_frame_k(rt, e->f5), i, j, nsh = 0;
    uint8_t lohi[VFC_FRAME], ring[VFC_FRAME], qb[VFC_FRAME];
    uint32_t r0 = 0;
    for (i = 0; i < VFC_FRAME; i++) {
        unsigned lo = (unsigned)v34_scramble(&e->scr, e->get(e->user));
        unsigned hi = (unsigned)v34_scramble(&e->scr, e->get(e->user));
        lohi[i] = (uint8_t)(lo | hi << 1);
        qb[i] = 0;
        for (j = 0; j < rt->q; j++) qb[i] |= (uint8_t)(v34_scramble(&e->scr, e->get(e->user)) << j);
        for (j = vfc_shell_bits(rt, i, k); j > 0; j--, nsh++)
            r0 |= (uint32_t)v34_scramble(&e->scr, e->get(e->user)) << nsh;
    }
    v34_shell_map(e->shell, r0, ring);
    for (i = 0; i < VFC_FRAME; i++) {
        unsigned v = (e->v + 2u * (lohi[i] >> 1) + (lohi[i] & 1u)) & 3u;
        unsigned y0 = e->w & 1u, p = v & 1u, s = (v >> 1) ^ (p & y0), r = s ^ y0;
        e->pt[i] = vfc_point((unsigned)ring[i] << rt->q | qb[i], r | s << 1 | p << 2);
        e->v = (uint8_t)v;
        e->w = (uint8_t)vfc_trellis_next(e->w, s, p);
    }
    e->f5 = (uint8_t)(e->f5 == 4 ? 0 : e->f5 + 1);
    e->pos = 0;
}

vfc_pt_t vfc_enc_symbol(vfc_enc_t *e)
{
    if (e->pos >= VFC_FRAME) enc_frame(e);
    return e->pt[e->pos++];
}
