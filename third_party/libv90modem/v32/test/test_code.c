/* V.32bis coding against the Recommendation's tables and figures. */
#include <string.h>
#include "test.h"
#include "v32_priv.h"
#include "v32spec.h"

static const v32spec_row *spec_of(int rate)
{
    switch (rate) {
    case 0: return v32spec_4800;
    case 1: return v32spec_7200;
    case 2: return v32spec_9600;
    case 3: return v32spec_12000;
    default: return v32spec_14400;
    }
}

/* figure coordinates -> the modem's common scale */
static int scale_of(int rate) { return rate >= 3 ? 1 : 2; }

static void test_scrambler(void)
{
    static const char *bits[2] = { V32SPEC_GPC_BITS, V32SPEC_GPA_BITS };
    int ans, i;
    for (ans = 0; ans < 2; ans++) {
        v32_scr_t s = { 0 }, d = { 0 };
        uint32_t lfsr = 0x1234567u;
        for (i = 0; i < (int)strlen(bits[ans]); i++)
            CHECK_EQ_I(v32_scramble(&s, ans, 1), bits[ans][i] - '0');
        /* the descrambler undoes it, from any starting state after 23 bits */
        s.reg = 0x5a5a5; d.reg = 0;
        for (i = 0; i < 2000; i++) {
            int b, o;
            lfsr = lfsr * 1103515245u + 12345u; b = (lfsr >> 16) & 1;
            o = v32_descramble(&d, ans, v32_scramble(&s, ans, b));
            if (i >= 23) CHECK_EQ_I(o, b);
        }
    }
    /* the two directions differ */
    { v32_scr_t a = { 0 }, c = { 0 }; int diff = 0;
      for (i = 0; i < 64; i++) diff += v32_scramble(&a, 1, 1) != v32_scramble(&c, 0, 1);
      CHECK(diff > 10); }
}

static void test_tables(void)
{
    int rate, n, i;
    for (rate = 0; rate < V32_NRATES_BIS; rate++) {
        const v32spec_row *row = spec_of(rate);
        int nb = rate == 0 ? 2 : 3 + rate, seen = 0, sc = scale_of(rate);
        long pw = 0;
        for (; row->labels; row++) {
            const char *p = row->labels;
            int re = row->re0;
            while (*p) {
                int label = 0, x, y;
                for (i = 0; i < nb; i++) label = (label << 1) | (*p++ - '0');
                if (*p == ' ') p++;
                v32_point(rate, label, &x, &y);
                CHECK_EQ_I(x, re * sc);
                CHECK_EQ_I(y, row->im * sc);
                pw += x * x + y * y;
                re += row->step; seen++;
            }
        }
        CHECK_EQ_I(seen, 1 << nb);
        printf("  %5d bit/s: %3d points, mean power %.2f\n", V32_BITRATE(rate), seen, (double)pw / seen);
        /* all rates within 0.25 dB of the 4800 bit/s synchronising states (40) */
        CHECK_NEAR((double)pw / seen, 41.0, 1.01);
    }
    /* synchronising states: A B C D each a quarter turn on */
    { int x, y, px, py;
      v32_state_point(0, &px, &py); CHECK_EQ_I(px, -6); CHECK_EQ_I(py, -2);
      for (n = 1; n < 4; n++) { v32_state_point(n, &x, &y); CHECK_EQ_I(x, -py); CHECK_EQ_I(y, px); px = x; py = y; } }
}

/* the eight subsets Y0 Y1 Y2: points of one subset are 8 times the squared
 * minimum distance apart, the property the trellis code relies on */
static void test_subsets(void)
{
    int rate;
    for (rate = 1; rate < V32_NRATES_BIS; rate++) {
        int n = 1 << (3 + rate), i, j, dmin = 1 << 30, smin = 1 << 30, x, y, u, v;
        for (i = 0; i < n; i++) for (j = i + 1; j < n; j++) {
            int d;
            v32_point(rate, i, &x, &y); v32_point(rate, j, &u, &v);
            d = (x - u) * (x - u) + (y - v) * (y - v);
            if (d < dmin) dmin = d;
            if ((i >> rate) == (j >> rate) && d < smin) smin = d;
        }
        CHECK_EQ_I(smin, 8 * dmin);
    }
}

