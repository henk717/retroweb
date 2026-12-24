/* The V.42 endpoint's internals shared by v42.c (detection, LAPM, the
 * line bits) and v42_mnp.c (MNP's establishment and frames, the HST link's
 * window and setup): the rings, the user's data and breaks, and what each
 * file calls in the other. Not installed; the v42ec__ names are renamed
 * v90m__i_* in the library like every internal one. */
#ifndef V90D_V42_PRIV_H
#define V90D_V42_PRIV_H
#include <string.h>
#include "v42.h"

/* MNP: the longest LT information that fits an HDLC frame of v42_hdlc.h
 * with the standard header */
#define HDLC_MAX_LT    (V42HDLC_MAX_PAYLOAD - MNP_LT_STD_HDR)

static inline void v42ec__watch_start(v42ec_t *e)
{
    memset(&e->phase.watch, 0, sizeof e->phase.watch);
    e->watch_live = 1;
}

/* the rings */
static inline void ring_reset(v42ec_ring_t *r) { r->head = r->len = 0; }
static inline size_t ring_free(const v42ec_ring_t *r) { return r->size - r->len; }

static inline size_t ring_put(v42ec_ring_t *r, const uint8_t *p, size_t n)
{
    size_t i, w;
    if (n > ring_free(r)) n = ring_free(r);
    w = (r->head + r->len) % r->size;
    for (i = 0; i < n; i++) {
        r->buf[w] = p[i];
        if (++w == r->size) w = 0;
    }
    r->len += n;
    return n;
}

/* longest contiguous run at the head */
static inline const uint8_t *ring_peek(const v42ec_ring_t *r, size_t *n)
{
    size_t c = r->size - r->head;
    *n = r->len < c ? r->len : c;
    return r->buf + r->head;
}

static inline void ring_drop(v42ec_ring_t *r, size_t n)
{
    r->head = (r->head + n) % r->size;
    r->len -= n;
    if (r->len == 0) r->head = 0;
}

static inline size_t ring_get(v42ec_ring_t *r, uint8_t *p, size_t n)
{
    size_t done = 0;
    if (n > r->len) n = r->len;
    while (done < n) {
        size_t c; const uint8_t *s = ring_peek(r, &c);
        if (c > n - done) c = n - done;
        memcpy(p + done, s, c);
        ring_drop(r, c);
        done += c;
    }
    return n;
}

/* the user's data for one uncompressed frame of at most room octets, up to
 * an in-sequence break still to send (LAPM and MNP alike) */
static inline size_t take_user(v42ec_t *e, uint8_t *info, size_t room)
{
    size_t n, limit = e->txr.len;
    if (e->brk_tx_pend && limit > e->brk_tx_after) limit = e->brk_tx_after;
    if (limit > room) limit = room;
    n = ring_get(&e->txr, info, limit);
    if (e->brk_tx_pend) e->brk_tx_after -= n;
    return n;
}

/* breaks */
/* a break received, for the user once everything received before it is
 * in the user's buffer (an in-sequence one) or at once */
static inline void brk_up(v42ec_t *e, int opt, int len10ms)
{
    e->brk_have = 1; e->brk_opt = opt; e->brk_len = len10ms;
    e->brk_after = opt == V42_BRK_NONDESTRUCTIVE_INSEQ ? e->rxr.len : 0;
}

/* an in-sequence break to send, after the data already written */
static inline void brk_pend_inseq(v42ec_t *e, int opt, int len10ms)
{
    e->brk_tx_pend = 1; e->brk_tx_opt = opt; e->brk_tx_len = len10ms;
    e->brk_tx_after = e->txr.len;
}

/* v42.c: the endpoint gone to DISCONNECTED for reason */
void v42ec__finish(v42ec_t *e, int reason);
/* v42.c: the compression the XID agreed (LAPM's fields), for whichever
 * link carries the user's data: LAPM, or MNP-HST after the XID's commit
 * (#66). C-INIT of it; -1 (V42EC_R_COMPRESSION set) when refused, for
 * that link to release */
int    v42ec__comp_start(v42ec_t *e);
/* the user's data for one frame of at most room octets, through the
 * encoder in use (C-FLUSH once nothing more waits) or as it is, up to an
 * in-sequence break still to send */
size_t v42ec__fill(v42ec_t *e, uint8_t *info, size_t room);
/* the encoder has nothing held (an in-sequence break may go) */
int    v42ec__enc_idle(const v42ec_t *e);
/* the link in use has ended, for reason or the endpoint's own
 * (reason_override): DISCONNECTED, and whether what it had acknowledged
 * still goes to the user (rx_left) */
void   v42ec__ended(v42ec_t *e, int reason);
/* what the link in use has acknowledged, through the decoder in use (its
 * stream runs on from frame to frame), into the user's ring as far as it
 * goes. -1: C-ERROR, the rest dropped and the link released */
int    v42ec__drain(v42ec_t *e);
/* nothing of it is left outside the ring */
int    v42ec__drained(v42ec_t *e);
/* one step of the decoder in use: of p[0..n), into the user's ring, *used
 * the octets taken. 1 progress, 0 none (no room, or nothing to do), -1
 * C-ERROR (what it gave before the error is in the ring) */
int    v42ec__decode_step(v42ec_t *e, const uint8_t *p, size_t n, size_t *used);

/* v42_mnp.c: MNP */
int  v42ec__is_lr(const uint8_t *f, int len);
int  v42ec__lr_still_taken(const v42ec_t *e);
int  v42ec__lr_partly_in(const v42ec_t *e);
void v42ec__mnp_pick(v42ec_t *e, const uint8_t *f, int len, int fr);
void v42ec__mnp_sync(v42ec_t *e);
void v42ec__mnp_brk_up(v42ec_t *e);
void v42ec__m5_restart(v42ec_t *e);
void v42ec__mnp_next(v42ec_t *e);
/* v42_mnp.c: the HST link */
int  v42ec__hst_hunting(const v42ec_t *e);
int  v42ec__hst_window(v42ec_t *e, const hst_link_t *L, unsigned ms);
/* v42_mnp.c: HST through the XID (xid_call) */
/* xid_call: UP, committed and our forward channel up (MNP restored, once) */
enum { V42EC_XID_NONE = 0, V42EC_XID_OPEN, V42EC_XID_COMMITTED, V42EC_XID_DECLINED, V42EC_XID_UP };
void v42ec__xid_poll(v42ec_t *e, hst_link_t *L, unsigned ms);

#endif
