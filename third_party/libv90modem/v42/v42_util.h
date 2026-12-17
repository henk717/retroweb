/* Small integer helpers shared by the V.42 and MNP sources (mnp.c,
 * mnp_frame.c, v42_lapm.c), one copy of each. */
#ifndef V90D_V42_UTIL_H
#define V90D_V42_UTIL_H

static inline int imin(int a, int b) { return a < b ? a : b; }

static inline int clampi(int v, int lo, int hi) { return v < lo ? lo : v > hi ? hi : v; }

#endif
