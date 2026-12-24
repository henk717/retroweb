/* v90d/vfc - the 3429-baud receiver (spec 7.7): modem/qamrx's T/3
 * equaliser with its carrier and timing loops, the S / S-bar detector of
 * V.34 (modem/v34train: V.FC's S and S-bar are V.34's), the 4-point
 * decisions of the start-up, and data mode's decoder at the rate's points:
 * the slicer, a Viterbi decoder on the 32-state trellis, the differential
 * decoder, the inverse shell mapper and the data descrambler. */
#include "vfc_priv.h"
#include "../modem/probe.h"

/* The receiver's frame: a training symbol j^q is (1 + j) QRX_REF j^q (the
 * 4-point grid modem/qamrx trains on), so a data point (x, y) at 14400 is
 * (x + j y) VFC_U (1 + j) QRX_REF / VFC_ONE = (x + j y) (RX_UR + j RX_UI)
 * (spec 7.6; any j^m: the code is 90 degree invariant), at another rate
 * that times its unit's scale (vfc_rate_t). */
#define RX_UR (2 * (VFC_U_RE - VFC_U_IM))       /* 386 */
#define RX_UI (2 * (VFC_U_RE + VFC_U_IM))       /* 1154 */
#define RX_U2 ((int64_t)RX_UR * RX_UR + (int64_t)RX_UI * RX_UI)
typedef char rx_ref_check[QRX_REF == 2 * VFC_ONE ? 1 : -1];
/* z conj(RX_U) / |RX_U|^2 in Q8 lattice units: (z conj(RX_U)) * RX_INV >> 32;
 * at a rate, RX_INV over its scale (r->rx_inv) */
#define RX_INV ((int64_t)((((int64_t)256 << 32) + RX_U2 / 2) / RX_U2))
/* the constellation searched whole for each coset's nearest point (14400's
 * 40, as its receiver has always done; the loops' bound a constant, as
 * then: on ARMv5 the rate's bound costs 2 % of the answerer's data mode);
 * larger ones on the lattice */
#define SEARCH_ALL 40
#define SEARCH_PAIRS (SEARCH_ALL / 8)

/* vfc_priv.h; written out from vfc_trellis_next */
const uint8_t vfc_rx_pred[32][4] = {
    {   0,  51, 151, 164 }, {  16,  35, 135, 180 }, {  19,  32, 132, 183 }, {   3,  48, 148, 167 },
    {  64, 115, 215, 228 }, {  80,  99, 199, 244 }, {  83,  96, 196, 247 }, {  67, 112, 212, 231 },
    {  23,  36, 128, 179 }, {   7,  52, 144, 163 }, {   4,  55, 147, 160 }, {  20,  39, 131, 176 },
    {  87, 100, 192, 243 }, {  71, 116, 208, 227 }, {  68, 119, 211, 224 }, {  84, 103, 195, 240 },
    {  73, 122, 222, 237 }, {  74, 121, 221, 238 }, {  90, 105, 205, 254 }, {  89, 106, 206, 253 },
    {   9,  58, 158, 173 }, {  10,  57, 157, 174 }, {  26,  41, 141, 190 }, {  25,  42, 142, 189 },
    {  94, 109, 201, 250 }, {  93, 110, 202, 249 }, {  77, 126, 218, 233 }, {  78, 125, 217, 234 },
    {  30,  45, 137, 186 }, {  29,  46, 138, 185 }, {  13,  62, 154, 169 }, {  14,  61, 153, 170 },};

void vfc_rx_init(vfc_rx_t *r, const v34_params_t *shell, int far_poly, v34_putbit_fn put, void *user)
{
    unsigned w, sp;
    r->b3200 = 0;
    qamrx_init(&r->q, 3429, 4, 7);             /* 1959.18 Hz = 4 / 7 of the symbol rate */
    sdet_init(&r->sd, 3429, 4, 7);
    r->shell = shell; r->put = put; r->user = user;
    v34_scr_init(&r->scr, far_poly);
    r->far_poly = (uint8_t)far_poly;
    for (w = 0; w < 32; w++)
        for (sp = 0; sp < 4; sp++) r->nxt[w][sp] = (uint8_t)vfc_trellis_next(w, sp & 1u, sp >> 1);
    r->sync_at = 0;
    vfc_rx_data_begin(r, VFC_R14400);
}

