/* K56flex's downstream as its client receives it (0.8.0 calling plan C6):
 * one frame of 8 octets from the line back to its scrambled data bits, the
 * inverse of modem/k56enc for a rate, pad, robbed-bit pattern and law.
 *
 * The octets arrive through the network: behind a pad (the facts' model,
 * k56-facts.md "Data": decoded, the magnitude scaled in Q15 and rounded,
 * encoded again by G.711's segment rule) and with the last bit of a robbed
 * symbol forced to 1. A table made at k56dec_init gives, for each octet
 * that can arrive on a robbed or an unrobbed symbol, the point of the
 * constellation that was sent; an octet no point arrives as is taken for
 * the point arriving nearest it (its sign kept). Then k56enc_unframe (line
 * B's) does the frame. The data sign is ours on mu-law and MICA's (1
 * negative) on A-law, as k56enc_set_line (spec K7, Review Focus 4); A-law
 * has no pads and no robbed bits here. Fixed point, no allocation. */
#ifndef V90D_MODEM_K56DEC_H
#define V90D_MODEM_K56DEC_H
#include <stdint.h>
#include "k56enc.h"

typedef struct {
    k56enc_t e;                 /* line B's encoder state, read by k56enc_unframe */
    uint8_t  inv[2][256];       /* octet received -> octet sent: unrobbed, robbed symbol */
    int      ok;                /* a constellation exists for the rate and pad */
} k56dec_t;

/* rate code 1..13, pad 0..2, rbs (bits 0-5: data symbol 0 at cycle place
 * 0), alaw; sign_neg: a data sign bit of 1 is a negative level (A-law's
 * sense; the tests flip it) */
void k56dec_init(k56dec_t *d, int rate, int pad, uint8_t rbs, int alaw, int sign_neg);
/* the linear magnitude (16-bit scale) at which mu-law magnitude index m
 * arrives behind pad (0..2; the model above) */
int32_t k56dec_level(int pad, int m);
/* the bits a frame carries: k56enc_bits */
int  k56dec_bits(const k56dec_t *d);
/* one frame of K56ENC_N octets as received. Returns the bit count (scrambled
 * bits in bits), or -1 when they are not a frame of the constellation */
int  k56dec_frame(k56dec_t *d, const uint8_t *oct, uint8_t *bits);

#endif
