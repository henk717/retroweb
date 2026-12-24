/* MNP class 5. Independent continuous streams for the two directions. */
#ifndef V90D_MNP5_H
#define V90D_MNP5_H
#include <stddef.h>
#include <stdint.h>

typedef struct {
    uint8_t symbol[256], rank[256], freq[256];
    uint32_t bits;
    unsigned nbits, run, repeat;
    uint8_t last, dirty;
    unsigned long in, out;
} mnp5_t;

void mnp5_init(mnp5_t *s);
/* Append to out[*len..cap). Return input consumed, or for flush, 1 when done. */
size_t mnp5_encode(mnp5_t *s, const uint8_t *p, size_t n, uint8_t *out, size_t cap, size_t *len);
int mnp5_flush(mnp5_t *s, uint8_t *out, size_t cap, size_t *len);
/* Set used and len. With pending output, may be called without input.
 * A negative return ends the stream. */
int mnp5_decode(mnp5_t *s, const uint8_t *p, size_t n, size_t *used,
                uint8_t *out, size_t cap, size_t *len);
int mnp5_pending(const mnp5_t *s);
#endif
