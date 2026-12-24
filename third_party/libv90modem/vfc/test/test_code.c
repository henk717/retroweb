/* v90d/vfc: the data mode's codes against the spec (vfc_impl_spec.md 7.1 to
 * 7.5) and its test vectors (vfc_tv14400.txt parts A and B, and the 6840
 * points of vfc_p9, vfc_data14400_p9.txt), bit for bit; the rates over
 * 14400 (README.md, "Rates") against their rules and against a Courier's
 * own data at each (vfc_data16800.txt ... vfc_data28800.txt: 800 points
 * each), through the encoder and back through the receiver's decoder. */
#include "test.h"
#include "tv.h"
#include "vfc_priv.h"
#include <math.h>

/* spec 7.4 read again, the slow way: the ring's two first-quadrant points
 * and their rotations; floor division and a non-negative mod */
static int fl4(int v) { int q = v / 4; return (v % 4 != 0 && v < 0) ? q - 1 : q; }
static int md4(int v) { return ((v % 4) + 4) % 4; }
static unsigned spec_coset(int x, int y)
{
    return (unsigned)((md4(x) == 3) | (md4(y) == 3) << 1 | ((fl4(x) + fl4(y)) & 1) << 2);
}
static const int reps[5][2][2] = { { { 1, 1 }, { 3, 1 } }, { { 1, 3 }, { 3, 3 } }, { { 5, 1 }, { 5, 3 } },
                                   { { 1, 5 }, { 3, 5 } }, { { 1, 7 }, { 3, 7 } } };

static void test_constellation(void)
{
    int ring, i, rot, x, y, seen[8], n40 = 0;
    printf("constellation, cosets\n");
    for (ring = 0; ring < 5; ring++) {
        memset(seen, 0, sizeof seen);
        for (i = 0; i < 2; i++) {
            x = reps[ring][i][0]; y = reps[ring][i][1];
            for (rot = 0; rot < 4; rot++) {
                unsigned c = spec_coset(x, y);
                vfc_pt_t p = vfc_point((unsigned)ring, c);
                int t;
                seen[c]++;
                CHECK_EQ_I(vfc_coset(x, y), c);
                CHECK(p.x == x && p.y == y);
                CHECK_EQ_I(vfc_pair(x, y), ring);
                t = x; x = -y; y = t;
            }
        }
        for (i = 0; i < 8; i++) CHECK_EQ_I(seen[i], 1);    /* one point of each coset a ring */
    }
    for (x = -7; x <= 7; x += 2)
        for (y = -7; y <= 7; y += 2) {
            int n = vfc_pair(x, y);
            n40 += n >= 0 && n < 5;
            CHECK_EQ_I(vfc_coset(x, y), spec_coset(x, y));
        }
    CHECK_EQ_I(n40, 40);
    CHECK(vfc_pair(7, 1) >= 5);         /* spec 7.4: no (7, 1) at 14400 */
    CHECK(vfc_pair(5, 5) >= 5);
    CHECK_EQ_I(vfc_pair(2, 1), -1);
}

/* the rates (vfc.h vfc_rate_t; README.md, "Rates"): each one's frame from
 * its bit/s (B = bps 7 / 600 bits a superframe of 5 frames, 40 symbols:
 * 16 trellis bits a frame, 8 q Q bits, K = kmax or kmax - 1 shell bits), M
 * the fewest rings with M^8 >= 2^kmax, its pairs' points; every pair's
 * eight points one of each coset, two first-quadrant points and their
 * rotations, no point in two pairs */