static void test_differential(void)
{
    int i, rate;
    /* Table 1, through the trellis rates' encoder (V.32terbo's too: spec
     * section 3, the coding is V.32bis's) */
    for (rate = 1; rate < V32_NRATES; rate++)
        for (i = 0; i < 16; i++) {
            const char *row = v32spec_table1[i];
            v32_enc_t e; int x, y, n = 2 + rate, label;
            e.y = (row[2] - '0') << 1 | (row[3] - '0'); e.st = 0;
            label = v32_encode(&e, rate, ((row[0] - '0') << 1 | (row[1] - '0')) << (n - 2), &x, &y);
            CHECK_EQ_I(e.y, (row[5] - '0') << 1 | (row[6] - '0'));
            CHECK_EQ_I((label >> (n - 2)) & 3, e.y);
        }
    /* Table 2 */
    for (i = 0; i < 16; i++) {
        const char *row = v32spec_table2[i];
        v32_enc_t e; int x, y, sx, sy;
        e.y = (row[2] - '0') << 1 | (row[3] - '0'); e.st = 0;
        v32_encode(&e, 0, (row[0] - '0') << 1 | (row[1] - '0'), &x, &y);
        CHECK_EQ_I(e.y, (row[5] - '0') << 1 | (row[6] - '0'));
        v32_state_point(row[8] - 'A', &sx, &sy);
        CHECK_EQ_I(x, sx * V32_PQ); CHECK_EQ_I(y, sy * V32_PQ);       /* (v32_encode's points: V32_PQ units) */
    }
}

/* Figure 1 worked through gate by gate, independently of v32_trellis_next */
static int fig1(int a, int b, int c, int y1, int y2, int *na, int *nb, int *nc)
{
    int x_top = y1 ^ y2;              /* the adder under the Y1, Y2 rails */
    int x3 = b ^ y2;                  /* third adder of the chain */
    int and1 = c & x3;                /* left gate: Y0 and the third adder */
    int and2 = y1 & c;                /* right gate: Y1 and Y0 */
    int x1 = a ^ x_top, x2 = x1 ^ and1, x4 = x3 ^ and2;
    *na = c; *nb = x2; *nc = x4;
    return c;
}

static void test_trellis(void)
{
    int st, y, uniq[8], i;
    for (i = 0; i < 8; i++) uniq[i] = 0;
    for (st = 0; st < 8; st++)
        for (y = 0; y < 4; y++) {
            int na, nb, nc, ns = v32_trellis_next(st, y);
            fig1(st >> 2, (st >> 1) & 1, st & 1, y >> 1, y & 1, &na, &nb, &nc);
            CHECK_EQ_I(ns, na << 2 | nb << 1 | nc);
            uniq[ns]++;
        }
    for (i = 0; i < 8; i++) CHECK_EQ_I(uniq[i], 4);      /* four branches into every state */
    /* Y0 is the redundant bit: the label carries the state's c */
    { v32_enc_t e = { 0, 0 }; int x, y2, k; uint32_t l = 99;
      for (k = 0; k < 500; k++) {
          int c = e.st & 1, label;
          l = l * 1103515245u + 12345u;
          label = v32_encode(&e, 4, (l >> 16) & 63, &x, &y2);
          CHECK_EQ_I(label >> 6, c);
          CHECK_EQ_I(label & 15, (l >> 16) & 15);
      } }
    /* V.32terbo (spec section 3): the same encoder with a longer label, Y0 Y1
     * Y2 Q3 .. Qn, n = 7 at 16800 and 8 at 19200, Q1 first in time; the point
     * is the label's, in V32_PQ units, at every rate */
    { int rate;
      for (rate = 1; rate < V32_NRATES; rate++) {
          v32_enc_t e = { 0, 0 }; int x, y2, k, n = 2 + rate; uint32_t l = 7u + (uint32_t)rate;
          for (k = 0; k < 2000; k++) {
              int c = e.st & 1, label, q, px, py;
              l = l * 1103515245u + 12345u;
              q = (l >> 12) & ((1 << n) - 1);
              label = v32_encode(&e, rate, q, &x, &y2);
              CHECK_EQ_I(label >> n, c);                                  /* Y0 */
              CHECK_EQ_I((label >> (n - 2)) & 3, e.y);                     /* Y1 Y2 */
              CHECK_EQ_I(label & ((1 << (n - 2)) - 1), q & ((1 << (n - 2)) - 1));   /* Q3 .. Qn */
              CHECK(label >= 0 && label < 1 << (3 + rate));
              v32_point_q(rate, label, &px, &py);
              CHECK_EQ_I(x, px); CHECK_EQ_I(y2, py);
          }
      } }
}

