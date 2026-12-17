/* x2's retrain, the server's part (spec X1; docs/history/x2-facts.md
 * "Retrain"): from the client's Tone A (or, with
 * V90M_OPT_X2_SERVER_RETRAIN, from our own decision) to its retrain marker.
 * The tones follow V.90's digital and analogue roles, not caller and
 * answerer: the client (the analogue modem) sends Tone A, 2400 Hz with its
 * 1800 Hz guard tone; we (the digital modem) send Tone B, 1200 Hz.
 *
 *   X2RT_SIL        70 ms of silence (560 samples of 0), then Tone B at the
 *                   level given (our Phase 2's)
 *   X2RT_WAIT_REV1  Tone B, until the client's Tone A reversal (it reverses
 *                   once our Tone B has been there 50 ms); X2RT_T_REV1 from
 *                   Tone B's start plus the round trip
 *   X2RT_TONEB      Tone B on to our reversal, 40 ms after the client's at
 *                   our port (V.90 9.2.1.1.3; timed from what we heard)
 *   X2RT_REV_TAIL   10 ms of Tone B after it, then silence
 *   X2RT_WAIT_REV2  silent, until the client's second reversal (X2RT_T_REV2)
 *   X2RT_L1         14 ms after it at our port, our 160 ms L1 (the start-up
 *                   probe, V.34 10.1.2.4)
 *   X2RT_MARKER     silent: the client's marker, an INFO frame of 7 bits at
 *                   600 bit/s DPSK as at the start-up but on the 2400 Hz
 *                   carrier, beginning within 800 ms after our L1 ended.
 *                   Body 0x69 (high carrier, first index 4, 3200 baud;
 *                   second 6, PCM): X2RT_DONE. Any other body (0x4d, the
 *                   start-up's, which the I-modem clears down on): X2RT_FAILED.
 *   X2RT_DONE / X2RT_FAILED  silent
 *
 * No INFO0 goes either way: the start-up's hold. The owner (x2d) runs Phase
 * 3 and 4 afresh after X2RT_DONE. One received linear sample in (our echo
 * cancelled), one linear sample out. Fixed-point, no allocation. */
#ifndef V90D_MODEM_X2RT_H
#define V90D_MODEM_X2RT_H
#include <stdint.h>
#include "dpsk.h"
#include "probe.h"

#define X2RT_SIL_N      560     /* 70 ms */
#define X2RT_REV_DELAY  320     /* ours after the client's first, at our port: 40 ms */
#define X2RT_TAIL_N     80      /* Tone B after our reversal: 10 ms */
#define X2RT_L1_DELAY   112     /* our L1 after the client's second reversal: 14 ms */
#define X2RT_L1_N       1280    /* 160 ms */
#define X2RT_MARK_WIN   6400    /* a marker frame may begin until 800 ms after L1 */
/* our bounds [OURS]: the client's first reversal within 2000 ms of our Tone
 * B's start plus the round trip; its second within 2000 ms of our reversal */
#define X2RT_T_REV1     16000
#define X2RT_T_REV2     16000
#define X2RT_BODY       0x69    /* the retrain's marker body (spec X1) */

typedef enum {
    X2RT_SIL, X2RT_TONEB, X2RT_WAIT_REV1, X2RT_REV_TAIL, X2RT_WAIT_REV2, X2RT_L1, X2RT_MARKER,
    X2RT_DONE, X2RT_FAILED
} x2rt_state;

enum {
    X2RT_OK = 0,
    X2RT_ERR_REV1,      /* no first reversal in time */
    X2RT_ERR_REV2,      /* no second reversal in time */
    X2RT_ERR_MARKER,    /* no marker frame in its window */
    X2RT_ERR_BODY       /* a marker whose body is not 0x69 */
};

typedef struct {
    x2rt_state state;
    int        error;
    int        ours;            /* 1: we began it (the option) */
    int        rtd;             /* round trip, samples */
    int16_t    level;
    int32_t    t;               /* samples since x2rt_init */
    int32_t    tb_at;           /* Tone B's start */
    int32_t    rev1_at, rev2_at;    /* the client's reversals at our port (t), -1 none */
    int32_t    our_rev;         /* t of our reversal's command */
    int32_t    l1_at;           /* t of our L1's first sample */
    int32_t    until;           /* X2RT_MARKER: a frame's last chance to begin */
    int        marker;          /* the body received, -1 none */
    dpsktx_t   tx;
    dpskrx_t   rx;
    probetx_t  ptx;
} x2rt_t;

/* ours: 1 when we start it (V90M_OPT_X2_SERVER_RETRAIN), else the client's
 * Tone A began it; level: our Phase 2 level (Tone B's, L1's); rtd: the
 * start-up's round trip in samples */
void    x2rt_init(x2rt_t *r, int16_t level, int rtd, int ours);
/* one received sample in (linear, our echo cancelled), one sample out */
int16_t x2rt_tick(x2rt_t *r, int16_t rx);
/* the 7 bits of the marker in X2RT_DONE, else -1 */
int     x2rt_marker(const x2rt_t *r);

#endif