void vfc_rx_3200(vfc_rx_t *r)
{
    r->b3200 = 1;
    qamrx_init(&r->q, 3200, 3, 5);
    sdet_init(&r->sd, 3200, 3, 5);
}

void vfc_rx_sync(vfc_rx_t *r, int sym_q1)
{
    /* sym_q1 / 2 symbols after the boundary at 7/3 or 5/2 samples per symbol; the
     * detector fired SDET_DELAY + 1 samples after it reached the input */
    int32_t d = (r->b3200 ? sym_q1 * 320 : (int32_t)(((int64_t)sym_q1 * 7 * 256) / 6)) - (SDET_DELAY(&r->sd) + 1) * 256;
    qamrx_sync(&r->q, d);
}

/* (1 + j) QRX_REF j^q */
static void ref4(unsigned q, int32_t *dr, int32_t *di)
{
    static const int8_t s[4][2] = { { 1, 1 }, { -1, 1 }, { -1, -1 }, { 1, -1 } };
    *dr = s[q & 3u][0] * QRX_REF; *di = s[q & 3u][1] * QRX_REF;
}

void vfc_rx_known(vfc_rx_t *r, unsigned q, int flags, int mu_shift)
{
    int32_t dr, di;
    ref4(q, &dr, &di);
    qamrx_update(&r->q, dr, di, flags | QRX_TWIDE, mu_shift);     /* (0.9.0) QRX_TWIDE: a Rockwell's clock */
}

int vfc_clock_ppm(const qamrx_t *q)
{
    /* t_integ is added to the instants once a symbol, of 3 steps: |t_integ|
     * <= 2^17 and 10^6 * 2^17 < 2^47 */
    int64_t num = (int64_t)q->t_integ * 1000000, den = (int64_t)3 * q->step;
    return (int)(num >= 0 ? (num + den / 2) / den : -((-num + den / 2) / den));
}

unsigned vfc_rx_dec4(vfc_rx_t *r, int flags, int mu_shift)
{
    unsigned q = r->q.zr >= 0 ? (r->q.zi >= 0 ? 0u : 3u) : (r->q.zi >= 0 ? 1u : 2u);
    vfc_rx_known(r, q, flags, mu_shift);
    return q;
}

void vfc_rx_data_begin(vfc_rx_t *r, const vfc_rate_t *rate)
{
    unsigned i;
    r->rate = rate;
    r->rx_inv = RX_INV * 32768 / rate->scale;
    for (i = 0; i < 32; i++) r->pm[i] = 0;     /* the far encoder's start state: any */
    r->head = 0; r->nin = 0;
    r->v = 0; r->have_v = 0; r->f5 = 0; r->pos = 0;
    r->wh = 0; r->wn = 0; r->viol = 0;
    r->err_avg = 0; r->sig_avg = 0; r->err_m = -1;
    r->frames = 0; r->shell_bad = 0; r->bits = 0;
    r->mute = 2 + 23;
    vfc_tdem_init(&r->cd, r->far_poly, 0);
    r->cd_n = 0; r->cd_left = 0; r->cd_x = 0; r->cd_y = 0; r->cd_win = 0;
    r->pat_x = 0; r->pat_y = 0; r->pat_run = 0;
}

unsigned vfc_rx_pattern(vfc_rx_t *r)
{
    /* z / 64: the ring (QRX_REF, QRX_REF) at (64, 64); held to 2^14 a side
     * (48 dB over the ring), so the products below fit 32 bits */
    int32_t x = r->q.zr / 64, y = r->q.zi / 64, pr, pi;
    if (x > 16383) x = 16383;
    if (x < -16383) x = -16383;
    if (y > 16383) y = 16383;
    if (y < -16383) y = -16383;
    pr = x * r->pat_x + y * r->pat_y;
    pi = y * r->pat_x - x * r->pat_y;
    r->pat_x = x; r->pat_y = y;
    /* 9 dB under the ring: 2 * 64^2 / 8; the step within atan(1/2) of 0 */
    if (vfc_rx_pattern_level(r) && pr > 0 && 2 * (pi < 0 ? -pi : pi) <= pr) {
        if (r->pat_run < UINT16_MAX) r->pat_run++;
    } else r->pat_run = 0;
    return r->pat_run;
}