static void test_rate_words(void)
{
    CHECK_EQ_I(v32_rate_word(0), 0x0991);
    CHECK_EQ_I(v32_rate_word(V32_RALL), 0x0FF9);
    CHECK_EQ_I(v32_rate_word(V32_R14400), 0x0999);
    CHECK_EQ_I(v32_rate_word(V32_R4800), 0x0D91);
    CHECK_EQ_I(v32_rate_word(V32_R9600), 0x0B91);
    CHECK_EQ_I(v32_rate_word(V32_R7200), 0x09D1);
    CHECK_EQ_I(v32_rate_word(V32_R12000), 0x09B1);
    CHECK_EQ_I(v32_word_rates(0x0FF9), V32_RALL);
    CHECK_EQ_I(v32_rate_word(0) & V32_RW_SYNC, 0x0111);
}


/* Seven rate indexes (V.32terbo, issue #42): 5 and 6 are 16800 and 19200
 * bit/s, 2 + index bits per symbol, with no table and no way to be enabled
 * until there are tables */
static v32_t M;
static void test_seven_rates(void)
{
    v32_cfg cfg;
    int i;
    CHECK_EQ_I(V32_NRATES, 7);
    CHECK_EQ_I(V32_NRATES_BIS, 5);
    CHECK_EQ_I(V32_BITRATE(4), 14400);
    CHECK_EQ_I(V32_BITRATE(5), 16800);
    CHECK_EQ_I(V32_BITRATE(6), 19200);
    CHECK_EQ_I(V32_R16800, 1 << 5); CHECK_EQ_I(V32_R19200, 1 << 6);
    CHECK_EQ_I(V32_RTERBO, V32_R16800 | V32_R19200);
    CHECK_EQ_I(V32_RALL, 0x1F);                         /* V.32bis's set stays what every caller means by it */
    /* the tables: V.32bis's five, and nothing (not the 14400 one) for the others */
    CHECK(v32_constel(0) == v32_c4800); CHECK(v32_constel(1) == v32_c7200); CHECK(v32_constel(2) == v32_c9600);
    CHECK(v32_constel(3) == v32_c12000); CHECK(v32_constel(4) == v32_c14400);
    for (i = 5; i < 8; i++) CHECK(v32_constel(i) == NULL);
    CHECK(v32_constel(-1) == NULL);
    /* the rate words: V.32bis's five alone leave B13 and B14 at 0 (the terbo
     * bits: test_terbo_words) */
    CHECK_EQ_I(v32_rate_word(V32_RALL) & 6, 0);
    /* a terbo rate asked for is kept in both roles, and an E may name it;
     * bits past the seven are masked off; with nothing asked, every V.32bis
     * rate (not terbo's: V32_RTERBO is asked for by name) */
    memset(&cfg, 0, sizeof cfg);
    cfg.level = 3000;
    cfg.rates = V32_RALL | V32_RTERBO;
    v32_init(&M, &cfg);       CHECK_EQ_I(M.cfg.rates, V32_RALL | V32_RTERBO);
    CHECK_EQ_I(M.rx.e_rates, V32_RALL | V32_RTERBO);
    v32_init_call(&M, &cfg);  CHECK_EQ_I(M.cfg.rates, V32_RALL | V32_RTERBO);
    CHECK_EQ_I(M.rx.e_rates, V32_RALL | V32_RTERBO);
    cfg.rates = V32_R9600 | V32_R19200 | 0x180;
    v32_init(&M, &cfg);       CHECK_EQ_I(M.cfg.rates, V32_R9600 | V32_R19200);
    CHECK_EQ_I(M.rx.e_rates, V32_R9600 | V32_R19200);
    v32_init_call(&M, &cfg);  CHECK_EQ_I(M.cfg.rates, V32_R9600 | V32_R19200);
    cfg.rates = V32_RTERBO;
    v32_init(&M, &cfg);       CHECK_EQ_I(M.cfg.rates, V32_RTERBO);
    cfg.rates = 0x80;
    v32_init(&M, &cfg);       CHECK_EQ_I(M.cfg.rates, V32_RALL);
    v32_init_call(&M, &cfg);  CHECK_EQ_I(M.cfg.rates, V32_RALL);
    cfg.rates = 0;
    v32_init(&M, &cfg);       CHECK_EQ_I(M.cfg.rates, V32_RALL);
    /* the per-rate thresholds have their seven entries, each rate asking a
     * smaller error than the one below it, and giving up later than it
     * takes up */
    CHECK(sizeof v32_rate_mse / sizeof v32_rate_mse[0] == V32_NRATES);
    CHECK(sizeof v32_retrain_mse / sizeof v32_retrain_mse[0] == V32_NRATES);
    for (i = 1; i < V32_NRATES; i++) {
        CHECK(v32_rate_mse[i] > 0 && v32_rate_mse[i] < v32_rate_mse[i - 1]);
        CHECK(v32_retrain_mse[i] < v32_retrain_mse[i - 1]);
        CHECK(v32_retrain_mse[i] > v32_rate_mse[i]);
    }
}

