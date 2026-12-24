/* Viterbi decoder for the 8-state trellis code of Figure 1/V.32 bis, and the
 * differential decoder (Tables 1 and 2). */
#include "v32_priv.h"
#include "../modem/hst_tabs.h"     /* hst_vgrid_* */

void v32_vit_init(v32_vit_t *v, int rate)
{
    int s, y, k;
    v->rate = rate;
    /* 6.1, 6.2: the encoder's delay elements start at zero */
    for (s = 0; s < 8; s++) v->pm[s] = s ? (1 << 28) : 0;
    for (k = 0; k < 32; k++) for (s = 0; s < 8; s++) v->hist[k][s] = 0;
    for (s = 0; s < 8; s++) for (y = 0; y < 4; y++) v->next[s][y] = (uint8_t)v32_trellis_next(s, y);
    v->pos = 0; v->n = 0;
}

int v32_vit_search(v32_vit_t *v, int32_t zr, int32_t zi, int *hard)
{
    const int8_t (*c)[2] = v32_constel(v->rate);
    const int16_t (*cq)[2] = c ? NULL : v32_constel_q(v->rate);
    int npts = 1 << (3 + v->rate), sh = v->rate, i, s, y, best;
    int32_t bm[8], nm[8], lim = 16 * V32_UNIT, min;
    int bl[8];
    uint16_t *h = v->hist[v->pos];

    if (zr > lim) zr = lim; else if (zr < -lim) zr = -lim;
    if (zi > lim) zi = lim; else if (zi < -lim) zi = -lim;
    for (i = 0; i < 8; i++) { bm[i] = 0x7fffffff; bl[i] = 0; }
    /* nearest point of each subset Y0 Y1 Y2. At 14400 and over, of the
     * points that can be nearest in zr's cell (v32_slice_tabs.c), searched
     * in the subset's order as the whole subset would be: the same point
     * and distance as the search of every point */
    if (v->rate >= 4) {
        const uint16_t *off = v->rate == 4 ? v32_slice_off14400 : v->rate == 5 ? v32_slice_off16800 : v32_slice_off19200;
        const uint8_t *idx = v->rate == 4 ? v32_slice_idx14400 : v->rate == 5 ? v32_slice_idx16800 : v32_slice_idx19200;
        int per = 1 << sh, cx = ((zr >> 2) + 16 * V32_UNIT / 4) / (32 * V32_UNIT / 4 / V32_SLICE_N);
        int cy = ((zi >> 2) + 16 * V32_UNIT / 4) / (32 * V32_UNIT / 4 / V32_SLICE_N), k, j;
        if (cx > V32_SLICE_N - 1) cx = V32_SLICE_N - 1;
        if (cy > V32_SLICE_N - 1) cy = V32_SLICE_N - 1;
        off += (cx * V32_SLICE_N + cy) * 8;
        for (k = 0; k < 8; k++)
            for (j = off[k]; j < off[k + 1]; j++) {
                int32_t dx, dy, d;
                i = k * per + idx[j];
                if (c) { dx = zr - c[i][0] * V32_UNIT; dy = zi - c[i][1] * V32_UNIT; }
                else { dx = zr - cq[i][0] * (V32_UNIT / V32_PQ); dy = zi - cq[i][1] * (V32_UNIT / V32_PQ); }
                d = (dx >> 2) * (dx >> 2) + (dy >> 2) * (dy >> 2);
                if (d < bm[k]) { bm[k] = d; bl[k] = i; }
            }
    } else if (c) {
        for (i = 0; i < npts; i++) {
            int32_t dx = zr - c[i][0] * V32_UNIT, dy = zi - c[i][1] * V32_UNIT;
            int32_t d = (dx >> 2) * (dx >> 2) + (dy >> 2) * (dy >> 2);
            int k = i >> sh;
            if (d < bm[k]) { bm[k] = d; bl[k] = i; }
        }
    } else {
        /* V.32terbo's tables, V32_PQ units (the largest is 9.3 units: inside lim) */
        for (i = 0; i < npts; i++) {
            int32_t dx = zr - cq[i][0] * (V32_UNIT / V32_PQ), dy = zi - cq[i][1] * (V32_UNIT / V32_PQ);
            int32_t d = (dx >> 2) * (dx >> 2) + (dy >> 2) * (dy >> 2);
            int k = i >> sh;
            if (d < bm[k]) { bm[k] = d; bl[k] = i; }
        }
    }
    best = 0;
    for (i = 1; i < 8; i++) if (bm[i] < bm[best]) best = i;
    if (hard) *hard = bl[best];

    for (s = 0; s < 8; s++) nm[s] = 0x7fffffff;
    for (s = 0; s < 8; s++) {
        int32_t pm = v->pm[s];
        int c0 = (s & 1) << 2;
        for (y = 0; y < 4; y++) {
            int ns = v->next[s][y];
            int32_t m = pm + bm[c0 | y];
            if (m < nm[ns]) { nm[ns] = m; h[ns] = (uint16_t)(bl[c0 | y] << 3 | s); }
        }
    }
    min = nm[0]; best = 0;
    for (s = 1; s < 8; s++) if (nm[s] < min) { min = nm[s]; best = s; }
    for (s = 0; s < 8; s++) {
        int32_t m = nm[s] - min;
        v->pm[s] = m > (1 << 28) ? (1 << 28) : m;
    }
    v->pos = (v->pos + 1) & 31;
    v->n++;
    if (v->n < V32_VDEPTH) return -1;
    s = best;
    for (i = 1; i < V32_VDEPTH; i++) s = v->hist[(v->pos - i) & 31][s] & 7;
    return v->hist[(v->pos - V32_VDEPTH) & 31][s] >> 3;
}