/* one line bit through the descrambler to the user: ones, the idle line,
 * until the descrambler's output can be trusted */
static void out(vfc_rx_t *r, unsigned bit)
{
    int b = v34_descramble(&r->scr, (int)bit);
    if (r->mute) { r->mute--; b = 1; }
    r->put(r->user, b);
}

/* each coset's nearest point of the rate to (X, Y) (Q8 lattice units): its
 * distance (Q8 units^2 >> 8, the Viterbi's branch metric) and label, pair
 * << 3 | coset. Searched whole (SEARCH_ALL; each difference held to 16
 * units: the old 40-point receiver's metric), or on the lattice: a coset's
 * points are (x0 + 4 a, y0 + 4 b), x0 = 1 or 3 (r), y0 = 1 or 3 (s), a + b
 * of p's parity (spec 7.4's labels), so its nearest is each way's nearest,
 * the worse of the two moved one step when the parity is wrong; that point
 * outside the rate's set, the nearest of the coset's points it holds */
static void metrics(const vfc_rx_t *r, int32_t X, int32_t Y, uint32_t bm[8], uint16_t bl[8])
{
    const vfc_rate_t *rt = r->rate;
    unsigned c, n;
    if (rt->npairs == SEARCH_PAIRS) {
        for (c = 0; c < 8; c++) { bm[c] = UINT32_MAX; bl[c] = 0; }
        for (n = 0; n < SEARCH_PAIRS; n++)
            for (c = 0; c < 8; c++) {
                /* the differences 64-bit until held: X near the ends of int32
                 * overflowed the subtraction */
                int64_t ex = (int64_t)X - vfc_pts[n][c][0] * 256, ey = (int64_t)Y - vfc_pts[n][c][1] * 256;
                int32_t dx = (int32_t)(ex > 4096 ? 4096 : ex < -4096 ? -4096 : ex);
                int32_t dy = (int32_t)(ey > 4096 ? 4096 : ey < -4096 ? -4096 : ey);
                uint32_t d = (uint32_t)(dx * dx + dy * dy) >> 8;
                if (d < bm[c]) { bm[c] = d; bl[c] = (uint16_t)(n << 3 | c); }
            }
        return;
    }
    {
        /* far outside, as far as 16 units past the edge: the squares
         * below stay under 2^31 */
        int32_t lim = rt->lim, cap = (lim + 16) * 256;
        if (X > cap) X = cap;
        if (X < -cap) X = -cap;
        if (Y > cap) Y = cap;
        if (Y < -cap) Y = -cap;
        for (c = 0; c < 8; c++) {
            int32_t x0 = (c & 1u) ? 3 : 1, y0 = (c & 2u) ? 3 : 1, u = X - x0 * 256, w = Y - y0 * 256;
            int32_t a = (u + 512) >> 10, b = (w + 512) >> 10, ea = u - a * 1024, eb = w - b * 1024;
            int32_t px, py, dx, dy;
            if ((unsigned)((a + b) & 1) != (c >> 2)) {
                if ((ea < 0 ? -ea : ea) >= (eb < 0 ? -eb : eb)) a += ea >= 0 ? 1 : -1;
                else b += eb >= 0 ? 1 : -1;
            }
            px = x0 + 4 * a; py = y0 + 4 * b;
            if (px >= -lim && px <= lim && py >= -lim && py <= lim
                && (n = vfc_pair_grid[(px + VFC_LIM) / 2][(py + VFC_LIM) / 2]) < rt->npairs) {
                dx = X - px * 256; dy = Y - py * 256;
                bm[c] = (uint32_t)(dx * dx + dy * dy) >> 8; bl[c] = (uint16_t)(n << 3 | c);
                continue;
            }
            bm[c] = UINT32_MAX; bl[c] = 0;
            for (n = 0; n < rt->npairs; n++) {
                uint32_t d;
                dx = X - vfc_pts[n][c][0] * 256; dy = Y - vfc_pts[n][c][1] * 256;
                d = (uint32_t)(dx * dx + dy * dy) >> 8;
                if (d < bm[c]) { bm[c] = d; bl[c] = (uint16_t)(n << 3 | c); }
            }
        }
    }
}

