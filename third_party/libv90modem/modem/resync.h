/* The resync rules the link supervisor's two V.34 receivers share: V.34's,
 * either role (sup34.c, v34dx.c), and the V.90 / V.92 digital modem's
 * upstream (sup90d.c, p34d.c). When the error watch raises an alarm, or the
 * host reports a slip of its bearer: is the first answer a renegotiation at
 * the same ceilings (a resync, whose B1 starts the decoder in step again:
 * what a slip needs), or the drop of the rate?
 *
 * The rules decide and write the note (supnote.h); the engine acts: its
 * frames_reneg at RESYNC_GO, its rate_down at RESYNC_DROP. Its state stays
 * in the engine's own struct, which a resync_t points into for the call. */
#ifndef V90D_MODEM_RESYNC_H
#define V90D_MODEM_RESYNC_H
#include <stdint.h>
#include "callev.h"
#include "supnote.h"
#include "v34up.h"

#define RESYNC_MS 2500              /* the error watch within this of data mode back from a resync: a drop;
                                       later, a renegotiation at the same ceilings first (a slip?) */
/* the engine's up_flags2 */
#define RESYNC_ON       0x01        /* the renegotiation of ours under way is the error watch's first
                                       answer, at the same ceilings (a slip?); cause rx_errors, its
                                       time-out as a drop's */
#define RESYNC_ENTRY    0x02        /* data mode came back from a resync of ours (bits 2:3: the resyncs
                                       running, each soon after the last: RESYNC_RUN; bits 4:5: resyncs
                                       in a row that took a run judged a slip's (0.8.0 F19 review;
                                       resync_slip), each after one that relapsed (a resync left quiet
                                       for RESYNC_MS starts the count afresh), RESYNC_RUN at most
                                       before the drop) */
#define RESYNC_COUNTS   0x3C        /* ... bits 2:5 */
#define RESYNC_RUN      3
#define RESYNC_GAP_MS   5000
#define RESYNC_HOLE_SLACK 32        /* resync_slip: a slip's run begins at the hole's start: up to this many
                                       symbols after it (the error rising as the fill ends), */
#define RESYNC_HOLE_LEAD  64        /* ... or up to this many before (zpw sees the hole some 2 x 16
                                       symbols late: measured 28 to 36 in test_slips). A hole inside
                                       a run that was already going (a burst's) is no slip's */
#define RESYNC_BYP_BURST 4          /* resyncs for slips where the rules drop: this many at once, */
#define RESYNC_BYP_EVERY_MS 4000    /* ... one more back every this (15 a minute: slips every 5 s
                                       hold; a backstop under RESYNC_RUN; and the limit: a stream
                                       of slip-like runs this often is kept, resync_slip) */
#define RESYNC_SLIP_HOST_MS 400     /* a run that follows a host's report and lasts this is a slip's (bursts of up to
                                       0.25 s with reports every 0.1 s brought a resync each;
                                       it waits for the run to outlast them) */
#define RESYNC_HOST_BURST 2         /* resyncs a host's reports bring: this many at once, */
#define RESYNC_HOST_EVERY_MS 5000   /* ... one more back every this */
#define RESYNC_SLIP_WAIT_MS 250     /* the run beginning within this of the reported slip's sample (the equaliser's
                                       delay, a host's count a little late), else the report lapses */

typedef struct {
    const v34up_t *up;
    supnote_t *note;
    uint32_t   now, t;              /* the engine's clock; samples in its state (data mode) */
    uint32_t   slip_at;             /* the host's slip report: from this sample on, */
    uint8_t   *slip_on;             /* ... waiting for its confirmation */
    uint8_t   *flags2;              /* the engine's up_flags2 */
    uint32_t  *byp_at, *host_at;    /* v34up_budget's: RESYNC_BYP_*, RESYNC_HOST_* */
    uint8_t   *byp_used, *host_used;
    int        sym_rate;
} resync_t;

enum { RESYNC_NONE, RESYNC_GO, RESYNC_DROP };

int resync_slip(const resync_t *r);
/* the error watch's alarm; inrow: its bad symbols in a row. RESYNC_GO or
 * RESYNC_DROP */
int resync_alarm(resync_t *r, int32_t inrow);
/* each data symbol while the host's slip report waits. RESYNC_GO or
 * RESYNC_NONE */
int resync_host(resync_t *r);

/* up_flags2 as data mode comes back: after a resync, when, for the error
 * watch's next alarm */
static inline uint8_t resync_back(uint8_t flags2)
{
    return (uint8_t)((flags2 & RESYNC_ON) ? (RESYNC_ENTRY | (flags2 & RESYNC_COUNTS)) : 0u);
}
#endif
