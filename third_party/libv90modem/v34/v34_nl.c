/* v90d/v34 - non-linear encoder, V.34 9.7, and its inverse.
 *
 *   x'(n) = Phi(n) x(n),  Phi = 1 + zeta / 6 + zeta^2 / 120,
 *   zeta = Theta |x(n)|^2 / (average energy of x),  Theta = 0.3125
 *
 * The "average energy of the signal x(n)" is taken as the nominal mean
 * energy of the data constellation (v34_params_t.energy_q8), a constant
 * both ends can compute; see README.md. */
#include "v34.h"
#include "../modem/divrcp.h"
#include "../modem/fixdiv.h"

/* divlu's reciprocals (modem/fixdiv.h); test_nl_exact checks each against
 * its formula */
const uint16_t fixdiv_tab[512] = {
32737,32673,32609,32546,32483,32420,32357,32295,32233,32171,32109,32048,31987,31926,31865,31805,
31744,31684,31625,31565,31506,31447,31388,31329,31271,31212,31154,31097,31039,30982,30924,30868,
30811,30754,30698,30642,30586,30530,30475,30419,30364,30309,30255,30200,30146,30092,30038,29984,
29930,29877,29824,29771,29718,29666,29613,29561,29509,29457,29405,29354,29303,29251,29200,29150,
29099,29049,28998,28948,28898,28849,28799,28750,28700,28651,28602,28554,28505,28457,28409,28360,
28313,28265,28217,28170,28123,28075,28029,27982,27935,27889,27842,27796,27750,27704,27658,27613,
27568,27522,27477,27432,27387,27343,27298,27254,27209,27165,27121,27078,27034,26990,26947,26904,
26861,26818,26775,26732,26690,26647,26605,26563,26521,26479,26437,26395,26354,26312,26271,26230,
26189,26148,26108,26067,26026,25986,25946,25906,25866,25826,25786,25747,25707,25668,25628,25589,
25550,25511,25473,25434,25395,25357,25319,25281,25242,25205,25167,25129,25091,25054,25016,24979,
24942,24905,24868,24831,24794,24758,24721,24685,24649,24612,24576,24540,24504,24469,24433,24397,
24362,24327,24291,24256,24221,24186,24151,24117,24082,24047,24013,23979,23944,23910,23876,23842,
23808,23774,23741,23707,23674,23640,23607,23574,23541,23508,23475,23442,23409,23377,23344,23312,
23279,23247,23215,23183,23151,23119,23087,23055,23023,22992,22960,22929,22898,22866,22835,22804,
22773,22742,22711,22681,22650,22619,22589,22559,22528,22498,22468,22438,22408,22378,22348,22318,
22289,22259,22229,22200,22171,22141,22112,22083,22054,22025,21996,21967,21938,21910,21881,21853,
21824,21796,21767,21739,21711,21683,21655,21627,21599,21571,21544,21516,21488,21461,21433,21406,
21379,21352,21324,21297,21270,21243,21216,21190,21163,21136,21110,21083,21056,21030,21004,20977,
20951,20925,20899,20873,20847,20821,20795,20769,20744,20718,20693,20667,20642,20616,20591,20566,
20540,20515,20490,20465,20440,20415,20390,20366,20341,20316,20292,20267,20243,20218,20194,20170,
20145,20121,20097,20073,20049,20025,20001,19977,19953,19930,19906,19882,19859,19835,19812,19789,
19765,19742,19719,19696,19672,19649,19626,19603,19581,19558,19535,19512,19489,19467,19444,19422,
19399,19377,19354,19332,19310,19288,19265,19243,19221,19199,19177,19155,19133,19112,19090,19068,
19046,19025,19003,18982,18960,18939,18917,18896,18875,18854,18832,18811,18790,18769,18748,18727,
18706,18686,18665,18644,18623,18603,18582,18561,18541,18520,18500,18479,18459,18439,18419,18398,
18378,18358,18338,18318,18298,18278,18258,18238,18218,18199,18179,18159,18139,18120,18100,18081,
18061,18042,18022,18003,17984,17964,17945,17926,17907,17888,17869,17850,17831,17812,17793,17774,
17755,17736,17718,17699,17680,17662,17643,17624,17606,17587,17569,17551,17532,17514,17496,17477,
17459,17441,17423,17405,17387,17369,17351,17333,17315,17297,17279,17261,17244,17226,17208,17191,
17173,17155,17138,17120,17103,17085,17068,17051,17033,17016,16999,16982,16964,16947,16930,16913,
16896,16879,16862,16845,16828,16811,16794,16778,16761,16744,16727,16711,16694,16677,16661,16644,
16628,16611,16595,16578,16562,16546,16529,16513,16497,16481,16464,16448,16432,16416,16400,16384 };

