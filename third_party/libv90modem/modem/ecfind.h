/* Where has our echo gone? In data mode the echo cancellers do not adapt; an
 * echo that moves (a packet network's jitter buffer) is no longer cancelled,
 * though its shape is as it was. The canceller's estimate of it, correlated
 * with what is received, has a peak where the echo is now: the far end's
 * signal, some 25 dB louder than a typical echo, is the noise, and takes a
 * second or so to average out. Fixed-point, no allocation. */
#ifndef V90D_MODEM_ECFIND_H
#define V90D_MODEM_ECFIND_H
#include <stdint.h>

#define ECF_SPAN 320            /* searches this many samples (40 ms) earlier and later; a multiple of ECF_BLK */
#define ECF_LAGS (2 * ECF_SPAN + 1)
#define ECF_BLK  64             /* samples correlated at a time, a 64th of the lags each tick */
#define ECF_HIST 1024           /* >= ECF_LAGS + 2 ECF_BLK; a power of two, as ECF_YHIST */
#define ECF_YHIST 512           /* >= ECF_SPAN + 2 ECF_BLK */
#define ECF_NEED (ECF_LAGS + ECF_BLK - 1)  /* samples of the estimate the first block reads, back from upto */
#define ECF_NEED_Y (ECF_SPAN + ECF_BLK)    /* ... and of what was received (both while from is older) */

typedef struct {
    int16_t  e[ECF_HIST + ECF_BLK];     /* estimate, halved (ecfind_half); its first block again
                                           at the end (what ecfind_keep put: halved only, and
                                           not copied, until ecfind_start) */
    int16_t  y[ECF_YHIST];      /* received, all but this echo cancelled, halved (the same) */
    uint32_t pos;               /* samples put */
    uint32_t upto;              /* the block being correlated ends before this one */
    uint32_t from;              /* the first place whose estimate is in the history: a lag
                                   whose block of it would begin before is left out of that
                                   block (ecfind_start: all of ECF_HIST is) */
    int      on, lag;           /* running; lags of the block done so far */
    int32_t  n;                 /* samples correlated over every lag */
    int64_t  ee;                /* the estimate's energy over them */
    int64_t  c[ECF_LAGS];       /* echo ECF_SPAN samples earlier .. later */
} ecfind_t;


void ecfind_start(ecfind_t *f);
/* Each sample: what the canceller took out, and that plus what was left. */
void ecfind_put(ecfind_t *f, int32_t e, int32_t y);

/* halved, and within +-ECF_HALF_MAX: eight products then fit an int32 */
#define ECF_HALF_MAX 16383
static inline int16_t ecfind_half(int32_t v)
{
    v >>= 1;
    return (int16_t)(v > ECF_HALF_MAX ? ECF_HALF_MAX : v < -ECF_HALF_MAX ? -ECF_HALF_MAX : v);
}
/* ecfind_put where it is not searching (!f->on), for less (0.9.0, #32: the
 * search's cost on every sample of V.34 data mode): the history alone,
 * halved, and within +-ECF_HALF_MAX only where the half is not an int16;
 * ecfind_start puts the rest within it and copies the first block, which
 * gives the history ecfind_put would have */
static inline void ecfind_keep(ecfind_t *f, int32_t e, int32_t y)
{
    uint32_t i = f->pos;
    int32_t he = e >> 1, hy = y >> 1;
    if ((uint32_t)(he + 32768) > 65535u) he = he < 0 ? -ECF_HALF_MAX : ECF_HALF_MAX;
    if ((uint32_t)(hy + 32768) > 65535u) hy = hy < 0 ? -ECF_HALF_MAX : ECF_HALF_MAX;
    f->e[i & (ECF_HIST - 1)] = (int16_t)he;
    f->y[i & (ECF_YHIST - 1)] = (int16_t)hy;
    f->pos = i + 1;
}

/* The peak, among lags lo .. hi samples later than the estimate (negative:
 * earlier): where, how far it stands out (0.1 of the RMS of the lags not
 * within ECF_NEAR of it), and its height, in 1/16 of the estimate's own. */
#define ECF_NEAR 6
typedef struct { int at; int z10; int gain16; } ecfind_peak_t;
void ecfind_peak(const ecfind_t *f, int lo, int hi, ecfind_peak_t *p);

/* The estimate's power over the samples correlated. */
int64_t ecfind_power(const ecfind_t *f);

/* What the search says so far. Moved: *d samples later. hint, when not 0:
 * where it is likely to be if it moved (a slot of that length filled in what
 * we received: a jitter buffer that grew by it, or a packet lost); weighed
 * against where it was alone, it needs to stand out less than anywhere. */
enum { ECF_OPEN, ECF_MOVED, ECF_STAYED };
#define ECF_MOVE 2              /* an echo that moved no more than this has not moved */
int  ecfind_verdict(const ecfind_t *f, int hint, int *d);

#endif
