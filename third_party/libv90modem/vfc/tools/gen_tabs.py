#!/usr/bin/env python3
# Generates vfc_tabs.c: V.FC's 3429-baud transmit pulse as pass-band taps,
# one set per sample phase of the carrier, and the data mode's points and
# rates (PAIRS and RATES below). Run from vfc/:
#   python3 tools/gen_tabs.py > vfc_tabs.c
# The output is checked in; a normal build does not need this.
#
# Input: tools/pulse_3429.txt, the pulse g[m], m = -60..60 on a 1/3-sample
# grid (vfc_impl_spec.md 5.1: the Courier's own pulse as heard on our bench,
# fitted by least squares; a pulse shape, no recorded audio).
#
# The modulator (vfc_impl_spec.md 5.1, symbol k's centre at sample 20 + 7k/3):
#   out[n] = Re{ exp(j 2 pi 12 n / 49) * SUM_k a[k] g[3 (n - 20) - 7 k] },  |3 (n - 20) - 7 k| <= 60
# For sample n the symbols are k = floor(3 n / 7) - j, j = 0, 1, ..., and
# m = (3 n mod 7) - 60 + 7 j; everything depends on n mod 49 alone. So
#   out[n] = SUM_j Re{ h[n mod 49][j] * a[floor(3 n / 7) - j] }
# with h[p][j] = exp(j 2 pi 12 p / 49) * g[(3 p mod 7) - 60 + 7 j]: two
# multiplies a tap. h is stored in Q1 (g's units times 2) and a in Q11
# (vfc.h): the product is in Q12. Worst case of the sum: |h| < 2^13,
# |a| components < 2^12.1, 18 taps, two products each: < 2^31.
import math, sys

PULSE = "tools/pulse_3429.txt"
NPH = 49
NTAP = 18
QH = 2.0  # Q1

g = {}
for line in open(PULSE):
    if line.startswith("#") or not line.strip():
        continue
    m, re_, im_ = line.split()
    g[int(m)] = complex(float(re_), float(im_))
assert sorted(g) == list(range(-60, 61)), "pulse: m = -60..60"

taps = []
ntaps = []
for p in range(NPH):
    r = (3 * p) % 7
    c = complex(math.cos(2 * math.pi * 12 * p / NPH), math.sin(2 * math.pi * 12 * p / NPH))
    row = []
    j = 0
    while r - 60 + 7 * j <= 60:
        h = c * g[r - 60 + 7 * j] * QH
        row.append((int(round(h.real)), int(round(h.imag))))
        j += 1
    assert len(row) <= NTAP
    ntaps.append(len(row))
    while len(row) < NTAP:
        row.append((0, 0))
    taps.append(row)

# The same modulator at a Rockwell V.FC modem's clock (vfc/README.md, "A
# Rockwell caller's clock"): 30800/9 = 3422.22 baud on 17600/9 = 1955.56 Hz,
# both 539/540 of ours, with a pulse of its own:
#   out_r[n] = Re{ exp(j 2 pi 11 n / 45) * SUM_k a[k] r[7 (77 n / 180 - k) - 60] }
# (ours slowed down to 539/540 would read g there). For sample n the symbols
# are k = floor(77 n / 180) - j and the pulse is read at u = 7 (f + j) - 60,
# f = (77 n mod 180) / 180: everything depends on n mod 180 alone
# (180 = lcm(180, 45)). The pulse is a root raised cosine with
# symmetric neighbours one and two symbols away, Hann-windowed over |u| <= 60.
# The neighbours taper the band edges. Against D-Modem the unshaped
# pulse gave bursts of errors after training at 26400 (vfc/README.md).
# Fold the shaping into the same 18 taps and normalise to g's energy.
NPH_RW = 180
RW_ALPHA = 0.24
RW_SIDE1 = 0.08
RW_SIDE2 = 0.01

def rrc(u):
    t = u / 7.0
    a = RW_ALPHA
    if abs(t) < 1e-12:
        v = 1 - a + 4 * a / math.pi
    elif abs(abs(t) - 1 / (4 * a)) < 1e-9:
        v = a / math.sqrt(2) * ((1 + 2 / math.pi) * math.sin(math.pi / (4 * a)) + (1 - 2 / math.pi) * math.cos(math.pi / (4 * a)))
    else:
        v = (math.sin(math.pi * t * (1 - a)) + 4 * a * t * math.cos(math.pi * t * (1 + a))) / (math.pi * t * (1 - (4 * a * t) ** 2))
    return v