/* Phi of zeta z (Q16), z at most 8 */
static int64_t phi_of_z(int64_t z)
{
    if (z > 8 * 65536) z = 8 * 65536;
    return 65536 + z / 6 + ((z * z) >> 16) / 120;
}

/* Phi in Q16 for the energy e (Q14 units^2) of a point, the mean being energy_q8 */
int64_t v34_nl_phi_q16(uint32_t energy_q8, int64_t e)
{
    /* zeta = (5 / 16) e / (energy_q8 * 2^6), in Q16; one division, by
     * divlu where the quotient fits 32 bits (every point's energy) */
    return phi_of_z(div_s64_u32(e * 320, energy_q8));
}

static int64_t phi_q16(const v34_params_t *p, int64_t e) { return v34_nl_phi_q16(p->energy_q8, e); }

static int16_t sat(int64_t v) { return (int16_t)(v > 32767 ? 32767 : v < -32768 ? -32768 : v); }
static int64_t rsh16(int64_t v) { return (v + 32768) >> 16; }

v34_pt_t v34_nl_encode(const v34_params_t *p, v34_pt_t x)
{
    v34_pt_t y = x;
    if (p->cfg.nonlinear) {
        int64_t phi = phi_q16(p, (int64_t)x.re * x.re + (int64_t)x.im * x.im);
        y.re = sat(rsh16(x.re * phi)); y.im = sat(rsh16(x.im * phi));
    }
    return y;
}

v34_pt_t v34_nl_decode(const v34_params_t *p, v34_pt_t xp)
{
    v34_pt_t y = xp;
    if (p->cfg.nonlinear) {
        /* |x'|^2 = |x|^2 Phi(|x|^2)^2: fixed-point iteration on |x|^2, which
         * closes the error by a factor of three or more each round for any
         * point a constellation holds (up to four times the mean energy) */
        int64_t ep = (int64_t)xp.re * xp.re + (int64_t)xp.im * xp.im, e, phi, nphi;
        /* the nine divisions by energy_q8 through its reciprocal, formed
         * once per call of this function (a 32-bit division and divlu while
         * energy_q8 < 2^32: divrcp.h) */
        uint64_t rc = divrcp_rcp(p->energy_q8);
        uint32_t ar = (uint32_t)(xp.re < 0 ? -xp.re : xp.re) << 16, ai = (uint32_t)(xp.im < 0 ? -xp.im : xp.im) << 16;
        uint32_t ph, qr, qi;
        int64_t yr, yi;
        int k;
        /* eight rounds of e = |x'|^2 / Phi(e)^2 from e = |x'|^2, and Phi of
         * the last e. A round whose Phi is the last round's gives the same e
         * again, and so every round after it: the rest is skipped (a Phi
         * alternating between two values still runs all eight). */
        phi = phi_of_z(divrcp_sdiv(ep * 320, p->energy_q8, rc));
        for (k = 0; k < 8; k++) {
            /* (ep 2^28) / ((phi^2) >> 4): ep <= 2^31 and (phi^2) >> 4 >= 2^28,
             * so the high word ep >> 4 is below the divisor and the quotient
             * fits 32 bits */
            e = divlu((uint32_t)(ep >> 4), (uint32_t)ep << 28, (uint32_t)((phi * phi) >> 4));
            nphi = phi_of_z(divrcp_sdiv(e * 320, p->energy_q8, rc));
            if (nphi == phi) break;
            phi = nphi;
        }
        /* x 2^17 / phi, truncated, as 2 (a / phi) + (twice the remainder >=
         * phi), a = |x| 2^16 <= 2^31; then the sign: C's truncation of
         * x 2^17 / phi, in 32-bit divisions (phi < 2^18) */
        ph = (uint32_t)phi;
        qr = ar / ph; qi = ai / ph;
        yr = 2 * (int64_t)qr + (2 * (ar - qr * ph) >= ph);
        yi = 2 * (int64_t)qi + (2 * (ai - qi * ph) >= ph);
        if (xp.re < 0) yr = -yr;
        if (xp.im < 0) yi = -yi;
        y.re = sat((yr + (xp.re < 0 ? -1 : 1)) / 2);
        y.im = sat((yi + (xp.im < 0 ? -1 : 1)) / 2);
    }
    return y;
}