/* V.32terbo's rate-signal bits (docs/v32terbo-spec.md: B13 names 16800, B14
 * 19200) and its E words as the Courier sent them (captures n0, n9, n10) */
static void test_terbo_words(void)
{
    unsigned r;
    CHECK_EQ_I(v32_rate_word(V32_R16800), 0x0995);                 /* B13 */
    CHECK_EQ_I(v32_rate_word(V32_R19200), 0x0993);                 /* B14 */
    CHECK_EQ_I(v32_rate_word(V32_RALL | V32_RTERBO), 0x0FFF);
    CHECK_EQ_I(v32_rate_word(V32_R14400 | V32_RTERBO), 0x099F);
    CHECK_EQ_I(v32_rate_word(V32_RTERBO) & V32_RW_SYNC, 0x0111);   /* the synchronising bits untouched */
    /* E: n0 at 14400, n9 at 16800, n10 at 19200 */
    CHECK_EQ_I(v32_rate_word(V32_R14400) | V32_RW_E, 0xF999);
    CHECK_EQ_I(v32_rate_word(V32_R16800) | V32_RW_E, 0xF995);
    CHECK_EQ_I(v32_rate_word(V32_R19200) | V32_RW_E, 0xF993);
    /* and back */
    CHECK_EQ_I(v32_word_rates(0xF995), V32_R16800);
    CHECK_EQ_I(v32_word_rates(0xF993), V32_R19200);
    CHECK_EQ_I(v32_word_rates(0x0FFF), V32_RALL | V32_RTERBO);
    CHECK_EQ_I(v32_word_rates(0x099F), V32_R14400 | V32_RTERBO);
    for (r = 0; r < 128; r++) CHECK_EQ_I(v32_word_rates(v32_rate_word(r)), r);
    /* a V.32bis-only modem's view of a terbo word, under its own rates */
    CHECK_EQ_I(v32_word_rates(0x0FFF) & V32_RALL, V32_RALL);
    CHECK_EQ_I(v32_word_rates(0xF993) & V32_RALL, 0);
}

/* V.32terbo's 256- and 512-point maps (v32_tabs_terbo.c, generated from
 * docs/v32terbo-spec.md by tools/gen_terbo.py) against the spec's rows as
 * sim/v32spec.h has them: the model point of every label's site, the point
 * measured on the Courier's signal, the rules of section 4.1 */
