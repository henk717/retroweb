/* x2 records: the server's record and the client's MP, both directions
 * (docs/history/x2-facts.md, "Records"). Bits are one per byte (0/1),
 * element 0 first in time, as in info.h.
 *
 * A record: 17 ones and a zero (the sync); each 16-bit word LSB first,
 * followed by a zero; then the CRC-16 of the word bits alone (not the
 * zeros), LSB first: info_crc()'s CRC-16 (register from FFFF, polynomial
 * 0x8408 reflected, no final inversion; bit 0 sent first). The caller pads
 * a record to its frames. */
#ifndef V90D_MODEM_X2REC_H
#define V90D_MODEM_X2REC_H
#include <stdint.h>

#define X2REC_SYNC_BITS 18
#define X2REC_BITS(nw) (X2REC_SYNC_BITS + 17 * (nw) + 16)
#define X2REC_SHORT 0       /* x2rec_parse: fewer bits than the record needs */
#define X2REC_BAD (-1)      /* x2rec_parse: sync, a separator or the CRC wrong */

/* The record of nw words w into bits (X2REC_BITS(nw) of them), word 0's
 * bit 15 (the acknowledge) set when ack, cleared otherwise. Returns the
 * number of bits. */
int x2rec_build(const uint16_t *w, int nw, int ack, uint8_t *bits);

/* A record of nw words from n bits that start with its sync: nw, the words
 * in w; X2REC_SHORT when n < X2REC_BITS(nw); X2REC_BAD when it does not
 * check out */
int x2rec_parse(const uint8_t *bits, int n, uint16_t *w, int nw);

/* The server's record, word 0, from its fields (spec X2; x2-facts.md
 * "Records"): bits 2-5 the highest downstream index allowed (ceiling),
 * 6-9 the highest V.34 upstream N the client may send (12: 28800, 13:
 * 31200), 12 its 64-state trellis, 13 its non-linear encoder, 14 its
 * expanded shaping, 15 the acknowledge; 0-1 and 10-11 zero. The I-modem's
 * F37C is (15, 13, 1, 1, 1, 1). */
static inline uint16_t x2rec_w0(int ceiling, int up_n, int t64, int nonlin, int expanded, int ack)
{
    return (uint16_t)(((unsigned)(ceiling & 15) << 2) | ((unsigned)(up_n & 15) << 6) | ((unsigned)(t64 != 0) << 12)
                      | ((unsigned)(nonlin != 0) << 13) | ((unsigned)(expanded != 0) << 14) | ((unsigned)(ack != 0) << 15));
}
/* ... its upstream N */
static inline int x2rec_w0_up_n(uint16_t w0) { return (w0 >> 6) & 15; }
/* word 1 naming indices 1..max_index (1..15): bit n - 1 for index n. The
 * emulated Courier does not take it as a cap (x2-facts.md "Our record's
 * word 1"): our record keeps 7FFF */
static inline uint16_t x2rec_w1_cap(int max_index)
{
    return (uint16_t)((1u << (max_index < 1 ? 1 : max_index > 15 ? 15 : max_index)) - 1u);
}

/* The client's MP (4 words; "Records", the table of fields) */
typedef struct { uint16_t w0, w1, w2, w3; } x2_mp_t;

/* the highest downstream rate index accepted */
static inline int x2_mp_rate(uint16_t w0) { return (w0 >> 2) & 15; }
/* the digital pad measured: 0 none, 1 3 dB, 2 6 dB */
static inline int x2_mp_pad(uint16_t w0) { return (w0 >> 11) & 15; }
/* the acknowledge (MP') */
static inline int x2_mp_ack(uint16_t w0) { return (w0 >> 15) & 1; }
/* the number of downstream signs, MD */
static inline int x2_mp_md(uint16_t w3) { return (w3 >> 8) & 0xff; }

#endif