def rw_pulse(u):
    v = rrc(u) + RW_SIDE1 * (rrc(u - 7) + rrc(u + 7))
    v += RW_SIDE2 * (rrc(u - 14) + rrc(u + 14))
    return v * (0.5 + 0.5 * math.cos(math.pi * u / 61.0))

rw_scale = math.sqrt(sum(abs(v) ** 2 for v in g.values()) / sum(rw_pulse(m) ** 2 for m in range(-60, 61)))

taps_rw = []
ntaps_rw = []
def shaped_taps(p, step, period, carrier):
    f7 = 7.0 * ((step * p) % period) / period
    c = complex(math.cos(carrier), math.sin(carrier))
    row = []
    j = 0
    while f7 + 7 * j - 60 <= 60:
        h = c * rw_pulse(f7 + 7 * j - 60) * rw_scale * QH
        row.append((int(round(h.real)), int(round(h.imag))))
        j += 1
    assert len(row) <= NTAP
    return row


for p in range(NPH_RW):
    row = shaped_taps(p, 77, 180, 2 * math.pi * 11 * p / 45)
    ntaps_rw.append(len(row))
    taps_rw.append(row + [(0, 0)] * (NTAP - len(row)))

# WebTV restart: 3200 symbols/s on 1920 Hz at 8 kHz.
taps_3200 = []
for p in range(25):
    row = shaped_taps(p, 2, 5, 2 * math.pi * 6 * p / 25)
    taps_3200.append(row + [(0, 0)] * (NTAP - len(row)))

# Every rate's constellation (spec 7.4 for 14400; vfc/README.md, "Rates",
# for the rest): first-quadrant point pairs, each pair's two points and their
# rotations (x, y) -> (-y, x) one point of each coset (r | s << 1 | p << 2).
# A rate of q Q bits a symbol and M rings uses pairs 0 .. M 2^q - 1, ring
# m's Q-th the pair m 2^q + Q: one list for all rates, decoded from the
# Courier's all-ones data at each rate (the vfc72 recordings, 2026-12-09:
# every point of 3,749 frames a rate in its pair, from 16800 to 28800; the
# first five pairs are spec 7.4's rings).
PAIRS = [
    ((1, 1), (3, 1)), ((1, 3), (3, 3)), ((5, 1), (5, 3)), ((1, 5), (3, 5)),
    ((1, 7), (3, 7)), ((7, 1), (7, 3)), ((5, 5), (7, 5)), ((5, 7), (1, 9)),
    ((9, 1), (3, 9)), ((9, 3), (7, 7)), ((9, 5), (9, 7)), ((5, 9), (11, 3)),
    ((11, 1), (3, 11)), ((1, 11), (7, 9)), ((5, 11), (11, 7)), ((11, 5), (7, 11)),
    ((9, 9), (13, 1)), ((1, 13), (13, 3)), ((3, 13), (11, 9)), ((5, 13), (9, 11)),
    ((13, 5), (7, 13)), ((13, 7), (1, 15)), ((15, 1), (3, 15)), ((15, 3), (11, 11)),
    ((15, 5), (15, 7)), ((13, 9), (7, 15)), ((9, 13), (13, 11)), ((5, 15), (1, 17)),
    ((17, 1), (3, 17)), ((11, 13), (17, 3)), ((9, 15), (17, 5)), ((15, 9), (5, 17)),
    ((17, 7), (11, 15)), ((13, 13), (15, 11)), ((7, 17), (19, 1)), ((1, 19), (19, 3)),
    ((9, 17), (15, 13)), ((17, 9), (13, 15)), ((3, 19), (11, 17)), ((5, 19), (7, 19)),
    ((19, 5), (19, 7)), ((17, 11), (21, 3)), ((19, 9), (15, 15)), ((21, 1), (3, 21)),
    ((1, 21), (5, 21)), ((9, 19), (21, 5)), ((17, 13), (19, 11)), ((13, 17), (11, 19)),
    ((7, 21), (17, 15)), ((21, 7), (15, 17)), ((21, 9), (13, 19)), ((9, 21), (1, 23)),
    ((23, 1), (3, 23)), ((19, 13), (23, 3)), ((23, 5), (21, 11)), ((5, 23), (11, 21)),
    ((23, 7), (15, 19)), ((17, 17), (19, 15)), ((7, 23), (3, 25)), ((9, 23), (25, 3)),
    ((13, 21), (17, 19)), ((21, 13), (19, 17)), ((23, 9), (11, 23)), ((25, 1), (23, 11)),
    ((1, 25), (5, 25)), ((25, 5), (25, 7)), ((15, 21), (7, 25)), ((21, 15), (9, 25)),
    ((23, 13), (25, 9)), ((13, 23), (19, 19)), ((27, 1), (27, 3)), ((21, 17), (3, 27)),
    ((17, 21), (5, 27)), ((1, 27), (23, 15)), ((11, 25), (15, 23)), ((25, 11), (27, 5)),
    ((7, 27), (21, 19)), ((27, 7), (19, 21)), ((25, 13), (17, 23)), ((13, 25), (23, 17)),
    ((27, 9), (25, 15)), ((9, 27), (29, 3)), ((29, 1), (27, 11)), ((1, 29), (11, 27)),
    ((3, 29), (7, 29)), ((15, 25), (19, 23)), ((5, 29), (23, 19)), ((29, 5), (29, 7)),
    ((21, 21), (29, 9)), ((13, 27), (9, 29)), ((27, 13), (15, 27)), ((17, 25), (27, 15)),
    ((25, 17), (23, 21)), ((29, 11), (3, 31)), ((1, 31), (31, 3)), ((31, 1), (21, 23)),
]
LIM = 31            # the largest coordinate of any pair
NGRID = LIM + 1     # odd values -LIM .. LIM