/* the nearest point of the rate to (X, Y): its label. The cell's own (the
 * odd values nearest, within the rate's square) when the rate has it; else
 * the nearest of all (SEARCH_ALL: the old 40-point receiver's search) or of
 * the cosets' nearest (bm, bl) */
static unsigned nearest(const vfc_rx_t *r, int32_t X, int32_t Y, const uint32_t *bm, const uint16_t *bl)
{
    const vfc_rate_t *rt = r->rate;
    int32_t x = X >> 8, y = Y >> 8, lim = rt->lim;
    unsigned v, n, c, best = 0;
    x = (x & ~1) + 1; y = (y & ~1) + 1;
    if (x > lim) x = lim;
    if (x < -lim) x = -lim;
    if (y > lim) y = lim;
    if (y < -lim) y = -lim;
    v = vfc_pair_grid[(x + VFC_LIM) / 2][(y + VFC_LIM) / 2];
    if (v < rt->npairs) return v << 3 | vfc_coset_of(x, y);
    if (rt->npairs == SEARCH_PAIRS) {
        /* a corner cell outside the set: the nearest of the points around it.
         * X and Y are not held to anything here (a diverged equaliser, a line
         * hit), so the distances are 64-bit: in 32 the squares overflowed */
        uint64_t bd = UINT64_MAX;
        for (n = 0; n < SEARCH_PAIRS; n++)
            for (c = 0; c < 8; c++) {
                int64_t dx = (int64_t)X - vfc_pts[n][c][0] * 256, dy = (int64_t)Y - vfc_pts[n][c][1] * 256;
                uint64_t d = (uint64_t)(dx * dx) + (uint64_t)(dy * dy);
                if (d < bd) { bd = d; best = n << 3 | c; }
            }
        return best;
    }
    for (c = 1; c < 8; c++) if (bm[c] < bm[best]) best = c;
    return bl[best];
}

/* one decided point into the back end: V's difference gives the two
 * trellis bits; the pair its ring and Q bits; a frame's rings the shell
 * bits; all through the descrambler in the order of spec 7.1 */
static void decided(vfc_rx_t *r, unsigned lab)
{
    unsigned v = vfc_coset_v(lab & 7u), d = r->have_v ? (v - r->v) & 3u : 0u;
    r->v = (uint8_t)v; r->have_v = 1;
    r->pair[r->pos] = (uint8_t)(lab >> 3);
    r->lohi[r->pos] = (uint8_t)d;
    if (++r->pos < VFC_FRAME) return;
    {
        const vfc_rate_t *rt = r->rate;
        unsigned k = vfc_frame_k(rt, r->f5), i, j, sh = 0;
        uint8_t ring[VFC_FRAME];
        uint32_t r0;
        for (i = 0; i < VFC_FRAME; i++) ring[i] = (uint8_t)(r->pair[i] >> rt->q);
        r0 = v34_shell_unmap(r->shell, ring);
        if (r0 >> k) r->shell_bad++;
        for (i = 0; i < VFC_FRAME; i++) {
            out(r, r->lohi[i] & 1u);
            out(r, r->lohi[i] >> 1u);
            for (j = 0; j < rt->q; j++) out(r, (r->pair[i] >> j) & 1u);
            for (j = vfc_shell_bits(rt, i, k); j > 0; j--, sh++) out(r, (r0 >> sh) & 1u);
        }
        r->bits += 16u + 8u * rt->q + k;
        r->frames++;
        r->f5 = (uint8_t)(r->f5 == 4 ? 0 : r->f5 + 1);
        r->pos = 0;
    }
}

/* one point into the decoder; returns the hard decision's label (the
 * loops' tentative decision) */
