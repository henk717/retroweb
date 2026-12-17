/* x2's retrain, the server's part. See x2rt.h.
 *
 * The steps and their timing are spec X1 (the clean-room spec of
 * 2026-11-30, from the I-modem's own retrain watched in emulation): V.90's
 * Phase 2 tones in the digital modem's role (9.2.1.1.3: our reversal 40 ms
 * after the analogue modem's), its L1, and the x2 marker on 2400 Hz in
 * place of INFO1a. No code of anyone's. */
#include <string.h>
#include "x2rt.h"

/* the marker frame (p2ans_x2_info_frame): 7 bits and the CRC after the sync */
#define MK_PAYLOAD (7 + 16)
/* from a frame's start at our input to its DPSK_EV_FRAME: 2 + 4 + 8 + 23
 * bits at 600 bit/s and the receiver's own delay (as p2ans' X2_FRAME_SPAN) */
#define MK_SPAN ((2 + 4 + 8 + MK_PAYLOAD) * 40 / 3 + 40)

static void go(x2rt_t *r, x2rt_state s) { r->state = s; }

static void fail(x2rt_t *r, int err)
{
    r->error = err;
    dpsktx_off(&r->tx);
    go(r, X2RT_FAILED);
}

void x2rt_init(x2rt_t *r, int16_t level, int rtd, int ours)
{
    memset(r, 0, sizeof *r);
    r->ours = ours; r->rtd = rtd < 0 ? 0 : rtd; r->level = level;
    r->rev1_at = r->rev2_at = r->our_rev = r->l1_at = -1;
    r->marker = -1;
    dpsktx_init(&r->tx, DPSK_FC_B, level, 0);       /* Tone B: no guard tone (V.34 10.1.2.2) */
    dpskrx_init(&r->rx, DPSK_FC_A);                 /* the client's Tone A, with its guard */
    probetx_init(&r->ptx, level);
    go(r, X2RT_SIL);
}

int x2rt_marker(const x2rt_t *r) { return r->state == X2RT_DONE ? r->marker : -1; }

int16_t x2rt_tick(x2rt_t *r, int16_t rx)
{
    int ev = dpskrx_tick(&r->rx, rx);
    int16_t out;
    r->t++;
    switch (r->state) {
    case X2RT_SIL:
        if (r->t >= X2RT_SIL_N) { dpsktx_on(&r->tx); r->tb_at = r->t; go(r, X2RT_WAIT_REV1); }
        break;
    case X2RT_WAIT_REV1:
        if (ev & DPSK_EV_REVERSAL) {
            /* its reversal was at our port DPSK_RX_REV_DELAY ago: ours on
             * the line 40 ms after it */
            r->rev1_at = r->t - DPSK_RX_REV_DELAY;
            r->our_rev = r->rev1_at + X2RT_REV_DELAY - DPSK_TX_DELAY;
            if (r->our_rev <= r->t) r->our_rev = r->t + 1;
            go(r, X2RT_TONEB);
        } else if (r->t - r->tb_at > X2RT_T_REV1 + r->rtd) {
            fail(r, X2RT_ERR_REV1);
        }
        break;
    case X2RT_TONEB:
        if (r->t >= r->our_rev) { dpsktx_reverse(&r->tx); go(r, X2RT_REV_TAIL); }
        break;
    case X2RT_REV_TAIL:
        if (r->t >= r->our_rev + X2RT_TAIL_N) { dpsktx_off(&r->tx); go(r, X2RT_WAIT_REV2); }
        break;
    case X2RT_WAIT_REV2:
        if (r->l1_at < 0 && (ev & DPSK_EV_REVERSAL)) {
            r->rev2_at = r->t - DPSK_RX_REV_DELAY;
            r->l1_at = r->rev2_at + X2RT_L1_DELAY;
            if (r->l1_at <= r->t) r->l1_at = r->t + 1;
        } else if (r->l1_at < 0 && r->t - r->our_rev > X2RT_T_REV2) {
            fail(r, X2RT_ERR_REV2);
            break;
        }
        if (r->l1_at >= 0 && r->t >= r->l1_at) {
            /* the marker's receiver from L1 on (L1 has nothing at 2400 Hz) */
            dpskrx_init(&r->rx, DPSK_FC_A);
            dpskrx_expect(&r->rx, MK_PAYLOAD);
            probetx_init(&r->ptx, r->level);
            go(r, X2RT_L1);
        }
        break;
    case X2RT_L1:
        if (r->t >= r->l1_at + X2RT_L1_N) { r->until = r->t + X2RT_MARK_WIN; go(r, X2RT_MARKER); }
        break;
    case X2RT_MARKER:
        if (ev & DPSK_EV_FRAME) {
            int k, m = 0;
            if (r->rx.fill != 0xf) break;           /* the frame's fill, 1111 */
            for (k = 0; k < 7; k++) m |= r->rx.frame[k] << k;
            r->marker = m;
            if (m == X2RT_BODY) go(r, X2RT_DONE); else fail(r, X2RT_ERR_BODY);
        } else if (r->t > r->until + MK_SPAN) {
            fail(r, X2RT_ERR_MARKER);
        }
        break;
    default:
        break;
    }
    out = dpsktx_tick(&r->tx);
    if (r->state == X2RT_L1 && r->t >= r->l1_at) out = probetx_tick(&r->ptx, 1);
    return out;
}