static void test_rates(void)
{
    static uint8_t used[2 * VFC_LIM + 1][2 * VFC_LIM + 1];
    unsigned i, n, c, f;
    printf("rates: frames, rings, pairs\n");
    for (i = 0; i < VFC_NRATES; i++) {
        const vfc_rate_t *r = &vfc_rates[i];
        unsigned b = 0, m8 = 1, lim = 0, k;
        CHECK_EQ_I(r->bps, 14400 + 2400 * i);
        CHECK(vfc_rate_of_bps(r->bps) == r);
        for (f = 0; f < 5; f++) {
            k = vfc_frame_k(r, f);
            CHECK(k == r->kmax || k == r->kmax - 1u);
            b += 16u + 8u * r->q + k;
            /* the shell bits spread over the symbols: K in all */
            {
                unsigned j, t = 0;
                for (j = 0; j < 8; j++) t += vfc_shell_bits(r, j, k);
                CHECK_EQ_I(t, k);
            }
        }
        CHECK_EQ_I(b * 600u, (unsigned)r->bps * 7u);
        for (k = 0; k < 8; k++) m8 *= r->m;
        CHECK(m8 >= 1u << r->kmax);
        m8 = 1;
        for (k = 0; k < 8; k++) m8 *= r->m - 1u;
        CHECK(m8 < 1u << r->kmax);
        CHECK_EQ_I(r->npairs, r->m << r->q);
        for (n = 0; n < r->npairs; n++)
            for (c = 0; c < 8; c++) {
                int x = vfc_pts[n][c][0], y = vfc_pts[n][c][1];
                if ((unsigned)abs(x) > lim) lim = (unsigned)abs(x);
                if ((unsigned)abs(y) > lim) lim = (unsigned)abs(y);
            }
        CHECK_EQ_I(lim, r->lim);
        CHECK_EQ_I(r->bit, (i == 0 ? 1u << 6 : i < 4 ? 1u << (7 + i) : 1u << (8 + i)));
        CHECK_EQ_I(vfc_e_of(r) & ~r->bit, 0x000Au);
        CHECK_EQ_I(vfc_rate_e_bps(vfc_e_of(r)), r->bps);
        CHECK(vfc_rate_ok(vfc_r_of(r->bit)));
        /* the unit: the scale on 14400's, VFC_U's angle */
        CHECK(abs(r->u_re - (VFC_U_RE * 16 * r->scale + 16384) / 32768) <= 1);
        CHECK(abs(r->u_im - (VFC_U_IM * 16 * r->scale + 16384) / 32768) <= 1);
    }
    CHECK(vfc_rate_of_bps(12000) == NULL);
    CHECK(vfc_rate_best(VFC_RATE_ALL) == &vfc_rates[VFC_NRATES - 1]);
    CHECK(vfc_rate_best(0x0340u) == &vfc_rates[2]);
    CHECK(vfc_rate_best(0x8885u) == NULL);
    CHECK_EQ_I(vfc_r_of(VFC_RATE_BITS), VFC_RATE_ALL);
    memset(used, 0, sizeof used);
    for (n = 0; n < VFC_NPAIRS; n++) {
        int seen[8] = { 0 }, q1 = 0;
        for (c = 0; c < 8; c++) {
            int x = vfc_pts[n][c][0], y = vfc_pts[n][c][1], rot, x2, y2, t, found = 0;
            CHECK((x & 1) && (y & 1));
            CHECK_EQ_I(vfc_coset(x, y), c);
            CHECK_EQ_I(vfc_pair(x, y), (int)n);
            seen[c]++;
            q1 += x > 0 && y > 0;
            CHECK(!used[x + VFC_LIM][y + VFC_LIM]);
            used[x + VFC_LIM][y + VFC_LIM] = (uint8_t)(n + 1u);
            /* its rotations are the pair's too */
            x2 = x; y2 = y;
            for (rot = 0; rot < 4; rot++) {
                unsigned d;
                for (d = 0; d < 8; d++) found += vfc_pts[n][d][0] == x2 && vfc_pts[n][d][1] == y2;
                t = x2; x2 = -y2; y2 = t;
            }
            CHECK_EQ_I(found, 4);
        }
        CHECK_EQ_I(q1, 2);
        for (c = 0; c < 8; c++) CHECK_EQ_I(seen[c], 1);
    }
}