/* The same as v32_vit_search to the bit at rates 1 to 4 (test_hst_fwd
 * fast_paths), faster. There a point's distance is (dx >> 2)^2 + (dy >>
 * 2)^2, dx = z - c V32_UNIT: as V32_UNIT is a multiple of 4, dx >> 2 is
 * (z >> 2) - c V32_UNIT / 4 exactly, so the distance is the plain squared
 * distance from w = z >> 2 to the point at V32_UNIT / 4 a unit, separable
 * in x and y. Each subset is searched there in label order and its first
 * nearest point kept. Here a subset's points lie on one square grid
 * (hst_vgrid_*): on the whole grid the nearest cell is each coordinate's
 * nearest column and row, alone the nearest when neither coordinate is
 * half-way between two; when that cell holds a point it is the subset's
 * only nearest. Otherwise (half-way, or a corner the set lacks) the
 * subset's points are searched as there. The add-compare-select and the
 * trace back are its lines */
#define VG_U (V32_UNIT / 4)
typedef char vg_u_whole[(V32_UNIT % 4 == 0) ? 1 : -1];
typedef char vg_steps[(8 * VG_U == 1 << 10 && 4 * VG_U == 1 << 9) ? 1 : -1];
/* the nearest of n grid lines `st` units apart from o, to a, in w's units;
 * -1 half-way between two */
