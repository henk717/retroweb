/* The frame of V.90's and V.92's start-up sequences, written and read:
 * 17 ones of frame sync, then 16-bit words each preceded by a start bit 0,
 * the last word being the CRC (v90_crc_step). What fill follows is each
 * Recommendation's own (v90_seq.c, where these are, and v92/v92_seq.c; no
 * one else includes this). A "word" call always accounts for exactly 16
 * information bits. */
#ifndef V90D_V90_FRAME_H
#define V90D_V90_FRAME_H
#include <stdint.h>

/* the writer: one bit a byte, the CRC over the information bits */
typedef struct { uint8_t *b; int n; uint16_t crc; } v90_wr_t;
void v90_w_head(v90_wr_t *w, uint8_t *bits);            /* starts w: the frame sync */
void v90_w_raw(v90_wr_t *w, unsigned v, int nbits);     /* bits outside the CRC, bit 0 of v first */
void v90_w_info(v90_wr_t *w, unsigned v, int nbits);    /* information bits */
void v90_w_start(v90_wr_t *w);
void v90_w_word(v90_wr_t *w, unsigned v);               /* start bit and 16 information bits */
void v90_w_crc(v90_wr_t *w);                            /* start bit and CRC */

/* the reader: err the first error (V90_ERR_*), after which nothing is read */
typedef struct { const uint8_t *b; int n, pos; uint16_t crc; int err; } v90_rd_t;
void     v90_r_head(v90_rd_t *r, const uint8_t *bits, int n);   /* starts r: the frame sync */
unsigned v90_r_info(v90_rd_t *r, int nbits);
void     v90_r_fixed(v90_rd_t *r, int val, int nbits);  /* nbits bits all equal to val (start and
                                                           fill bits, frame sync) */
void     v90_r_start(v90_rd_t *r);
unsigned v90_r_word(v90_rd_t *r);
int      v90_r_crc(v90_rd_t *r);                        /* start bit and CRC: 0 or the error */

#endif
