/* x2's downstream as its client receives it: one frame of 6 octets from the
 * line back to its MD + B scrambled bits (the inverse of modem/x2map's
 * x2map_frame, for one rate index and pad mode), by a slicer.
 *
 * Each octet is taken in the mu-law domain (on an A-law line, XOR 0x2A
 * first: docs/history/x2-facts.md spec X4, the server codes its script as
 * the mu-law-domain octet XOR 0x2A) and sliced, by its linear value, to the
 * nearest level of its position's list as the client receives it:
 *   - the data levels: the bank's received levels (x2map_list's recv; a
 *     pad's octet that arrives one code off its level, x2-facts.md "Pads",
 *     is still nearest to it);
 *   - levels A (the sync segment, the records, the start's first frame):
 *     sent unchanged whatever the pad, so they arrive padded; the slicer
 *     scales them by the pad's gain (0, 3 or 6 dB) and gives back the octet
 *     sent.
 * The sign is the octet's. The frame of levels so found goes through
 * x2map_unframe. The squared distance of each octet from its level is
 * summed (err2, nerr): the decision noise, for the client's rate choice.
 * Fixed point, no allocation. */
#ifndef V90D_MODEM_X2DEMAP_H
#define V90D_MODEM_X2DEMAP_H
#include <stdint.h>
#include "x2map.h"

typedef struct {
    x2map_t m;              /* index, pad_mode, levels_a; last (the differential sign) */
    int     alaw;           /* the line is A-law: octets XOR 0x2A into the mu-law domain */
    int64_t err2;           /* sum of squared slicing errors (linear, 16-bit scale) */
    int32_t nerr;           /* octets in it */
} x2demap_t;

/* last positive (the first sync frame, or after a rate change's scrambler
 * reset); index 1..15, pad_mode 0..2, levels_a 0 or 1 */
void x2demap_init(x2demap_t *d, int index, int pad_mode, int levels_a, int alaw);
/* the next frame's levels (the owner may change these between frames;
 * last carries on) */
void x2demap_set(x2demap_t *d, int index, int pad_mode, int levels_a);
/* the bits of one frame (x2map_bits(&d->m) of them, scrambled) from its 6
 * octets as received. Returns the number of bits, or -1 when the levels
 * found are not a frame of the bank (their digits past B bits) or the bank
 * does not exist. */
int  x2demap_frame(x2demap_t *d, const uint8_t oct[X2MAP_N], uint8_t *bits);
/* the received level nearest to the mu-law-domain octet o at position pos,
 * as x2demap_frame takes it (the octet of the level, the sign o's); e2 gets
 * the squared distance. For the owner's single-octet checks. */
uint8_t x2demap_level(const x2demap_t *d, int pos, uint8_t o, int64_t *e2);
/* the smallest distance between two neighbouring received levels of the
 * bank of index and pad_mode, linear (16-bit scale); 0 for no bank */
int32_t x2demap_dmin(int index, int pad_mode);

#endif
