/* A line gone silent under an echo canceller.
 *
 * A stall of the bearer, or a far end gone with its gateway, takes our own
 * echo away with the far end's signal. The canceller goes on subtracting
 * the echo it has learnt, and what it leaves is our own signal, upside
 * down: a receiver behind it takes that for the far end's, decodes it,
 * asks for a retrain, and does not see the call end. So the line itself is
 * watched as well: 12 dB below what data came in at (the echo in it), it is
 * silent, and after LINEGONE_MS of that the receiver is given silence.
 * (Not at once: a lost packet or six is ridden out as it is.) The level data
 * came in at follows the line, but no faster up than by 6 dB in 1.4 s: a
 * loud burst must not leave the line itself 12 dB under it. */
#ifndef LINEGONE_H
#define LINEGONE_H
#include <stdint.h>

#define LINEGONE_MS 100

typedef struct {
    int32_t pw;     /* the line's power, over 64 samples */
    int32_t ref;    /* ... in data mode, slowly followed (up by e in 2 s at most); 0 outside it */
    int32_t n;      /* samples in a row 12 dB below it */
} linegone_t;

/* one sample as the line gave it, before the canceller; data: in data mode.
 * 1 while the line is silent */
static inline int linegone(linegone_t *g, int16_t rx, int data)
{
    int32_t d;
    g->pw += ((int32_t)rx * rx - g->pw) >> 6;
    if (!data) { g->ref = 0; g->n = 0; return 0; }
    if (g->ref == 0) g->ref = g->pw;
    if (g->pw < g->ref >> 4) {
        if (g->n < LINEGONE_MS * 8) { g->n++; return 0; }
        return 1;
    }
    g->n = 0;
    d = g->pw - g->ref;
    if (d > (g->ref >> 2) + (1 << 12)) d = (g->ref >> 2) + (1 << 12);
    g->ref += (d + (1 << 11)) >> 12;
    return 0;
}
#endif