static unsigned put(vfc_rx_t *r, int32_t X, int32_t Y)
{
    uint32_t bm[8], nm[32], best_m = UINT32_MAX;
    uint16_t *bl = r->vbl[r->head];
    uint8_t *prev = r->vprev[r->head], *lab = r->vcc[r->head];
    unsigned w, sp, best = 0, h;
    metrics(r, X, Y, bm, bl);
    h = nearest(r, X, Y, bm, bl);
    /* the lock check: the hard decision against the trellis rule */
    {
        /* the state is driven by the observed Y0 (it is the register w1
         * holds), so it follows the received sequence within five symbols
         * whatever it started from */
        unsigned hc = h & 7u, hs = (hc >> 1) & 1u, hp = hc >> 2, hy = (hc ^ (hc >> 1)) & 1u;
        if (r->wn < VFC_LOCK_SYMS) r->wn++;
        else if (hy != (r->wh & 1u)) {
            r->viol++;
            /* the cleardown's watch (vfc_rx_data), armed afresh when idle */
            if (!r->cd_left) r->cd_n = 0;
            r->cd_left = VFC_CD_SYMS;
        }
        r->wh = r->nxt[(r->wh & ~1u) | hy][hs | hp << 1];
    }
    /* add, compare, select, gathered: for each state its four predecessors
     * (vfc_rx_pred, in the order w, then s | p << 1, ascending), the first
     * of the smallest kept, and the best state the first of the smallest:
     * as the branches scattered from each state in that order chose */
    for (w = 0; w < 32; w++) {
        const uint8_t *pw = vfc_rx_pred[w];
        uint32_t m = r->pm[pw[0] >> 3] + bm[pw[0] & 7u];
        unsigned k = 0;
        for (sp = 1; sp < 4; sp++) {
            uint32_t m2 = r->pm[pw[sp] >> 3] + bm[pw[sp] & 7u];
            if (m2 < m) { m = m2; k = sp; }
        }
        nm[w] = m; prev[w] = (uint8_t)(pw[k] >> 3); lab[w] = (uint8_t)(pw[k] & 7u);
        if (m < best_m) { best_m = m; best = w; }
    }
    for (w = 0; w < 32; w++) r->pm[w] = nm[w] - best_m;    /* every state is reached */
    {
        int32_t e = (int32_t)(best_m > 0x7FFFFF ? 0x7FFFFF : best_m);
        r->err_avg += (e - r->err_avg) / 64;
        r->err_m = r->err_m < 0 ? e * 16 : r->err_m + (e * 16 - r->err_m) / 1024;
    }
    {
        int32_t xs = X > 16384 ? 16384 : X < -16384 ? -16384 : X, ys = Y > 16384 ? 16384 : Y < -16384 ? -16384 : Y;
        r->sig_avg += ((xs * xs + ys * ys) >> 8) / 64 - r->sig_avg / 64;
    }
    /* trace back to the oldest step held and decide it */
    if (r->nin < VFC_VIT_DEPTH) r->nin++;
    if (r->nin == VFC_VIT_DEPTH) {
        unsigned i, slot = r->head, st = best;
        for (i = 0; i < VFC_VIT_DEPTH - 1; i++) {
            st = r->vprev[slot][st];
            slot = slot == 0 ? VFC_VIT_DEPTH - 1 : slot - 1;
        }
        decided(r, r->vbl[slot][r->vcc[slot][st]]);
    }
    r->head = (uint8_t)(r->head + 1 == VFC_VIT_DEPTH ? 0 : r->head + 1);
    return h;
}

void vfc_rx_put_point(vfc_rx_t *r, int32_t X, int32_t Y) { (void)put(r, X, Y); }

/* The far modem's cleardown (vfc_rx_data). A violation (vfc_rx_put_point)
 * arms the watch for VFC_CD_SYMS symbols (data mode breaks none in lock; the cleardown's
 * 4-point symbols some 30 in every 68 a Courier's). Each symbol's phase
 * step from the last, the nearest quarter turn, whatever the loops make of
 * the 4 points, goes through the training's differential decoder and the
 * far start-up descrambler; the last VFC_CD_REPS * 16 bits compared at
 * either bit alignment. Freshly armed, the first step and the 23 bits the
 * descrambler needs are not yet right */