def coset(x, y):
    return (x % 4 == 3) | (y % 4 == 3) << 1 | (((x // 4) + (y // 4)) % 2) << 2

pts = [[None] * 8 for _ in PAIRS]
grid = [[0xFF] * NGRID for _ in range(NGRID)]
for n, pair in enumerate(PAIRS):
    for x, y in pair:
        assert x > 0 and y > 0 and x % 2 and y % 2 and max(x, y) <= LIM
        for rot in range(4):
            c = coset(x, y)
            assert pts[n][c] is None
            pts[n][c] = (x, y)
            assert grid[(x + LIM) // 2][(y + LIM) // 2] == 0xFF
            grid[(x + LIM) // 2][(y + LIM) // 2] = n
            x, y = -y, x
assert all(None not in row for row in pts)

# ---- the rates (vfc/README.md, "Rates") ----
# bps, Q bits a symbol, rings M. A mapping frame is 8 symbols, 16 + 8 q + K
# bits, K = Kmax or Kmax - 1: B = bps 7 / 600 bits a superframe of 5 frames,
# Kmax = ceil(B / 5 - 16 - 8 q), the e = B - 5 (16 + 8 q + Kmax - 1) frames f
# with (f + 4) mod 5 < e carry Kmax; M the fewest rings whose M^8 octets
# hold 2^Kmax. All measured (14400: spec 7.1; the rest: the vfc72
# recordings, the K of every frame from the bits it decoded to).
RATES = [(14400, 0, 5), (16800, 1, 4), (19200, 1, 7), (21600, 2, 6), (24000, 3, 4), (26400, 3, 7), (28800, 4, 6)]
RATE_BIT = {14400: 6, 16800: 8, 19200: 9, 21600: 10, 24000: 12, 26400: 13, 28800: 14}

def shell_tables(M):
    g2 = [0] * (2 * M - 1)
    for a in range(M):
        for b in range(M):
            g2[a + b] += 1
    def conv(p, q):
        r = [0] * (len(p) + len(q) - 1)
        for i, x in enumerate(p):
            for j, y in enumerate(q):
                r[i + j] += x * y
        return r
    g4 = conv(g2, g2)
    g8 = conv(g4, g4)
    z8 = [0]
    for g in g8:
        z8.append(z8[-1] + g)
    return g2, g4, g8, z8

def shell_map(M, T, R0):
    """V.34 9.4 (as v34_shell_map): R0 -> 8 rings"""
    g2, g4, g8, z8 = T
    C8 = max(c for c in range(len(g8)) if z8[c] <= R0)
    R = R0 - z8[C8]
    A = 0
    while True:
        t = g4[A] * g4[C8 - A] if 0 <= C8 - A < len(g4) else 0
        if R < t:
            break
        R -= t; A += 1
    out = []
    for C4, r in ((A, R % g4[A]), (C8 - A, R // g4[A])):
        a = 0
        while True:
            t = g2[a] * g2[C4 - a] if 0 <= C4 - a < len(g2) else 0
            if r < t:
                break
            r -= t; a += 1
        for C, rr in ((a, r % g2[a]), (C4 - a, r // g2[a])):
            out += [rr, C - rr] if C <= M - 1 else [C - (M - 1) + rr, (M - 1) - rr]
    return out

def ring_counts(M, K):
    """occurrences of each ring in the 8-tuples of R0 = 0 .. 2^K - 1: whole
    cost classes counted, the last one (cut by 2^K) mapped point by point"""
    T = shell_tables(M)
    g2, g4, g8, z8 = T
    g7 = [1]
    for _ in range(7):
        g7 = [sum(g7[i - m] for m in range(M) if 0 <= i - m < len(g7)) for i in range(len(g7) + M - 1)]
    cnt = [0] * M
    for c in range(len(g8)):
        if z8[c + 1] <= 1 << K:
            for m in range(M):
                if 0 <= c - m < len(g7):
                    cnt[m] += 8 * g7[c - m]
        elif z8[c] < 1 << K:
            for r0 in range(z8[c], 1 << K):
                for m in shell_map(M, T, r0):
                    cnt[m] += 1
    assert sum(cnt) == 8 << K
    return cnt

def mean_energy(q, M, Ks):
    """the points' mean x^2 + y^2, every frame's R0 uniform, the Q bits and
    the coset (scrambled bits) too: each pair's two points alike"""
    from fractions import Fraction
    pe = [Fraction(sum(x * x + y * y for x, y in p), 2) for p in PAIRS]
    e = Fraction(0)
    for K in Ks:
        cnt = ring_counts(M, K)
        for m in range(M):
            e += Fraction(cnt[m], 8 << K) * sum(pe[(m << q) + j] for j in range(1 << q)) / (1 << q)
    return e / len(Ks)

U_RE, U_IM = 385, 192           # vfc.h VFC_U_RE, VFC_U_IM: 14400's unit, Q11
rates = []
e14400 = None
assert all(b * 7 % 600 == 0 for b, _, _ in RATES)
# 40 symbols at 3200 baud carry 180 bits at 14400 bit/s.
for bps, q, M, B in [(b, q, m, b * 7 // 600) for b, q, m in RATES] + [(14400, 0, 6, 180)]:
    kmax = -(-(B - 5 * (16 + 8 * q)) // 5)
    e = B - 5 * (16 + 8 * q + kmax - 1)
    assert 1 <= e <= 5
    Ks = [kmax if (f + 4) % 5 < e else kmax - 1 for f in range(5)]
    assert M ** 8 >= 1 << kmax and (M - 1) ** 8 < 1 << kmax
    npairs = M << q
    assert npairs <= len(PAIRS)
    lim = max(max(x, y) for p in PAIRS[:npairs] for x, y in p)
    E = mean_energy(q, M, Ks)
    if e14400 is None:
        e14400 = E
    s = math.sqrt(e14400 / E)       # the same mean power at every rate
    scale = int(round(32768 * s))
    ure, uim = int(round(U_RE * 16 * s)), int(round(U_IM * 16 * s))
    # the modulator's |a| < 2^12 (vfc_mod_out): the rate's largest point
    peak_a = max(math.hypot(x * ure - y * uim, x * uim + y * ure) / 16 for p in PAIRS[:npairs] for x, y in p)
    assert peak_a < 4096, (bps, peak_a)
    rates.append((bps, q, M, kmax, e, npairs, lim, 1 << RATE_BIT[bps], ure, uim, scale, float(E)))
assert rates[0][8:11] == (U_RE * 16, U_IM * 16, 32768)

rate_3200 = rates.pop()
peak = max(max(abs(a), abs(b)) for row in taps + taps_rw + taps_3200 for a, b in row)
assert peak < 8192, peak

out = sys.stdout
out.write("/* Generated by tools/gen_tabs.py from tools/pulse_3429.txt and its PAIRS and\n")
out.write(" * RATES: do not edit.\n")
out.write(" * V.FC's 3429-baud transmit pulse as pass-band taps (vfc.h, vfc_mod_*):\n")
out.write(" * vfc_pb[p][j] = exp(j 2 pi 12 p / 49) * g[(3 p mod 7) - 60 + 7 j], Q1,\n")
out.write(" * {re, im}; vfc_pb_n[p] taps are used.\n")
out.write(" * vfc_pb_rw and vfc_pb_rw_n: the same at a Rockwell V.FC modem's clock,\n")
out.write(" * with a shaped root raised cosine pulse: 3422.22 baud on 1955.56 Hz,\n")
out.write(" * one row per n mod 180 (vfc_mod_rockwell). */\n")
out.write('#include "vfc_priv.h"\n\n')
out.write("const uint8_t vfc_pb_n[VFC_PB_PH] = {")
for i, n in enumerate(ntaps):
    out.write(("\n    " if i % 16 == 0 else " ") + "%d," % n)
out.write("\n};\n\n")
out.write("const int16_t vfc_pb[VFC_PB_PH][VFC_PB_TAPS][2] = {\n")
for p, row in enumerate(taps):
    out.write("    { /* %d */\n" % p)
    for i in range(0, NTAP, 6):
        out.write("        " + " ".join("{%6d, %6d}," % t for t in row[i:i + 6]) + "\n")
    out.write("    },\n")
out.write("};\n\n")
out.write("const uint8_t vfc_pb_rw_n[VFC_PB_RW_PH] = {")
for i, n in enumerate(ntaps_rw):
    out.write(("\n    " if i % 16 == 0 else " ") + "%d," % n)
out.write("\n};\n\n")
out.write("const int16_t vfc_pb_rw[VFC_PB_RW_PH][VFC_PB_TAPS][2] = {\n")
for p, row in enumerate(taps_rw):
    out.write("    { /* %d */\n" % p)
    for i in range(0, NTAP, 6):
        out.write("        " + " ".join("{%6d, %6d}," % t for t in row[i:i + 6]) + "\n")
    out.write("    },\n")
out.write("};\n\n")
out.write("const int16_t vfc_pb_3200[VFC_PB_3200_PH][VFC_PB_TAPS][2] = {\n")
for p, row in enumerate(taps_3200):
    out.write("    { /* %d */\n" % p)
    for i in range(0, NTAP, 6):
        out.write("        " + " ".join("{%6d, %6d}," % t for t in row[i:i + 6]) + "\n")
    out.write("    },\n")
out.write("};\n\n")
out.write("/* [pair][coset] -> (x, y): every rate's points (vfc.h vfc_rates; pairs\n")
out.write(" * 0-4 are 14400's rings, spec 7.4) */\n")
out.write("const int8_t vfc_pts[VFC_NPAIRS][8][2] = {\n")
for n, row in enumerate(pts):
    out.write("    { " + " ".join("{%3d, %3d}," % p for p in row) + " },  /* %d */\n" % n)
out.write("};\n\n")
out.write("/* [(x + VFC_LIM) / 2][(y + VFC_LIM) / 2] -> the pair of (x, y); 0xFF: no pair's */\n")
out.write("const uint8_t vfc_pair_grid[VFC_LIM + 1][VFC_LIM + 1] = {\n")
for row in grid:
    out.write("    {" + "".join(("\n     " if i and i % 16 == 0 else "") + " 0x%02X," % v for i, v in enumerate(row)) + " },\n")
out.write("};\n\n")
out.write("/* the rates (vfc.h vfc_rate_t); the points' mean power, x^2 + y^2:\n")
for r in rates:
    out.write(" *   %d: %.4f\n" % (r[0], r[11]))
out.write(" * (the unit scaled by sqrt(14400's / the rate's): the same power at every rate) */\n")
out.write("const vfc_rate_t vfc_rates[VFC_NRATES] = {\n")
for r in rates:
    out.write("    { %5d, %d, %d, %2d, %d, %2d, %2d, 0x%04X, %4d, %4d, %5d },\n" % r[:11])
out.write("};\n")
out.write("const vfc_rate_t vfc_3200_14400 = { %5d, %d, %d, %2d, %d, %2d, %2d, 0x%04X, %4d, %4d, %5d };\n" % rate_3200[:11])