/* every rate's mean power: 14400's, the units scaled (vfc_rate_t.scale):
 * random data through the encoder, 40,000 symbols */
static int rnd_bit(void *u) { uint32_t *s = u; *s = *s * 1103515245u + 12345u; return (int)((*s >> 16) & 1u); }
static void test_power(void)
{
    unsigned i, n;
    double e0 = 0;
    printf("rates: the mean power, scaled\n");
    for (i = 0; i < VFC_NRATES; i++) {
        static v34_params_t sh;
        static vfc_enc_t e;
        uint32_t seed = 12345u + i;
        double acc = 0, p;
        vfc_shell_init(&sh, &vfc_rates[i]);
        vfc_enc_init(&e, &sh, &vfc_rates[i], V34_GPC, rnd_bit, &seed);
        for (n = 0; n < 40000; n++) {
            vfc_pt_t q = vfc_enc_symbol(&e);
            acc += (double)q.x * q.x + (double)q.y * q.y;
        }
        p = acc / 40000 * ((double)vfc_rates[i].scale / 32768) * ((double)vfc_rates[i].scale / 32768);
        if (i == 0) e0 = p;
        printf("  %5u: %.3f units^2 (%.3f scaled)\n", vfc_rates[i].bps, acc / 40000, p);
        CHECK(fabs(p / e0 - 1) < 0.02);
    }
}

/* a Courier's data at each rate (test/data/vfc_dataN.txt): the encoder on
 * all ones from the state given (its scrambler GPC: the caller's) makes
 * every point; the decoder makes the ones again */
static uint32_t ones_n, bits_n;
static void put_count(void *u, int b) { (void)u; bits_n++; ones_n += b == 1; }
static void test_courier(void)
{
    unsigned i;
    printf("rates: a Courier's data at each (800 points)\n");
    for (i = 1; i < VFC_NRATES; i++) {
        static vfc_pt_t want[1000];
        static v34_params_t sh;
        static vfc_enc_t e;
        static vfc_rx_t rx;
        char name[64], line[256];
        unsigned rate = 0, v = 0, w = 0, n = 0, j, diff = 0;
        unsigned long sr = 0;
        uint8_t one = 1;
        tv_src_t src;
        FILE *f;
        int nw;
        snprintf(name, sizeof name, "vfc_data%u.txt", vfc_rates[i].bps);
        f = tv_open(name);
        while (tv_line(f, line, sizeof line))
            if (sscanf(line, "rate %u sr %lx v %u w %u n %u", &rate, &sr, &v, &w, &n) == 5) break;
        fclose(f);
        CHECK_EQ_I(rate, vfc_rates[i].bps);
        nw = tv_points(name, want, 1000);
        CHECK_EQ_I(nw, (int)n);
        vfc_shell_init(&sh, &vfc_rates[i]);
        src.b = &one; src.n = 0; src.i = 0;     /* ones throughout (tv_get past the end) */
        vfc_enc_init(&e, &sh, &vfc_rates[i], V34_GPC, tv_get, &src);
        e.scr.sr = (uint32_t)sr; e.v = (uint8_t)v; e.w = (uint8_t)w;
        for (j = 0; j < (unsigned)nw; j++) {
            vfc_pt_t p = vfc_enc_symbol(&e);
            diff += p.x != want[j].x || p.y != want[j].y;
        }
        CHECK_EQ_I(diff, 0);
        /* the decoder from any state, on the points exactly */
        vfc_rx_init(&rx, &sh, V34_GPC, put_count, NULL);
        vfc_rx_data_begin(&rx, &vfc_rates[i]);
        ones_n = bits_n = 0;
        for (j = 0; j < (unsigned)nw; j++) vfc_rx_put_point(&rx, want[j].x * 256, want[j].y * 256);
        vfc_rx_flush(&rx);
        printf("  %5u: %u points the same, %u bits decoded, %u ones, %u frames, %u not codewords, %u violations\n",
               vfc_rates[i].bps, (unsigned)nw - diff, (unsigned)bits_n, (unsigned)ones_n, (unsigned)rx.frames,
               (unsigned)rx.shell_bad, (unsigned)rx.viol);
        CHECK_EQ_I(rx.frames, (unsigned)nw / 8u);
        CHECK_EQ_I(bits_n, (unsigned)vfc_rates[i].bps * 7u / 600u * ((unsigned)nw / 40u));
        CHECK_EQ_I(ones_n, bits_n);
        CHECK_EQ_I(rx.shell_bad, 0);
        CHECK_EQ_I(rx.viol, 0);
    }
}