static int vg_near(int32_t a, int o, int n, int sh)
{
    int32_t d = a - o * VG_U, q, r, half = (int32_t)1 << (sh - 1);
    if (d <= 0) return 0;
    q = d >> sh;
    if (q >= n - 1) return n - 1;
    r = d & ((half << 1) - 1);
    return r < half ? (int)q : r > half ? (int)q + 1 : -1;
}
int v32_vit_step(v32_vit_t *v, int32_t zr, int32_t zi, int *hard)
{
    const int8_t (*c)[2];
    int per, i, k, s, best, g, sh;
    int32_t bm[8], nm[8], lim = 16 * V32_UNIT, min, wr, wi;
    int bl[8];
    uint16_t *h;

    /* the grids are for 7200 to 14400; 4800 and V.32terbo's by the search */
    if (v->rate < 1 || v->rate > 4) return v32_vit_search(v, zr, zi, hard);
    c = v32_constel(v->rate);
    per = 1 << v->rate; g = v->rate - 1;
    sh = hst_vgrid_step[g] == 8 ? 10 : 9;         /* the grid's step in w's units, 2^sh */
    h = v->hist[v->pos];

    if (zr > lim) zr = lim; else if (zr < -lim) zr = -lim;
    if (zi > lim) zi = lim; else if (zi < -lim) zi = -lim;
    wr = zr >> 2; wi = zi >> 2;                   /* (an arithmetic shift, as there) */
    /* nearest point of each subset Y0 Y1 Y2 */
    for (k = 0; k < 8; k++) {
        const int8_t *o = hst_vgrid_org[g][k], *n = hst_vgrid_dim[g][k];
        int ix = vg_near(wr, o[0], n[0], sh), iy = vg_near(wi, o[1], n[1], sh), l = -1;
        int32_t dx, dy;
        if (ix >= 0 && iy >= 0) l = hst_vgrid_idx[g][k][ix * n[1] + iy];
        if (l >= 0) {
            dx = wr - c[l][0] * VG_U; dy = wi - c[l][1] * VG_U;
            bm[k] = dx * dx + dy * dy; bl[k] = l;
        } else {
            int32_t b = 0x7fffffff;
            for (i = k * per, l = 0; i < (k + 1) * per; i++) {
                int32_t d;
                dx = wr - c[i][0] * VG_U; dy = wi - c[i][1] * VG_U;
                d = dx * dx + dy * dy;
                if (d < b) { b = d; l = i; }
            }
            bm[k] = b; bl[k] = l;
        }
    }
    best = 0;
    for (i = 1; i < 8; i++) if (bm[i] < bm[best]) best = i;
    if (hard) *hard = bl[best];

    /* add, compare, select: v32_vit_search's loop over s = 0..7, y = 0..3 in its
     * order, the next state v32_trellis_next(s, y) written out; the first
     * branch into each state (from states 0 and 1) is taken outright, as
     * there (a metric is under 2^29, below its start of 0x7fffffff) */
#define ACS_SET(s, y, ns) (nm[ns] = v->pm[s] + bm[((s) & 1) << 2 | (y)], h[ns] = (uint16_t)(bl[((s) & 1) << 2 | (y)] << 3 | (s)))
#define ACS(s, y, ns) do { int32_t m_ = v->pm[s] + bm[((s) & 1) << 2 | (y)]; \
        if (m_ < nm[ns]) { nm[ns] = m_; h[ns] = (uint16_t)(bl[((s) & 1) << 2 | (y)] << 3 | (s)); } } while (0)
    ACS_SET(0, 0, 0); ACS_SET(0, 1, 3); ACS_SET(0, 2, 2); ACS_SET(0, 3, 1);
    ACS_SET(1, 0, 4); ACS_SET(1, 1, 5); ACS_SET(1, 2, 7); ACS_SET(1, 3, 6);
    ACS(2, 0, 1); ACS(2, 1, 2); ACS(2, 2, 3); ACS(2, 3, 0);
    ACS(3, 0, 7); ACS(3, 1, 6); ACS(3, 2, 4); ACS(3, 3, 5);
    ACS(4, 0, 2); ACS(4, 1, 1); ACS(4, 2, 0); ACS(4, 3, 3);
    ACS(5, 0, 6); ACS(5, 1, 7); ACS(5, 2, 5); ACS(5, 3, 4);
    ACS(6, 0, 3); ACS(6, 1, 0); ACS(6, 2, 1); ACS(6, 3, 2);
    ACS(7, 0, 5); ACS(7, 1, 4); ACS(7, 2, 6); ACS(7, 3, 7);
#undef ACS_SET
#undef ACS
    min = nm[0]; best = 0;
    for (s = 1; s < 8; s++) if (nm[s] < min) { min = nm[s]; best = s; }
    for (s = 0; s < 8; s++) {
        int32_t m = nm[s] - min;
        v->pm[s] = m > (1 << 28) ? (1 << 28) : m;
    }
    v->pos = (v->pos + 1) & 31;
    v->n++;
    if (v->n < V32_VDEPTH) return -1;
    s = best;
    for (i = 1; i < V32_VDEPTH; i++) s = v->hist[(v->pos - i) & 31][s] & 7;
    return v->hist[(v->pos - V32_VDEPTH) & 31][s] >> 3;
}

int v32_decode_bits(int rate, int label, int *yprev)
{
    int n = 2 + rate;
    if (rate == 0) {
        static const int q_of[4] = { 1, 0, 2, 3 };      /* quadrant change 0, +90, +180, +270 */
        int d = (v32_label_abcd[label & 3] - v32_label_abcd[*yprev & 3]) & 3;
        *yprev = label & 3;
        return q_of[d];
    } else {
        int y = (label >> (n - 2)) & 3, p = *yprev;
        int d = (((y >> 1) | ((y & 1) << 1)) - ((p >> 1) | ((p & 1) << 1))) & 3;
        *yprev = y;
        return (((d & 1) << 1) | (d >> 1)) << (n - 2) | (label & ((1 << (n - 2)) - 1));
    }
}