static void test_terbo_tables(void)
{
    int rate, label, i, x, y;
    for (rate = 5; rate < V32_NRATES; rate++) {
        const v32spec_tpoint *sp = rate == 5 ? v32spec_16800 : v32spec_19200;
        double s = rate == 5 ? V32SPEC_S16800 : V32SPEC_S19200, a = rate == 5 ? V32SPEC_A16800 : V32SPEC_A19200;
        int n = 1 << (3 + rate), qb = rate, nearest_ok = 0, distinct = 1;
        double pw = 0, worst_m = 0, ss_m = 0, dmin = 1e9, smin = 1e9;
        for (label = 0; label < n; label++) {
            const v32spec_tpoint *p = &sp[label];
            double g = 1 + a * s * s * (p->i * p->i + p->j * p->j), mx = s * p->i * g, my = s * p->j * g;
            double d, best = 1e9;
            int sub = label >> qb, bl = -1, t, tx, ty, k;
            CHECK_EQ_I(p->label, label);
            CHECK_EQ_I(((p->i % 4) + 4) % 4, v32spec_coset[sub][0]);
            CHECK_EQ_I(((p->j % 4) + 4) % 4, v32spec_coset[sub][1]);
            v32_point_q(rate, label, &x, &y);
            /* the model, rounded to the table's 1/64 unit */
            CHECK(fabs(x - mx * V32_PQ) <= 0.5 + 1e-9); CHECK(fabs(y - my * V32_PQ) <= 0.5 + 1e-9);
            pw += ((double)x * x + (double)y * y) / (V32_PQ * V32_PQ);
            /* the measured point decodes to its own label, and lies near the model */
            for (k = 0; k < n; k++) {
                int u, v;
                v32_point_q(rate, k, &u, &v);
                d = hypot(p->mx - (double)u / V32_PQ, p->my - (double)v / V32_PQ);
                if (d < best) { best = d; bl = k; }
                if (k > label) {
                    d = hypot((double)(x - u) / V32_PQ, (double)(y - v) / V32_PQ);
                    if (d == 0) distinct = 0;
                    if (d < dmin) dmin = d;
                    if ((k >> qb) == sub && d < smin) smin = d;
                }
            }
            nearest_ok += bl == label;
            if (best > worst_m) worst_m = best;
            ss_m += best * best;
            /* a quarter turn: Q3 .. Qn kept, the subset permuted (section 4.1) */
            t = v32spec_turn[sub] << qb | (label & ((1 << qb) - 1));
            v32_point_q(rate, t, &tx, &ty);
            CHECK_EQ_I(tx, -y); CHECK_EQ_I(ty, x);
        }
        printf("  %5d bit/s: %3d points, mean power %.2f, least distance %.3f units (in a subset %.3f, ratio^2 %.2f);\n"
               "               measured points: %d of %d nearest their own label, %.3f units rms and %.3f at most from it\n",
               V32_BITRATE(rate), n, pw / n, dmin, smin, smin * smin / (dmin * dmin), nearest_ok, n, sqrt(ss_m / n), worst_m);
        CHECK(distinct);
        CHECK_EQ_I(nearest_ok, n);
        CHECK(worst_m < 0.2);                      /* section 5: 0.18 units at most */
        CHECK_NEAR(pw / n, 40.0, 0.25);            /* TRN's power (section 4.4) */
        CHECK(smin * smin >= 7.9 * dmin * dmin);   /* the trellis code's 8 (warped a little) */
        CHECK_NEAR(dmin, s * 1.41421356, 0.01);    /* two sites at the centre */
    }
    /* V.32bis's rates in the same units, and nothing for no table */
    for (rate = 0; rate < V32_NRATES_BIS; rate++)
        for (label = 0; label < (rate ? 1 << (3 + rate) : 4); label++) {
            int u, v;
            v32_point(rate, label, &u, &v); v32_point_q(rate, label, &x, &y);
            CHECK_EQ_I(x, u * V32_PQ); CHECK_EQ_I(y, v * V32_PQ);
        }
    for (i = 0; i < 4; i++) {
        static const int bad[4][2] = { { 7, 0 }, { -1, 0 }, { 5, 256 }, { 6, 512 } };
        x = y = 99; v32_point_q(bad[i][0], bad[i][1], &x, &y);
        CHECK_EQ_I(x, 0); CHECK_EQ_I(y, 0);
    }
}

/* Table 1 and Figure 1/V.32 (1993), rows from +3i to -3i. The
 * coordinates in the modem have twice the figure's scale. */
static void nonredundant(void)
{
    static const int quad[4][4] = { {1,3,0,2}, {0,1,2,3}, {3,2,1,0}, {2,0,3,1} };
    static const int rows[16] = { 11,9,14,15, 10,8,12,13, 1,0,4,6, 3,2,5,7 };
    int p, q;
    for (p = 0; p < 4; p++) for (q = 0; q < 16; q++) {
        int x, y, dx, dy, prev = p, i;
        int label = 4 * quad[q >> 2][p] + (q & 3);
        v32_enc_t e = { p, 0 };
        for (i = 0; i < 16 && rows[i] != label; i++) {}
        v32_nr_encode(&e, q, &x, &y);
        CHECK_EQ_I(x, (4 * (i % 4) - 6) * V32_PQ);
        CHECK_EQ_I(y, (6 - 4 * (i / 4)) * V32_PQ);
        CHECK_EQ_I(v32_nr_slice(x, y, V32_PQ, &dx, &dy), label);
        CHECK_EQ_I(dx * V32_PQ, x); CHECK_EQ_I(dy * V32_PQ, y);
        CHECK_EQ_I(v32_nr_decode(label, &prev), q);
        CHECK_EQ_I(e.y, prev);
    }
    CHECK_EQ_I(v32_word_rates_far(0x0311), V32_R9600);
    CHECK_EQ_I(v32_word_rates_far(0x0711), V32_R4800 | V32_R9600);
}

int main(void)
{
    nonredundant();

    test_scrambler();
    test_tables();
    test_subsets();
    test_differential();
    test_trellis();
    test_rate_words();
    test_seven_rates();
    test_terbo_words();
    test_terbo_tables();
    T_REPORT("test_code");
}