/* spec 7.5's rule against the observer form, over random labels */
static void test_trellis(void)
{
    unsigned hs[8] = { 0 }, hp[8] = { 0 }, hy[8] = { 0 }, w = 0, n, lfsr = 0xACE1u, bad = 0;
    printf("trellis: the observer form is the spec's rule\n");
    for (n = 0; n < 100000; n++) {
        unsigned y0 = hs[1] ^ hs[2] ^ hp[2] ^ hy[3] ^ hp[4] ^ hy[5] ^ (hy[1] & hy[2]), s, p, i;
        bad += (w & 1u) != y0;
        lfsr = (lfsr >> 1) ^ (-(lfsr & 1u) & 0xB400u);
        s = lfsr & 1u; p = (lfsr >> 1) & 1u;
        w = vfc_trellis_next(w, s, p);
        for (i = 7; i > 1; i--) { hs[i] = hs[i - 1]; hp[i] = hp[i - 1]; hy[i] = hy[i - 1]; }
        hs[1] = s; hp[1] = p; hy[1] = y0;
    }
    CHECK_EQ_I(bad, 0);
}

/* part A: R0 -> rings, and back */
static void test_shell(const v34_params_t *sh)
{
    FILE *f = tv_open("vfc_tv14400.txt");
    char line[1024];
    int n = 0;
    printf("shell mapper, part A\n");
    while (tv_line(f, line, sizeof line)) {
        unsigned k, m[8], i;
        unsigned long r0;
        uint8_t ring[8];
        if (sscanf(line, "K=%u R0=%lu -> %u %u %u %u %u %u %u %u", &k, &r0, &m[0], &m[1], &m[2], &m[3], &m[4], &m[5], &m[6], &m[7]) != 10) continue;
        CHECK(r0 < (1ul << k));
        v34_shell_map(sh, (uint32_t)r0, ring);
        for (i = 0; i < 8; i++) CHECK_EQ_I(ring[i], m[i]);
        CHECK_EQ_I(v34_shell_unmap(sh, ring), r0);
        n++;
    }
    fclose(f);
    CHECK_EQ_I(n, 24);
    CHECK_EQ_I(sh->z8[33], 390625u);    /* 5^8 ring octets: the codewords R0 < z8[33] */
}

/* part B: the transmitter on 336 bits from the all-zero state */
static uint8_t b1[400], b2[400];
static int scr_n;
static v34_scr_t *scr_seen;
static int get_b1(void *u)
{
    tv_src_t *s = u;
    /* the bit before this one has been scrambled: check it (part B2) */
    if (s->i > 0 && s->i <= 336) CHECK_EQ_I((scr_seen->sr & 1u), b2[s->i - 1]);
    scr_n++;
    return tv_get(u);
}