#define CD_BITS (16 * VFC_CD_REPS)
#define CD_MIN  (2 + 23 + CD_BITS + 1)
static int cleardown_heard(vfc_rx_t *r, int32_t X, int32_t Y)
{
    const uint64_t want = (uint64_t)VFC_RATE_NONE * 0x000100010001ull, mask = (1ull << CD_BITS) - 1u;
    int64_t pr, pi, apr, api;
    unsigned k, b;
    r->cd_left--;
    pr = (int64_t)X * r->cd_x + (int64_t)Y * r->cd_y;
    pi = (int64_t)Y * r->cd_x - (int64_t)X * r->cd_y;
    r->cd_x = X; r->cd_y = Y;
    apr = pr < 0 ? -pr : pr; api = pi < 0 ? -pi : pi;
    k = apr >= api ? (pr >= 0 ? 0u : 2u) : (pi >= 0 ? 1u : 3u);
    b = vfc_tdem_put(&r->cd, (r->cd.q + k) & 3u);
    r->cd_win = r->cd_win >> 2 | (uint64_t)(b & 1u) << 62 | (uint64_t)(b >> 1) << 63;
    if (r->cd_n < CD_MIN) { r->cd_n = (uint8_t)(r->cd_n + 2); return 0; }
    return (r->cd_win >> (64 - CD_BITS)) == want || ((r->cd_win >> (63 - CD_BITS)) & mask) == want;
}

int vfc_rx_data(vfc_rx_t *r, int flags, int mu_shift)
{
    int32_t zr = r->q.zr, zi = r->q.zi, X, Y, dr, di, sc = r->rate->scale;
    int64_t a = (int64_t)zr * RX_UR + (int64_t)zi * RX_UI, b = (int64_t)zi * RX_UR - (int64_t)zr * RX_UI;
    unsigned h;
    int x, y;
    /* (a rate's inverse, up to 4.2 times 14400's, on a halved product:
     * any int32 z stays inside 64 bits; 14400's as it always was, with
     * constant shifts) */
    if (sc == 32768) { X = (int32_t)((a * r->rx_inv) >> 32); Y = (int32_t)((b * r->rx_inv) >> 32); }
    else { X = (int32_t)(((a >> 1) * r->rx_inv) >> 31); Y = (int32_t)(((b >> 1) * r->rx_inv) >> 31); }
    h = put(r, X, Y);
    /* the equaliser and the loops from the tentative decision (the
     * decoder above does not read them). Over 14400 the taps' centroid
     * glides (QRX_GLIDE, as V.34's data mode): its step every 1024
     * symbols put a burst of errors in the denser points (28800 on a
     * clean line: some 20 hard decisions off the trellis a step) */
    x = vfc_pts[h >> 3][h & 7u][0]; y = vfc_pts[h >> 3][h & 7u][1];
    dr = x * RX_UR - y * RX_UI; di = x * RX_UI + y * RX_UR;
    if (sc != 32768) { dr = (dr * sc) >> 15; di = (di * sc) >> 15; flags |= QRX_GLIDE; }
    qamrx_update(&r->q, dr, di, flags | QRX_DENSE | QRX_TWIDE, mu_shift);
    return r->cd_left && cleardown_heard(r, X, Y);
}

void vfc_rx_flush(vfc_rx_t *r)
{
    /* the decisions still held, oldest first, along the best path */
    uint16_t path[VFC_VIT_DEPTH];
    unsigned i, n = r->nin < VFC_VIT_DEPTH ? r->nin : VFC_VIT_DEPTH - 1, best = 0, slot, st;
    uint32_t bm = UINT32_MAX;
    if (n == 0) return;
    for (i = 0; i < 32; i++) if (r->pm[i] < bm) { bm = r->pm[i]; best = i; }
    slot = r->head == 0 ? VFC_VIT_DEPTH - 1 : r->head - 1u; st = best;
    for (i = 0; i < n; i++) {
        path[n - 1 - i] = r->vbl[slot][r->vcc[slot][st]];
        st = r->vprev[slot][st];
        slot = slot == 0 ? VFC_VIT_DEPTH - 1 : slot - 1;
    }
    for (i = 0; i < n; i++) decided(r, path[i]);
    r->nin = 0;
}

int vfc_rx_snr_db10(const vfc_rx_t *r) { return probe_db10(65536, r->q.mse > 0 ? r->q.mse : 1); }

int vfc_rx_data_snr_db10(const vfc_rx_t *r)
{
    return probe_db10(r->sig_avg > 0 ? r->sig_avg : 1, r->err_avg > 0 ? r->err_avg : 1);
}

int vfc_rx_mean_snr_db10(const vfc_rx_t *r)
{
    return probe_db10((int64_t)(r->sig_avg > 0 ? r->sig_avg : 1) * 16, r->err_m > 0 ? r->err_m : 1);
}