static void test_enc_partb(const v34_params_t *sh)
{
    FILE *f = tv_open("vfc_tv14400.txt");
    char line[1024];
    vfc_enc_t e;
    tv_src_t src;
    int n1 = tv_bits("B1", b1, 400), n2 = tv_bits("B2", b2, 400), nsym = 0;
    unsigned prev_v = 0;
    printf("encoder, part B (80 symbols)\n");
    CHECK_EQ_I(n1, 336); CHECK_EQ_I(n2, 336);
    src.b = b1; src.n = n1; src.i = 0; scr_n = 0;
    vfc_enc_init(&e, sh, VFC_R14400, V34_GPA, get_b1, &src);
    scr_seen = &e.scr;
    while (tv_line(f, line, sizeof line)) {
        int sym, fr, i, v, y0, r, s, p, ring, x, y;
        char lohi[3];
        vfc_pt_t pt;
        unsigned c;
        if (sscanf(line, " %d %d %d %2s V=%d Y0=%d r=%d s=%d p=%d ring %d (%d, %d)", &sym, &fr, &i, lohi, &v, &y0, &r, &s, &p, &ring, &x, &y) != 12) continue;
        CHECK_EQ_I(sym, nsym);
        pt = vfc_enc_symbol(&e);
        CHECK(pt.x == x && pt.y == y);
        c = vfc_coset(pt.x, pt.y);
        CHECK_EQ_I(vfc_coset_v(c), v);
        CHECK_EQ_I(c & 1u, r); CHECK_EQ_I((c >> 1) & 1u, s); CHECK_EQ_I(c >> 2, p);
        CHECK_EQ_I(r ^ s, y0);
        CHECK_EQ_I(vfc_pair(pt.x, pt.y), ring);
        /* lo hi: the V step (spec 7.5 step 1) */
        CHECK_EQ_I((unsigned)(v - (int)prev_v) & 3u, (unsigned)((lohi[0] - '0') + 2 * (lohi[1] - '0')));
        prev_v = (unsigned)v;
        nsym++;
    }
    fclose(f);
    CHECK_EQ_I(nsym, 80);
    CHECK_EQ_I(scr_n, 336);
    CHECK_EQ_I(e.scr.sr & 1u, b2[335]);
}

/* vfc_p9: 28728 bits, GPA for bits 0-14363 then GPC, the register carried
 * over; 1000 ones, 30 lines, ones, in each half (the file's header) */
#define P9_BITS 28728
#define P9_HALF 14364
static uint8_t p9b[P9_BITS];
static vfc_enc_t *p9e;
static int get_p9(void *u)
{
    tv_src_t *s = u;
    if (s->i == P9_HALF) p9e->scr.tap = 18;     /* GPC from this bit on, the register kept */
    return tv_get(u);
}

static void test_enc_p9(const v34_params_t *sh)
{
    static vfc_pt_t want[7000];
    static vfc_enc_t e;
    int nw = tv_points("vfc_data14400_p9.txt", want, 7000), n = 0, h, i, diff = 0;
    tv_src_t src;
    printf("encoder, vfc_p9's data (%d points)\n", nw);
    CHECK_EQ_I(nw, 6840);
    for (h = 0; h < 2; h++) {
        int end = (h + 1) * P9_HALF;
        n = h * P9_HALF;
        for (i = 0; i < 1000; i++) p9b[n++] = 1;
        for (i = 0; i < 30; i++)
            n = tv_async(p9b, n, h ? "VFC-TEST GPC 0123456789 libv90modem\r\n" : "VFC-TEST GPA 0123456789 libv90modem\r\n");
        while (n < end) p9b[n++] = 1;
    }
    src.b = p9b; src.n = P9_BITS; src.i = 0;
    vfc_enc_init(&e, sh, VFC_R14400, V34_GPA, get_p9, &src);
    p9e = &e;
    for (i = 0; i < nw; i++) {
        vfc_pt_t p = vfc_enc_symbol(&e);
        diff += p.x != want[i].x || p.y != want[i].y;
    }
    CHECK_EQ_I(diff, 0);
    CHECK_EQ_I(src.i, P9_BITS);
}

int main(void)
{
    static v34_params_t sh;
    vfc_shell_init(&sh, VFC_R14400);
    test_constellation();
    test_trellis();
    test_shell(&sh);
    test_enc_partb(&sh);
    test_enc_p9(&sh);
    test_rates();
    test_power();
    test_courier();
    T_REPORT("vfc test_code");
}
