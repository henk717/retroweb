/* V.42 endpoint: detection phase, LAPM over HDLC, V.42 bis, async fallback.
 * See v42.h. Clause numbers refer to ITU-T V.42 (03/2002) unless they say
 * V.42 bis. */
#include <string.h>
#include "../modem/compiler.h"
#include "v42_priv.h"

#define PREAMBLE_FLAGS 16    /* flags sent ahead of the first frame (8.3.2.1 NOTE 2) */
#define FLAGS_SEEN     3     /* "continuous flags" that start the protocol phase */
/* The same for an answerer on a fast line before any ODP, with no frame
 * yet. A USR Courier V.92 caller (3453C) that will still send the ODP opens
 * its data with a stuck transmit buffer, six octets over and over, up to
 * five of them flags and the sixth an abort. 32 flags in a row are not that,
 * nor a buffer four times as long: 7 ms at 34667 bit/s, 18 ms at 14400. At
 * 300 bit/s they would take 0.85 s, and the buffer has been seen with V.92's
 * PCM upstream only: FLAGS_SEEN there. */
#define FLAGS_ALONE    32
#define FAST_RX_BPS    14400 /* a known receive rate from here up is a fast line's */
#define ADP_MIN        10    /* 7.2.1.3: ADP at least ten times */
/* Originator, after the ADP: line bits of flags to send while the answerer
 * may still be finishing its ten ADPs and not yet listening for frames. Cut
 * short as soon as its flags arrive. Ten ADPs are at most 520 bits. */
#define ORIG_WAIT_BITS 600
/* MNP: the longest LR body the start-stop hunter takes (an LI is at most
 * 254, mnp_lr_parse reads no extended one) */
#define LR_MAX_BODY    255
/* MNP in framing 3: an LT of MNP_MAX_N401 octets (mnp.n401 256 is accepted
 * whatever the build) with the standard header and FCS-16 fits the HDLC
 * receiver's longest frame; a smaller V42_MAX_N401 would drop the far end's
 * long LTs as too long */
#if V42HDLC_MAX_FRAME < MNP_MAX_BODY + 2
#error "V42_MAX_N401 must be at least 256 (MNP_MAX_N401) for MNP in HDLC"
#endif
/* MNP: busy below k x N401 octets free (mnp.h): never all the time */
typedef char v42ec_rxbuf_mnp[V42EC_RXBUF > MNP_MAX_K * MNP_MAX_N401 ? 1 : -1];

/* ------------------------------------------------------------------ setup */
#define T400_DEFAULT_MS 750

void v42ec_cfg_default(v42ec_cfg_t *cfg, int originator)
{
    memset(cfg, 0, sizeof *cfg);
    cfg->originator = originator ? 1 : 0;
    cfg->detect = 1;
    cfg->fallback = 1;
    cfg->t400_ms = T400_DEFAULT_MS;
    cfg->establish_ms = 30000;
    cfg->comp_policy = V42COMP_AUTO;
    v42lapm_cfg_default(&cfg->lapm);
    cfg->lapm.comp_tx = cfg->lapm.comp_rx = 1;
    cfg->lapm.comp_p1 = V42COMP_MAX_CODEWORDS < 2048 ? V42COMP_MAX_CODEWORDS : 2048;
    cfg->lapm.comp_p2 = 32;
    cfg->lapm.v44_tx = cfg->lapm.v44_rx = 1;
    cfg->lapm.v44_p1_tx = cfg->lapm.v44_p1_rx = V44COMP_MAX_CODEWORDS < 2048 ? V44COMP_MAX_CODEWORDS : 2048;
    cfg->lapm.v44_p2_tx = cfg->lapm.v44_p2_rx = V44COMP_MAX_STRING;
    cfg->lapm.v44_p3_tx = cfg->lapm.v44_p3_rx = V44COMP_MAX_HISTORY < 4096 ? V44COMP_MAX_HISTORY : 4096;
    /* (offered: 4096; taken from a command: up to V42LAPM_V44_P3_TAKE, owner D-F4) */
    cfg->mnp.enable = 0;
    mnp_cfg_default(&cfg->mnp.link);
}

/* what LAPM takes from a caller's XID, the codec must hold */
typedef char v42_p3_take_check[V42LAPM_V44_P3_TAKE <= V44COMP_MAX_HISTORY ? 1 : -1];

enum { T400_HOLD_LR = 1, T400_HOLD_ODP };
/* Two more 10-bit characters with up to 22 marks each take at most
 * 64 bits, within 5 ms at 14400 bit/s and above. */
#define ODP_HOLD_MS 5

/* --------------------------------------------- the compression procedures */
/* What the endpoint asks of the procedure in use (comp_alg): one entry for
 * V.42 bis, V.44 and MNP5, each on its member of the enc and dec unions */
typedef struct {
    int    (*enc_init)(v42ec_t *e);     /* C-INIT, our encoder, and its policy */
    int    (*dec_init)(v42ec_t *e);     /* C-INIT, our decoder */
    size_t (*encode)(v42ec_t *e, const uint8_t *in, size_t inlen,
                     uint8_t *out, size_t outmax, size_t *outlen);
    int    (*flush)(v42ec_t *e, uint8_t *out, size_t outmax, size_t *outlen);
    size_t (*enc_pending)(const v42ec_t *e);
    /* receive room a decode needs: V.42 bis one string (P2), V.44 any */
    size_t (*dec_room)(const v42ec_t *e);
    int    (*decode)(v42ec_t *e, const uint8_t *in, size_t inlen, size_t *used,
                     uint8_t *out, size_t outmax, size_t *outlen);
    int    (*dec_pending)(const v42ec_t *e);
    void   (*enc_counts)(const v42ec_t *e, unsigned long *in, unsigned long *out);
    void   (*dec_counts)(const v42ec_t *e, unsigned long *in, unsigned long *out);
} comp_ops_t;

/* V.42 bis */
static int bis_enc_init(v42ec_t *e)
{
    if (v42comp_enc_init(&e->enc.bis, e->l.lapm.comp_n2, e->l.lapm.comp_n7) != 0) return -1;
    v42comp_enc_policy(&e->enc.bis, e->cfg.comp_policy);
    return 0;
}
static int bis_dec_init(v42ec_t *e)
{
    return v42comp_dec_init(&e->dec.bis, e->l.lapm.comp_n2, e->l.lapm.comp_n7);
}
static size_t bis_encode(v42ec_t *e, const uint8_t *in, size_t inlen, uint8_t *out, size_t outmax, size_t *outlen)
{
    return v42comp_encode(&e->enc.bis, in, inlen, out, outmax, outlen);
}
static int bis_flush(v42ec_t *e, uint8_t *out, size_t outmax, size_t *outlen)
{
    return v42comp_flush(&e->enc.bis, out, outmax, outlen);
}
static size_t bis_enc_pending(const v42ec_t *e) { return v42comp_enc_pending(&e->enc.bis); }
static size_t bis_dec_room(const v42ec_t *e) { return e->dec.bis.d.n7; }
static int bis_decode(v42ec_t *e, const uint8_t *in, size_t inlen, size_t *used,
                      uint8_t *out, size_t outmax, size_t *outlen)
{
    return v42comp_decode(&e->dec.bis, in, inlen, used, out, outmax, outlen);
}
static int bis_dec_pending(const v42ec_t *e) { return v42comp_dec_pending(&e->dec.bis); }
static void bis_enc_counts(const v42ec_t *e, unsigned long *in, unsigned long *out)
{
    *in = e->enc.bis.in_chars; *out = e->enc.bis.out_octets;
}
static void bis_dec_counts(const v42ec_t *e, unsigned long *in, unsigned long *out)
{
    *in = e->dec.bis.in_octets; *out = e->dec.bis.out_chars;
}

/* V.44 */
static int v44_enc_init(v42ec_t *e)
{
    const v42lapm_t *l = &e->l.lapm;
    if (v44comp_enc_init(&e->enc.v44, l->v44_n2_tx, l->v44_n7_tx, l->v44_n8_tx) != 0) return -1;
    v44comp_enc_policy(&e->enc.v44, e->cfg.comp_policy);
    return 0;
}
static int v44_dec_init(v42ec_t *e)
{
    const v42lapm_t *l = &e->l.lapm;
    return v44comp_dec_init(&e->dec.v44, l->v44_n2_rx, l->v44_n7_rx, l->v44_n8_rx);
}
static size_t v44_encode(v42ec_t *e, const uint8_t *in, size_t inlen, uint8_t *out, size_t outmax, size_t *outlen)
{
    return v44comp_encode(&e->enc.v44, in, inlen, out, outmax, outlen);
}
static int v44_flush(v42ec_t *e, uint8_t *out, size_t outmax, size_t *outlen)
{
    return v44comp_flush(&e->enc.v44, out, outmax, outlen);
}
static size_t v44_enc_pending(const v42ec_t *e) { return v44comp_enc_pending(&e->enc.v44); }
static size_t byte_room(const v42ec_t *e) { (void)e; return 1; }
static int v44_decode(v42ec_t *e, const uint8_t *in, size_t inlen, size_t *used,
                      uint8_t *out, size_t outmax, size_t *outlen)
{
    return v44comp_decode(&e->dec.v44, in, inlen, used, out, outmax, outlen);
}
static int v44_dec_pending(const v42ec_t *e) { return v44comp_dec_pending(&e->dec.v44); }
static void v44_enc_counts(const v42ec_t *e, unsigned long *in, unsigned long *out)
{
    *in = e->enc.v44.in_chars; *out = e->enc.v44.out_octets;
}
static void v44_dec_counts(const v42ec_t *e, unsigned long *in, unsigned long *out)
{
    *in = e->dec.v44.in_octets; *out = e->dec.v44.out_chars;
}

/* Class 5 occupies the same workspace as the LAPM compressors. The
 * regular LT sender owns retransmission of already compressed bytes. */
static int m5_enc_init(v42ec_t *e) { mnp5_init(&e->enc.m5); return 0; }
static int m5_dec_init(v42ec_t *e) { mnp5_init(&e->dec.m5); return 0; }
static size_t m5_encode(v42ec_t *e, const uint8_t *in, size_t n, uint8_t *out, size_t max, size_t *len)
{
    return mnp5_encode(&e->enc.m5, in, n, out, max, len);
}
static int m5_flush(v42ec_t *e, uint8_t *out, size_t max, size_t *len)
{
    return mnp5_flush(&e->enc.m5, out, max, len);
}
static size_t m5_enc_pending(const v42ec_t *e) { return e->enc.m5.nbits != 0; }
static int m5_decode(v42ec_t *e, const uint8_t *p, size_t n, size_t *used, uint8_t *out, size_t max, size_t *len)
{
    return mnp5_decode(&e->dec.m5, p, n, used, out, max, len);
}
static int m5_dec_pending(const v42ec_t *e) { return mnp5_pending(&e->dec.m5); }
static void m5_enc_counts(const v42ec_t *e, unsigned long *in, unsigned long *out)
{
    *in = e->enc.m5.in; *out = e->enc.m5.out;
}
static void m5_dec_counts(const v42ec_t *e, unsigned long *in, unsigned long *out)
{
    *in = e->dec.m5.in; *out = e->dec.m5.out;
}

/* indexed by comp_alg - V42EC_COMP_V42BIS */
static const comp_ops_t comp_ops[3] = {
    { bis_enc_init, bis_dec_init, bis_encode, bis_flush, bis_enc_pending,
      bis_dec_room, bis_decode, bis_dec_pending, bis_enc_counts, bis_dec_counts },
    { v44_enc_init, v44_dec_init, v44_encode, v44_flush, v44_enc_pending,
      byte_room, v44_decode, v44_dec_pending, v44_enc_counts, v44_dec_counts },
    { m5_enc_init, m5_dec_init, m5_encode, m5_flush, m5_enc_pending,
      byte_room, m5_decode, m5_dec_pending, m5_enc_counts, m5_dec_counts }
};
typedef char comp_ops_rows[(V42EC_COMP_MNP5 - V42EC_COMP_V42BIS + 1
                            == (int)(sizeof comp_ops / sizeof comp_ops[0])) ? 1 : -1];

/* the procedure in use; only while comp_alg is not V42EC_COMP_NONE */
static const comp_ops_t *ops(const v42ec_t *e)
{
    return &comp_ops[e->comp_alg - V42EC_COMP_V42BIS];
}

/* C-INIT of the procedure agreed by MNP LR or the XID exchange (V.42 bis 5.2,
 * 5.3; V.44 7.5). LAPM never leaves both agreed. A direction agreed but
 * refused here (values past this build's arrays: v42ec_init keeps our
 * proposals within them, so only a bug gets here) is -1 with
 * V42EC_R_COMPRESSION set, for the link in use to release (LAPM here,
 * comp_init; MNP-HST at the XID's commit, v42_mnp.c): the far end would
 * compress, or expect compressed data, while we did not. */
int v42ec__comp_start(v42ec_t *e)
{
    const v42lapm_t *l = &e->l.lapm;
    int tx = 0, rx = 0, bad = 0;

    e->comp_tx = e->comp_rx = 0;
    e->comp_alg = V42EC_COMP_NONE;
    e->enc_dirty = 0;
    if (e->protocol == V42EC_PROTO_MNP) {
        /* LR-confirmed ordinary MNP. HST via XID starts its codec
         * while the link union still holds the LAPM agreement. */
        if (e->l.mnp.lr.mnp5 && !e->l.mnp.hst && e->mnp5_enabled) {
            e->comp_alg = V42EC_COMP_MNP5;
            tx = rx = 1;
        }
    } else if (l->v44_tx || l->v44_rx) {
        e->comp_alg = V42EC_COMP_V44;
        tx = l->v44_tx; rx = l->v44_rx;
    } else if (l->comp_tx || l->comp_rx) {
        e->comp_alg = V42EC_COMP_V42BIS;
        tx = l->comp_tx; rx = l->comp_rx;
    }
    if (tx) {
        if (ops(e)->enc_init(e) == 0) e->comp_tx = 1;
        else bad = 1;
    }
    if (rx) {
        if (ops(e)->dec_init(e) == 0) e->comp_rx = 1;
        else bad = 1;
    }
    if (bad) {
        e->comp_tx = e->comp_rx = 0;
        e->reason_override = V42EC_R_COMPRESSION;
        return -1;
    }
    return 0;
}

static void comp_init(v42ec_t *e)
{
    if (v42ec__comp_start(e)) v42lapm_release(&e->l.lapm);
}

/* the encoder and decoder in use */
static int enc_pending(const v42ec_t *e)
{
    return e->comp_tx && ops(e)->enc_pending(e) != 0;
}

static int dec_pending(const v42ec_t *e)
{
    return e->comp_rx && ops(e)->dec_pending(e) != 0;
}

int v42ec__enc_idle(const v42ec_t *e) { return !e->enc_dirty && !enc_pending(e); }

size_t v42ec__fill(v42ec_t *e, uint8_t *info, size_t room)
{
    size_t n = 0, limit = e->txr.len;
    if (e->phase.watch.limit && room > e->phase.watch.limit) room = e->phase.watch.limit;
    if (!e->comp_tx) return take_user(e, info, room);
    if (e->brk_tx_pend && limit > e->brk_tx_after) limit = e->brk_tx_after;
    for (;;) {
        size_t avail, c;
        const uint8_t *p = ring_peek(&e->txr, &avail);
        if (avail > limit) avail = limit;
        c = ops(e)->encode(e, p, avail, info, room, &n);
        if (c) e->enc_dirty = 1;
        ring_drop(&e->txr, c);
        limit -= c;
        if (e->brk_tx_pend) e->brk_tx_after -= c;
        if (c == 0 || n >= room) break;
    }
    /* nothing more to send for now: C-FLUSH so the far end gets every
     * character already accepted (V.42 bis 7.9, V.44 7.13) */
    if (limit == 0 && e->enc_dirty && n < room && ops(e)->flush(e, info, room, &n))
        e->enc_dirty = 0;
    return n;
}

int v42ec__decode_step(v42ec_t *e, const uint8_t *p, size_t n, size_t *used)
{
    uint8_t tmp[256];
    size_t room = ring_free(&e->rxr), out = 0, max = room < sizeof tmp ? room : sizeof tmp;
    int rc;
    *used = 0;
    if (n == 0 && !dec_pending(e)) return 0;
    if (room < ops(e)->dec_room(e)) return 0;
    rc = ops(e)->decode(e, p, n, used, tmp, max, &out);
    ring_put(&e->rxr, tmp, out);
    if (rc != 0) return -1;
    return *used != 0 || out != 0;
}

void v42ec__finish(v42ec_t *e, int reason)
{
    e->state = V42EC_DISCONNECTED;
    e->reason = reason;
    e->t400 = e->t_est = -1;
}

enum { ODP_LATE_WATCH = 1, ODP_LATE_ADP };     /* v42ec_t.odp_late */

/* protocol establishment phase begins (7.2.2) */
static void start_protocol(v42ec_t *e)
{
    e->state = V42EC_ESTABLISH;
    e->protocol = V42EC_PROTO_LAPM;
    e->t400 = -1;
    if (e->cfg.originator) {
        e->hdlc_tx_on = 1;
        v42hdlc_tx_flags(&e->htx, PREAMBLE_FLAGS);
        if (e->cfg.detect) e->orig_wait = ORIG_WAIT_BITS;
        else v42lapm_start(&e->l.lapm);
    } else {
        if (e->t_est < 0 && e->cfg.establish_ms > 0) e->t_est = e->cfg.establish_ms;
        /* flags with no ODP before them: an ODP may still come (ans_odp) */
        e->odp_late = e->cfg.detect && e->sub == 0 ? ODP_LATE_WATCH : 0;
        if (e->odp_late) v42det_rx_init(&e->det_rx, 0);
    }
}

/* answerer, 7.2.1.3: the ODP is seen; the ADP goes out from here */
static void ans_odp(v42ec_t *e)
{
    e->sub = 1;
    e->protocol = V42EC_PROTO_LAPM;
    e->t400 = -1;
    ring_reset(&e->rxr);
    if (e->cfg.mnp.enable) mnp2_rx_init(&e->phase.hunt2, LR_MAX_BODY);
    if (e->cfg.establish_ms > 0) e->t_est = e->cfg.establish_ms;
}

/* Answerer establishing on the originator's flags alone, before any frame:
 * a USR Courier V.92 caller sends flags, then mark, then the ODP, and waits
 * for the ADP, which flags do not replace for it. V.42 7.2.1.2 has the
 * originator send the ODP first; 7.2.1.3 has an answerer that observes the
 * ODP send the ADP at once. Back to the detection phase with the ADP
 * (from the next flag boundary, hdlc_bit) until the flags come again.
 * Once per call: sub is 1 from here. Returns 1 when the ODP was seen.
 * (Out of line, as late_adp: neither runs on a connected call.) */
static V90M_NOINLINE int ans_odp_after_flags(v42ec_t *e, int bit)
{
    if (v42det_rx_bit(&e->det_rx, bit) != V42DET_ODP) return 0;
    e->state = V42EC_DETECT;
    e->want_hdlc = 0;
    v42det_tx_init(&e->det_tx, V42DET_PAT_ADP_V42, 8);
    /* else tx_bit_full sends it at once */
    e->odp_late = e->hdlc_tx_on ? ODP_LATE_ADP : 0;
    ans_odp(e);
    return 1;
}

static void enter_async(v42ec_t *e)
{
    e->t400 = e->t_est = -1;
    if (!e->cfg.fallback) { v42ec__finish(e, V42EC_R_NO_EC); return; }
    e->state = V42EC_ASYNC;
    e->protocol = V42EC_PROTO_ASYNC;
    e->hdlc_tx_on = 0;
    v42async_tx_init(&e->atx);
}

void v42ec_init(v42ec_t *e, const v42ec_cfg_t *cfg)
{
    memset(e, 0, sizeof *e);
    e->cfg = *cfg;
    e->cfg.originator = cfg->originator ? 1 : 0;
    /* never propose more than the arrays of v42_comp.h and v44_comp.h hold */
    if (e->cfg.lapm.comp_p1 > V42COMP_MAX_CODEWORDS) e->cfg.lapm.comp_p1 = V42COMP_MAX_CODEWORDS;
    if (e->cfg.lapm.v44_p1_tx > V44COMP_MAX_CODEWORDS) e->cfg.lapm.v44_p1_tx = V44COMP_MAX_CODEWORDS;
    if (e->cfg.lapm.v44_p1_rx > V44COMP_MAX_CODEWORDS) e->cfg.lapm.v44_p1_rx = V44COMP_MAX_CODEWORDS;
    if (e->cfg.lapm.v44_p3_tx > V44COMP_MAX_HISTORY) e->cfg.lapm.v44_p3_tx = V44COMP_MAX_HISTORY;
    if (e->cfg.lapm.v44_p3_rx > V44COMP_MAX_HISTORY) e->cfg.lapm.v44_p3_rx = V44COMP_MAX_HISTORY;
    e->txr.buf = e->txbuf; e->txr.size = sizeof e->txbuf;
    e->rxr.buf = e->rxbuf; e->rxr.size = sizeof e->rxbuf;
    e->t400 = e->t_est = -1;
    e->hst_win = -1;
    v42hdlc_tx_init(&e->htx);
    v42hdlc_rx_init(&e->hrx);
    v42async_tx_init(&e->atx);
    v42det_rx_init(&e->det_rx, e->cfg.originator);
    v42det_tx_init(&e->det_tx, e->cfg.originator ? V42DET_PAT_ODP : V42DET_PAT_ADP_V42, 8);
    v42lapm_init(&e->l.lapm, e->cfg.originator, &e->cfg.lapm);
    v42hdlc_rx_set_fcs(&e->hrx, e->l.lapm.rx_fcs_mode);
    e->hst_orig = (uint8_t)(e->cfg.originator && e->cfg.mnp.enable != 0);     /* (v42ec_t.hst_orig) */
    e->cfg.mnp.enable = !e->cfg.originator && e->cfg.mnp.enable != 0;
    if (e->cfg.mnp.enable) mnp2_rx_init(&e->phase.hunt2, LR_MAX_BODY);

    if (e->cfg.detect) {
        e->state = V42EC_DETECT;
        e->t400 = e->cfg.t400_ms > 0 ? e->cfg.t400_ms : T400_DEFAULT_MS;
    } else {
        e->hdlc_tx_on = 1;
        start_protocol(e);
    }
}

/* what the link in use has acknowledged and not handed on: one frame's data */
static int held(v42ec_t *e, const uint8_t **p)
{
    *p = NULL;
    return e->protocol == V42EC_PROTO_MNP ? mnp_rx_avail(&e->l.mnp, p) : v42lapm_rx_avail(&e->l.lapm, p);
}

static void held_consume(v42ec_t *e, int n)
{
    if (e->protocol == V42EC_PROTO_MNP) mnp_rx_consume(&e->l.mnp, n);
    else v42lapm_rx_consume(&e->l.lapm, n);
}

int v42ec__drain(v42ec_t *e)
{
    for (;;) {
        const uint8_t *p;
        size_t n = (size_t)held(e, &p), used;
        if (e->comp_rx) {
            int rc = v42ec__decode_step(e, p, n, &used);
            if (used) held_consume(e, (int)used);
            if (rc < 0) {
                /* C-ERROR (V.42 bis 5.8, V.44 7.15). V.42 bis asks for
                 * "appropriate recovery action, including re-establishment";
                 * this implementation does not re-establish, it releases
                 * the connection so no doubtful data reaches the user. */
                if (n > used) held_consume(e, (int)(n - used));
                e->reason_override = V42EC_R_COMPRESSION;
                e->rx_left = 0;
                if (e->protocol == V42EC_PROTO_MNP) mnp_release(&e->l.mnp);
                else v42lapm_release(&e->l.lapm);
                return -1;
            }
            if (rc == 0) return 0;
        } else {
            used = ring_put(&e->rxr, p, n);
            if (used == 0) return 0;
            held_consume(e, (int)used);
        }
    }
}

int v42ec__drained(v42ec_t *e)
{
    const uint8_t *p;
    return held(e, &p) == 0 && !dec_pending(e);
}

void v42ec__ended(v42ec_t *e, int reason)
{
    /* released by us, or after a C-ERROR: no more than the ring has */
    e->rx_left = e->state == V42EC_CONNECTED && !e->reason_override && reason != V42LAPM_R_LOCAL;
    v42ec__finish(e, e->reason_override ? e->reason_override : reason);
}

/* ------------------------------------------- follow what LAPM has done */
/* a break is handed up once everything received before it is in the
 * user's buffer */
static void lapm_brk_up(v42ec_t *e)
{
    if (!e->brk_have && v42ec__drained(e) && v42lapm_get_break(&e->l.lapm, &e->brk_opt, &e->brk_len)) {
        brk_up(e, e->brk_opt, e->brk_len);
        e->l.lapm.brk_rx = 2;       /* until the user has it (v42ec_get_break): LAPM takes no other */
    }
}

/* the link has ended: what is left of its data, and a break behind it, as
 * the user makes room */
static void drain_left(v42ec_t *e)
{
    if (!e->rx_left) return;
    if (v42ec__drain(e) < 0) { e->reason = e->reason_override; return; }
    if (e->protocol == V42EC_PROTO_MNP) v42ec__mnp_brk_up(e);
    else lapm_brk_up(e);
}

static void sync(v42ec_t *e)
{
    if (e->state == V42EC_DISCONNECTED) { drain_left(e); return; }
    if (e->protocol == V42EC_PROTO_MNP) { v42ec__mnp_sync(e); return; }

    if (e->state == V42EC_DETECT || e->state == V42EC_ASYNC) return;
    v42hdlc_rx_set_fcs(&e->hrx, e->l.lapm.rx_fcs_mode);

    if (e->l.lapm.established != e->seen_established) {
        /* L-ESTABLISH: C-INIT both compression functions (V.42 bis 5.2, 5.3;
         * V.44 7.5) and
         * drop whatever the detection phase left in the receive buffer */
        v42ec__watch_start(e);
        e->seen_established = e->l.lapm.established;
        e->seen_resets = e->l.lapm.resets;
        comp_init(e);
        ring_reset(&e->rxr);
        e->brk_have = 0; e->brk_tx_pend = 0;
        e->t_est = -1;
    }
    if (e->l.lapm.resets != e->seen_resets) {
        /* destructive break (8.13, V.42 bis 5.6; for V.44 by the same rule,
         * see v42/README.md): data in both directions is
         * discarded and the compression functions start again */
        e->phase.watch.seen = e->phase.watch.traffic = 0;
        e->seen_resets = e->l.lapm.resets;
        ring_reset(&e->txr); ring_reset(&e->rxr);
        comp_init(e);
        e->brk_tx_pend = 0; e->brk_have = 0;
        if (e->l.lapm.brk_rx == 2) e->l.lapm.brk_rx = 0;
    }

    switch (e->l.lapm.state) {
    case V42LAPM_CONNECTED:    e->state = V42EC_CONNECTED; break;
    case V42LAPM_RELEASING:    e->state = V42EC_RELEASING; break;
    case V42LAPM_DISCONNECTED:
        v42ec__ended(e, e->l.lapm.reason);
        return;
    default:                   e->state = V42EC_ESTABLISH; break;
    }
    if (e->state != V42EC_CONNECTED) return;

    (void)v42ec__drain(e);
    if (e->l.lapm.state != V42LAPM_CONNECTED) { sync(e); return; }

    /* Own-receiver busy (8.4.7) is left to LAPM, which declares it when a
     * frame arrives and the previous one could not be moved out of its
     * hold buffer above. Declaring it earlier from the buffer fill would
     * only make it discard frames that still fit. */

    lapm_brk_up(e);
}

/* -------------------------------------------------------------------- MNP */
/* MNP's line bit: flags between HDLC frames, mark between start-stop
 * ones; no new frame while the line is stopped */
static int mnp_tx_bit(v42ec_t *e)
{
    mnp_t *m = &e->l.mnp;
    /* An LR can follow the ODP. Finish the ADP just as for a switch
     * to LAPM so the first SYN starts on a character boundary. */
    if (e->sub && m->est_framing == 2) {
        if (e->det_tx.patterns < ADP_MIN || !v42det_tx_boundary(&e->det_tx))
            return v42det_tx_bit(&e->det_tx);
        e->sub = 0;
    }
    if (e->hdlc_tx_on) {
        if (!e->stopped && v42hdlc_tx_need_frame(&e->htx)) v42ec__mnp_next(e);
        if (e->hdlc_tx_on) return v42hdlc_tx_bit(&e->htx);
    }
    if (v42async_tx_idle(&e->atx)) {
        int c = mnp2_tx_octet(&m->tx2);
        if (c < 0 && !e->stopped) {
            v42ec__mnp_next(e);
            if (e->hdlc_tx_on) return v42hdlc_tx_bit(&e->htx);
            c = mnp2_tx_octet(&m->tx2);
        }
        if (c >= 0) v42async_tx_char(&e->atx, (uint8_t)c);
    }
    return v42async_tx_bit(&e->atx);
}

/* MNP's receiver: while the LRs are exchanged both framings are heard,
 * then the agreed one; a dropped frame counts in the framing in use only */
static void mnp_rx_bit(v42ec_t *e, int bit)
{
    mnp_t *m = &e->l.mnp;
    int both = m->state == MNP_S_CONFIRMING;
    int fr = m->state == MNP_S_CONNECTED ? m->framing : m->est_framing;
    int r;

    if (e->state == V42EC_DISCONNECTED) return;
    if (both || m->framing == 3) {
        r = v42hdlc_rx_bit(&e->hrx, bit);
        if (r > 0) { mnp_rx_frame(m, e->hrx.buf, r); v42ec__mnp_sync(e); }
        else if ((r == V42HDLC_RX_BAD_FCS || r == V42HDLC_RX_LONG) && fr == 3) { mnp_rx_bad(m); v42ec__mnp_sync(e); }
    }
    if ((both || m->framing == 2) && e->state != V42EC_DISCONNECTED) {
        int c = v42async_rx_bit(&e->det_rx.rx, bit);
        if (c >= 0) {
            r = mnp2_rx_octet(&m->rx2, (uint8_t)c);
            if (r == MNP2_RX_FRAME) { mnp_rx_frame(m, m->rx2.buf, m->rx2.len); v42ec__mnp_sync(e); }
            else if (r == MNP2_RX_BAD && fr == 2) { mnp_rx_bad(m); v42ec__mnp_sync(e); }
        }
    }
}

/* ----------------------------------------------------------- the HST link */
static void rx_line(v42ec_t *e, int bit, int poll);

/* HST, after each bit we transmit: ep_idle (between frames, at an octet
 * boundary), and rev_lna_sent once the LNA granting a reversal has gone
 * with its closing flag (the frame count passed it, and the flag's last
 * bit is out or the next frame has begun on it) */
static void hst_tx_after(v42ec_t *e, hst_link_t *L)
{
    mnp_t *m = &e->l.mnp;
    int idle = e->hdlc_tx_on ? !e->htx.in_frame && e->htx.nbits == 0
                             : !mnp2_tx_busy(&m->tx2) && v42async_tx_idle(&e->atx);
    L->ep_idle = idle;
    if (m->rev_wait) {
        unsigned long d = e->htx.frames - m->rev_frame0;
        int done = e->hdlc_tx_on ? d >= 2 || (d == 1 && (e->htx.nbits == 0 || e->htx.in_frame)) : idle;
        if (done) {
            m->rev_wait = 0;
            if (m->rev_grant) {
                m->rev_grant = 0;
                L->rev_lna_sent = 1;
                L->rev_code = m->rev_code;
            }
            if (m->rate_grant) {
                L->rate_order = m->rate_grant;   /* the pump carries it out now */
                m->rate_grant = 0;
            }
        }
    }
}

/* The modem's decision in *state (HST_LINK_NONE unlinked) and, on an HST
 * call, the mailbox: the pre-connect ring drained into the receive path,
 * the pump's rates taken for T401 when they change, the LRs' agreement
 * told, the HST profile's exchange (mnp_hst_poll; ms the tick's, 0 at a
 * bit). Called at the top of v42ec_tx_bit, v42ec_rx_bit and v42ec_tick
 * (hst_link.h). NONE before any ON is final for the call: get is not asked
 * again until the next init or reset. A mailbox we have not marked
 * (ep_seen), or whose ring read count is behind the last one polled, is a
 * new call's: the endpoint starts again. */
/* linked, and the modem has not decided against HST: link_poll has work */
static int link_live(const v42ec_t *e) { return e->link_get && !e->link_none; }

/* link_poll on a live link: the per-bit callers have tested link_live */
/* link_poll_live, the modem not (or no longer) in ANS_HST: the XID state,
 * or nothing of the pump's is ours. Apart from the ON path, which runs at
 * every bit of an HST call and pays nothing for the XID's tests */
static hst_link_t *link_poll_off(v42ec_t *e, hst_link_t *L, int *state, unsigned ms)
{
    if (*state == HST_LINK_XID && L) {
        /* a V.22bis call that may become HST (hst_link.h): unlinked
         * meanwhile; committed, the pump has yet to take the switch */
        if (!e->hst_call) v42ec__xid_poll(e, L, ms);
        return L;
    }
    e->lr_cap_len = 0;
    e->agreed_due = 0;
    if (!e->hst_call && *state != HST_LINK_UNDECIDED) {
        *state = HST_LINK_NONE;
        e->link_none = 1;
    }
    return NULL;
}

static hst_link_t *link_poll_live(v42ec_t *e, int *state, unsigned ms)
{
    hst_link_t *L;
    int b;

    *state = HST_LINK_NONE;
    L = e->link_get(e->link_ctx, state);
    if (*state != HST_LINK_ON || !L) return link_poll_off(e, L, state, ms);
    if (e->hst_call && (!L->ep_seen || L->pre_r - e->link_r >= 0x80000000u)) {
        /* a mailbox we have not marked, or whose ring's read count has gone
         * back: a new, zeroed one, so a new call, and a host that did not
         * reset us between the two.
         * Start again as v42ec_reset would for a new call: nothing of the
         * last call is kept (its window, a captured LR, its protocol):
         * linking again does that (v42ec_init with our configuration) */
        v42ec_set_link(e, e->link_get, e->link_ctx);
    }
    if (!e->hst_call) {
        e->hst_call = 1;                    /* HST to the call's end (D19) */
        e->t400 = -1;
    }
    L->ep_seen = 1;
    if (L->tx_break) {
        /* the pump put ones where our flag was: a flag before the next
         * frame, which would otherwise open on that broken one
         * (hst-facts `Reversal`, [REC] 2026-12-04, 183e45e) */
        L->tx_break = 0;
        if (e->hdlc_tx_on) v42hdlc_tx_flags(&e->htx, 1);
    }
    while ((b = hst_pre_get(L)) >= 0) rx_line(e, b, 0);
    e->link_r = L->pre_r;
    if (L->tx_bps > 0 && L->rx_bps > 0 && (L->tx_bps != e->tx_bps || L->rx_bps != e->rx_bps))
        (void)v42ec_set_rates(e, L->tx_bps, L->rx_bps);
    if (e->protocol == V42EC_PROTO_MNP) {
        mnp_t *m = &e->l.mnp;
        if (e->agreed_due) {
            /* the LRs exchanged: agreed_rates 0 is plain MNP, the pump
             * staying at its opening rate */
            e->agreed_due = 0;
            L->agreed = 1;
            L->agreed_rates = m->hst ? m->hst_rates : 0;
            L->back300 = m->hst ? m->back300 : 0;
            e->hrx.tail_id = m->hst ? 0x07 : 0;   /* the Courier's LNA run on after an LT it cut */
            if (m->hst) {
                /* v42ec_get_hst_info: the LRs' 0xC0 */
                e->hinfo.via = V42EC_HST_VIA_LR;
                e->hinfo.t_flags = m->lr_c0_have ? m->lr_c0_flags : -1;
                e->hinfo.t_rates = m->lr_c0_have ? m->lr_c0_rates : -1;
                e->hinfo.o_flags = m->lr.have_c0 ? m->lr.c0_flags : -1;
                e->hinfo.o_rates = m->lr.have_c0 ? m->lr.c0_rates : -1;
                e->hinfo.t_f1 = e->hinfo.o_f1 = -1;
                e->hinfo.by = HST_XID_BY_NONE;
            }
        }
        mnp_hst_poll(m, L, ms, e->txr.len);
    }
    return L;
}

static hst_link_t *link_poll(v42ec_t *e, int *state, unsigned ms)
{
    if (!link_live(e)) { *state = HST_LINK_NONE; return NULL; }
    return link_poll_live(e, state, ms);
}

/* ------------------------------------------------------------ transmitter */
/* Turn queued user data into at most one new I frame. */
static void feed_lapm(v42ec_t *e)
{
    int room = v42lapm_can_send(&e->l.lapm);

    if (room > 0) {
        uint8_t info[V42_MAX_N401];
        size_t n = v42ec__fill(e, info, (size_t)room);
        if (n > 0) v42lapm_send(&e->l.lapm, info, (int)n);
    }
    if (e->brk_tx_pend && e->brk_tx_after == 0 && v42ec__enc_idle(e)
        && v42lapm_send_break(&e->l.lapm, e->brk_tx_opt, e->brk_tx_len) == 0)
        e->brk_tx_pend = 0;
}

/* before a line bit, when the originator still waits for its first frame
 * or the transmitter could take the next one */
static void hdlc_next(v42ec_t *e)
{
    if (e->orig_wait > 0 && (--e->orig_wait == 0 || e->hrx.flag_run >= FLAGS_SEEN)) {
        e->orig_wait = 0;
        v42lapm_start(&e->l.lapm);
    }
    if (!e->stopped && v42hdlc_tx_need_frame(&e->htx)) {
        uint8_t f[V42HDLC_MAX_PAYLOAD];
        int n, fcs32 = 0;
        if (e->state == V42EC_CONNECTED) feed_lapm(e);
        n = v42lapm_tx_frame(&e->l.lapm, f, &fcs32);
        if (n > 0) v42hdlc_tx_frame(&e->htx, f, n, fcs32);
    }
}

/* ans_odp_after_flags saw the ODP and our flags are at a boundary: the
 * ADP's first bit */
static V90M_NOINLINE int late_adp(v42ec_t *e)
{
    e->odp_late = 0;
    e->hdlc_tx_on = 0;
    return v42det_tx_bit(&e->det_tx);
}

static int hdlc_bit(v42ec_t *e)
{
    if (e->orig_wait > 0 || v42hdlc_tx_need_frame(&e->htx)) {
        if (e->odp_late == ODP_LATE_ADP) return late_adp(e);
        hdlc_next(e);
    }
    return v42hdlc_tx_bit(&e->htx);
}

/* v42ec_tx_bit, every case; also v42ec_tx_octets', so that it is not
 * folded into v42ec_tx_bit's fast path (which then needs no frame) */
static int tx_bit_full(v42ec_t *e)
{
    hst_link_t *L = NULL;
    if (link_live(e)) {
        int ls;
        L = link_poll_live(e, &ls, 0);      /* an LR in the ring is answered now */
    }
    e->tx_seen = 1;                         /* after the poll, which may start a new call */
    if (e->protocol == V42EC_PROTO_MNP) {   /* also after release: the LD */
        int bit = mnp_tx_bit(e);
        if (L) hst_tx_after(e, L);
        return bit;
    }
    if (e->hdlc_tx_on) return hdlc_bit(e);      /* also after release: the last UA or DM */

    if (e->state == V42EC_ASYNC) {
        uint8_t c;
        if (v42async_tx_idle(&e->atx) && ring_get(&e->txr, &c, 1))
            v42async_tx_char(&e->atx, c);
        return v42async_tx_bit(&e->atx);
    }
    if (e->state == V42EC_DISCONNECTED) return 1;

    if (e->cfg.originator) {
        /* 7.2.1.2: ODP until the ADP is seen or T400 runs out; patterns are
         * always completed */
        if (e->state == V42EC_DETECT && v42det_tx_boundary(&e->det_tx)) {
            if (e->want_hdlc) { start_protocol(e); return hdlc_bit(e); }
            if (e->want_async) {
                enter_async(e);
                return 1;
            }
        }
        return v42det_tx_bit(&e->det_tx);
    }
    /* answerer, 7.2.1.3: mark, then the ADP once the ODP has been seen */
    if (e->sub == 0) {
        if (e->want_hdlc) { e->hdlc_tx_on = 1; return hdlc_bit(e); }
        return 1;
    }
    if (e->want_hdlc && e->det_tx.patterns >= ADP_MIN && v42det_tx_boundary(&e->det_tx)) {
        e->hdlc_tx_on = 1;
        return hdlc_bit(e);
    }
    return v42det_tx_bit(&e->det_tx);
}

/* The fast path, tx_bit_full's own branch for it: LAPM's HDLC transmitter
 * (establishing, connected, releasing, the last UA or DM), unlinked or not
 * an HST call. The protocol is tested first: on an HST call it is MNP, and
 * the test fails at once (HST holding pays one compare, not the rest). */
int v42ec_tx_bit(v42ec_t *e)
{
    if (e->protocol != V42EC_PROTO_MNP && e->hdlc_tx_on && !link_live(e)) {
        e->tx_seen = 1;
        return hdlc_bit(e);
    }
    return tx_bit_full(e);
}

void v42ec_tx_octets(v42ec_t *e, uint8_t *buf, size_t n)
{
    size_t i; int b;
    for (i = 0; i < n; i++) {
        unsigned o = 0;
        for (b = 0; b < 8; b++) o |= (unsigned)tx_bit_full(e) << b;
        buf[i] = (uint8_t)o;
    }
}

/* --------------------------------------------------------------- receiver */
/* After an ODP, only a complete, usable start-stop LR can change the
 * choice of protocol. A.6.4.1 permits no information field in an LR. */
static int fallback_lr(const mnp2_rx_t *h)
{
    mnp_lr_t lr;
    return mnp_lr_parse(h->buf, h->len, &lr) == 0 && h->buf[0] + 1 == h->len
        && (lr.framing == 2 || lr.framing == 3) && lr.k > 0 && lr.n401 > 0;
}

static void async_char(v42ec_t *e, int c)
{
    uint8_t ch = (uint8_t)c;
    if (c == V42ASYNC_FRAMING) { e->async_framing++; e->adp_strip = 0; return; }
    if (c < 0) return;
    if (e->adp_strip) {
        /* the answerer is still repeating "E NUL": not user data */
        int gap = e->det_rx.rx.gap;
        int want = e->adp_strip == 1 ? 'E' : 0;
        if (c == want && gap >= 8 && gap <= 16) { e->adp_strip ^= 3; return; }
        e->adp_strip = 0;
    }
    if (ring_put(&e->rxr, &ch, 1) == 0) e->async_overruns++;
}

/* answerer in detection: how many flags in a row start the protocol phase */
static int flags_needed(const v42ec_t *e)
{
    return !e->sub && !e->hst_call && e->rx_bps >= FAST_RX_BPS ? FLAGS_ALONE : FLAGS_SEEN;
}

/* one line bit into the receive path: the line's (v42ec_rx_bit; poll 1,
 * the ring's bits first) or the pre-connect ring's (link_poll; poll 0) */
static void rx_line(v42ec_t *e, int bit, int poll)
{
    int r;

    if (poll && link_live(e)) { int ls; (void)link_poll_live(e, &ls, 0); }
    bit = bit ? 1 : 0;
    if (e->protocol == V42EC_PROTO_MNP) { mnp_rx_bit(e, bit); return; }
    if (e->state != V42EC_DETECT && e->state != V42EC_ASYNC && e->state != V42EC_DISCONNECTED) {
        /* HDLC alone: establishing, connected, releasing */
        if (e->odp_late == ODP_LATE_WATCH && ans_odp_after_flags(e, bit)) return;
        r = v42hdlc_rx_bit(&e->hrx, bit);
        if (r > 0) {
            e->odp_late = 0;            /* LAPM's first frame: no ODP now */
            if (v42ec__lr_still_taken(e) && v42ec__is_lr(e->hrx.buf, r)) { v42ec__mnp_pick(e, e->hrx.buf, r, 3); return; }
            v42lapm_rx_frame(&e->l.lapm, e->hrx.buf, r, e->hrx.last_fcs32);
            sync(e);
        }
        return;
    }
    switch (e->state) {
    case V42EC_DISCONNECTED:
        return;
    case V42EC_ASYNC:
        r = v42async_rx_data_bit(&e->det_rx.rx, bit);
        if (r >= V42ASYNC_NUL_PREFIX) {
            async_char(e, 0);
            e->det_rx.rx.gap = 0;
            r &= 0xff;
        }
        async_char(e, r);
        return;
    case V42EC_DETECT:
        r = v42det_rx_bit(&e->det_rx, bit);
        /* keep what arrives: it is the user's if we end up in start-stop
         * mode (Appendix I.3 b) */
        if (e->det_rx.last_char >= 0) async_char(e, e->det_rx.last_char);
        if (e->cfg.originator) {
            if (e->want_hdlc || e->want_async) return;
            /* an answerer without the detection phase (7.2.1) sends flags
             * instead of the ADP: they too say it does LAPM */
            v42hdlc_rx_bit(&e->hrx, bit);
            if (r == V42DET_ADP_V42 || e->hrx.flag_run >= FLAGS_SEEN) e->want_hdlc = 1;
            else if (r == V42DET_ADP_NOEC) {
                e->want_async = 1;
                ring_reset(&e->rxr);
                e->adp_strip = 1;
            }
            return;
        }
        if (r == V42DET_ODP && e->sub == 0) ans_odp(e);
        /* V.42 (1996) 7.2.1.2 and A.6.4: a caller that misses our ADP
         * can still try MNP in start-stop framing. Stop looking once
         * flags or a frame start LAPM establishment. */
        if (e->cfg.mnp.enable && e->det_rx.last_char >= 0
            && mnp2_rx_octet(&e->phase.hunt2, (uint8_t)e->det_rx.last_char) == MNP2_RX_FRAME
            && (e->sub ? fallback_lr(&e->phase.hunt2)
                       : v42ec__is_lr(e->phase.hunt2.buf, e->phase.hunt2.len))) {
            v42ec__mnp_pick(e, e->phase.hunt2.buf, e->phase.hunt2.len, 2);
            return;
        }
        /* Fall back immediately if the partial pattern breaks. A complete
         * ODP above has already stopped T400 and cleared the buffer. */
        if (e->t400 >= 0 && ((e->t400_held == T400_HOLD_LR && !v42ec__lr_partly_in(e)) ||
                            (e->t400_held == T400_HOLD_ODP && !v42det_odp_pending(&e->det_rx)))) {
            enter_async(e);
            return;
        }
        /* flags (as many as flags_needed says: mark goes on until then,
         * 7.2.1.3) or a frame start the protocol phase, with or without ODP;
         * a frame with no opening flag (after a run of ones, v42_hdlc.h)
         * only with an address LAPM takes (0x01, 0x03): a caller without
         * error control sends characters after idle mark */
        {
            unsigned long rs = e->hrx.resynced;
            r = v42hdlc_rx_bit(&e->hrx, bit);
            /* MNP on, no ODP: an LR in HDLC (mode 3), with or without its
             * opening flag (its FCS and its layout are the test) */
            if (r > 0 && e->cfg.mnp.enable && e->sub == 0 && v42ec__is_lr(e->hrx.buf, r)) {
                v42ec__mnp_pick(e, e->hrx.buf, r, 3);
                return;
            }
            if (r > 0 && e->hrx.resynced != rs && e->hrx.buf[0] != 0x01 && e->hrx.buf[0] != 0x03) r = 0;
        }
        if (r > 0 || e->hrx.flag_run >= flags_needed(e)) {
            e->want_hdlc = 1;
            start_protocol(e);
            if (r > 0) {
                e->odp_late = 0;
                v42lapm_rx_frame(&e->l.lapm, e->hrx.buf, r, e->hrx.last_fcs32);
                sync(e);
            }
        }
        return;
    }
}

/* The fast path, rx_line's own branch for it: LAPM connected, unlinked or
 * not an HST call, and a bit with fewer than five ones before it, which
 * v42hdlc_rx_bit takes inline and which ends no frame (it returns 0). The
 * protocol first, as in v42ec_tx_bit. (Connected, no ODP is watched for:
 * LAPM's first frame ended that, odp_late.) */
void v42ec_rx_bit(v42ec_t *e, int bit)
{
    if (e->protocol != V42EC_PROTO_MNP && e->hrx.ones < 5 && !link_live(e)
        && e->state == V42EC_CONNECTED) {
        (void)v42hdlc_rx_bit(&e->hrx, bit ? 1 : 0);
        return;
    }
    rx_line(e, bit, 1);
}

void v42ec_rx_octets(v42ec_t *e, const uint8_t *buf, size_t n)
{
    size_t i; int b;
    for (i = 0; i < n; i++)
        for (b = 0; b < 8; b++) v42ec_rx_bit(e, (buf[i] >> b) & 1);
}

/* ------------------------------------------------------------------- time */
static void watch_reduce(v42watch_t *w)
{
    unsigned half = (w->limit + 1u) / 2;
    if (half < 32) half = 32;
    if (half >= w->limit) return;
    if (!w->have_cut || w->now - w->changed >= 30000) w->backoff = 0;
    else if (w->backoff < 3) w->backoff++;
    w->changed = w->now; w->have_cut = 1;
    w->limit = (uint16_t)half; w->cuts++;
}

/* Link feedback is independent of the modulation and of the local SNR.
 * Count retry episodes, not frames in a go-back burst. Only change the
 * size of NEW frames: retransmissions retain their sequence and bytes. */
static void watch_tick(v42ec_t *e, unsigned ms)
{
    v42watch_t *w = &e->phase.watch;
    unsigned ack, next_rx, rr = 0, recoveries, timeouts = 0, normal, timer, window;
    int blocked, outstanding, moved, received, retry, poll;
    uint32_t now = w->now += ms;

    if (e->protocol == V42EC_PROTO_MNP) {
        const mnp_t *m = &e->l.mnp;
        ack = m->ack; next_rx = m->vr;
        outstanding = m->vh != (uint8_t)(ack + 1);
        blocked = !m->credit || m->attn_hold || m->busy || m->state != MNP_S_CONNECTED;
        recoveries = (unsigned)m->retries;
        normal = (unsigned)m->n401; timer = (unsigned)m->t401_ms;
    } else {
        const v42lapm_t *l = &e->l.lapm;
        ack = l->va; next_rx = l->vr; rr = l->rr_polls;
        outstanding = l->vh != l->va;
        blocked = l->peer_busy || l->own_busy || l->state != V42LAPM_CONNECTED;
        recoveries = (unsigned)l->no_progress;
        timeouts = (uint32_t)l->t401_expiries;
        normal = (unsigned)l->n401_tx; timer = (unsigned)l->cfg.t401_ms;
    }
    if (timer > 60000) timer = 60000;
    window = timer * 3 + 500;
    if (window < 3500) window = 3500;
    moved = w->seen && ack != w->ack;
    received = w->seen && next_rx != w->next_rx;
    retry = outstanding && (recoveries > w->recoveries || timeouts != w->timeouts);
    poll = rr != w->rr;
    w->ack = (uint8_t)ack; w->next_rx = (uint8_t)next_rx; w->rr = (uint8_t)rr;
    w->recoveries = recoveries; w->timeouts = timeouts;
    w->normal = (uint16_t)normal;
    if (!w->limit || w->limit > normal) w->limit = w->normal;
    if (!w->seen || blocked || w->blocked || ms > window) {
        w->seen = 1; w->blocked = (uint8_t)blocked;
        w->retry_seen = w->poll_seen = w->acks = 0;
        if (blocked || ms > window) w->traffic = 0;
        w->clean = now;
        w->state = w->limit < normal ? V42WATCH_RECOVER : V42WATCH_NORMAL;
        return;
    }
    if (moved || received) {
        w->traffic = 1; w->last_progress = now; w->poll_seen = 0;
        if (w->state == V42WATCH_POLL || (moved && w->state == V42WATCH_RETRY))
            w->state = w->limit < normal ? V42WATCH_RECOVER : V42WATCH_NORMAL;
    } else if (now - w->last_progress > window) {
        w->traffic = w->poll_seen = 0;
        if (w->state == V42WATCH_POLL)
            w->state = w->limit < normal ? V42WATCH_RECOVER : V42WATCH_NORMAL;
    }
    if (!outstanding && w->state == V42WATCH_RETRY)
        w->state = w->limit < normal ? V42WATCH_RECOVER : V42WATCH_NORMAL;
    if (moved || !outstanding) w->retry_seen = 0;
    if (moved && w->acks < 255) w->acks++;
    if (retry || (poll && !moved && !received)) { w->clean = now; w->acks = 0; }
    if (retry && !moved) {
        if (!w->retry_seen || now - w->first_retry > window) {
            w->retry_seen = 1; w->first_retry = now;
        } else if (now - w->first_retry >= 400 && w->state != V42WATCH_RETRY) {
            /* HST uses two T401s to initiate short training. Cutting
             * the frame too starves data on its narrow return channel
             * during recovery (test_answer_hst, BinModem profile). */
            if (w->state != V42WATCH_POLL && !e->hst_call) watch_reduce(w);
            w->state = V42WATCH_RETRY; w->stalls++;
        }
    }
    if (poll && w->traffic && !moved && !received && w->state != V42WATCH_RETRY) {
        if (!w->poll_seen || now - w->first_poll > window) {
            w->poll_seen = 1; w->first_poll = now;
        } else if (now - w->first_poll >= 400 && w->state != V42WATCH_POLL) {
            watch_reduce(w);
            w->state = V42WATCH_POLL; w->polls++;
        }
    }
    /* One quarter of the negotiated size per eight clean advances.
     * A relapse doubles the observation time up to sixteen seconds. */
    if (moved && w->limit < normal && w->acks >= 8 && now - w->clean >= (2000u << w->backoff)) {
        unsigned up = w->limit + (normal + 3) / 4;
        w->limit = (uint16_t)(up < normal ? up : normal);
        w->raises++; w->clean = now; w->acks = 0;
        w->state = up < normal ? V42WATCH_RECOVER : V42WATCH_NORMAL;
    }
}

void v42ec_line_stopped(v42ec_t *e)
{
    if (e->state == V42EC_CONNECTED) e->phase.watch.seen = 0;
    e->stopped = 1;
    e->stop_cut = e->hdlc_tx_on && e->htx.in_frame;
    e->stop_frames = e->htx.frames;
    if (e->protocol == V42EC_PROTO_MNP) mnp_line_stopped(&e->l.mnp);
}

void v42ec_line_restored(v42ec_t *e)
{
    if (e->stopped) {
        e->stopped = 0;
        if (e->hdlc_tx_on) {
            /* the frame the stop cut, if it is still going: abort it (an
             * I frame comes again through LAPM's poll); whole flags first */
            if (e->stop_cut && e->htx.in_frame && e->htx.frames == e->stop_frames)
                v42hdlc_tx_abort(&e->htx);
            v42hdlc_tx_flags(&e->htx, 2);
        }
    }
    if (e->protocol == V42EC_PROTO_MNP) mnp_line_restored(&e->l.mnp);
    else v42lapm_line_restored(&e->l.lapm);
}

int v42ec_want_retrain(const v42ec_t *e)
{
    return e->state == V42EC_CONNECTED && e->protocol == V42EC_PROTO_LAPM && !e->stopped
        && e->silent_asks < V42EC_SILENT_ASKS && e->l.lapm.cfg.n400 > V42EC_SILENT_POLLS
        && e->l.lapm.timer_rec && e->l.lapm.rc >= V42EC_SILENT_POLLS;
}

void v42ec_retrain_asked(v42ec_t *e, int begun)
{
    if (e->state != V42EC_CONNECTED || e->protocol != V42EC_PROTO_LAPM) return;
    e->silent_asks = begun ? (uint8_t)(e->silent_asks + 1) : V42EC_SILENT_ASKS;
    e->silent_ms = V42EC_SILENT_CLEAR_MS;
    if (begun) e->l.lapm.rc = 0;
}

void v42ec_tick(v42ec_t *e, unsigned ms)
{
    int ls;
    hst_link_t *L = link_poll(e, &ls, ms);

    if (e->state == V42EC_DISCONNECTED || e->state == V42EC_ASYNC) return;
    if (ms > 1000000u) ms = 1000000u;       /* as v42lapm_tick: past every timer, and an int */

    /* linked: T400 is held while the modem has not decided and counts
     * once it has decided against HST (HST_LINK_NONE, as unlinked); on an
     * HST call the window takes its place for the whole call. T400,
     * the window's wait for an LR and t_est below stand still while the
     * line is stopped: nothing can arrive */
    if (e->hst_call && v42ec__hst_window(e, L, ms)) return;
    if (e->t400 >= 0 && !e->stopped && !e->hst_call && ls != HST_LINK_UNDECIDED) {
        e->t400 -= (int)ms;
        if (e->t400 <= 0) {
            int remaining = e->t400;
            /* 7.2.1.2, 7.2.1.3: no error-correcting peer; MNP on, an LR
             * still arriving in start-stop is waited for, once and at most
             * V42EC_T400_LR_HOLD_MS (v42.h) */
            e->t400 = -1;
            if (!e->t400_held && v42ec__lr_partly_in(e)) {
                e->t400_held = T400_HOLD_LR;
                e->t400 = V42EC_T400_LR_HOLD_MS;
                return;
            }
            /* Only the default detection window on a fast answering
             * line. Count any overshoot in this tick against the hold. */
            if (!e->t400_held && e->rx_bps >= FAST_RX_BPS && !e->cfg.originator &&
                (e->cfg.t400_ms <= 0 || e->cfg.t400_ms == T400_DEFAULT_MS ||
                 e->cfg.t400_ms == V42EC_T400_ANS_MS) &&
                remaining > -ODP_HOLD_MS && v42det_odp_pending(&e->det_rx)) {
                e->t400_held = T400_HOLD_ODP;
                e->t400 = ODP_HOLD_MS + remaining;
                return;
            }
            if (e->cfg.originator) e->want_async = 1;   /* at the pattern boundary */
            else enter_async(e);
            return;
        }
    }
    if (e->t_est >= 0 && !e->stopped && !(e->hst_call && v42ec__hst_hunting(e))) {   /* HST: the window's */
        e->t_est -= (int)ms;
        if (e->t_est <= 0) {
            v42lapm_abort(&e->l.lapm, V42LAPM_R_PROTOCOL);
            v42ec__finish(e, V42EC_R_NO_SABME);
            return;
        }
    }
    if (e->protocol == V42EC_PROTO_MNP) {
        mnp_tick(&e->l.mnp, ms);
        v42ec__mnp_sync(e);
    } else if (e->state != V42EC_DETECT) {
        /* stopped, the link waits: nothing sent can be answered, and a
         * stop must not use up N400. A release still runs out */
        if (!e->stopped || e->state == V42EC_RELEASING) {
            v42lapm_tick(&e->l.lapm, ms);
            if (e->silent_asks && !e->l.lapm.timer_rec) {
                if (e->silent_ms > ms) e->silent_ms = (uint16_t)(e->silent_ms - ms);
                else e->silent_asks = 0;
            }
        }
        sync(e);
    }
    if (!e->stopped && e->state == V42EC_CONNECTED) watch_tick(e, ms);
}

int v42ec_set_rates(v42ec_t *e, int tx_bps, int rx_bps)
{
    if (tx_bps <= 0 || rx_bps <= 0) return -1;
    e->tx_bps = tx_bps; e->rx_bps = rx_bps;
    if (e->protocol == V42EC_PROTO_MNP) mnp_set_rates(&e->l.mnp, tx_bps, rx_bps);
    return 0;
}

/* -------------------------------------------------------------- user side */
size_t v42ec_write_space(const v42ec_t *e)
{
    if (e->state == V42EC_RELEASING || e->state == V42EC_DISCONNECTED) return 0;
    return ring_free(&e->txr);
}

size_t v42ec_write(v42ec_t *e, const uint8_t *data, size_t len)
{
    if (e->state == V42EC_RELEASING || e->state == V42EC_DISCONNECTED) return 0;
    return ring_put(&e->txr, data, len);
}

size_t v42ec_read_avail(const v42ec_t *e)
{
    if (e->state == V42EC_DETECT || e->state == V42EC_ESTABLISH) return 0;
    if (e->brk_have && e->brk_after < e->rxr.len) return e->brk_after;
    return e->rxr.len;
}

size_t v42ec_read(v42ec_t *e, uint8_t *data, size_t max)
{
    size_t n = v42ec_read_avail(e);
    if (n > max) n = max;
    n = ring_get(&e->rxr, data, n);
    if (e->brk_have) e->brk_after -= n < e->brk_after ? n : e->brk_after;
    if (n) sync(e);                             /* room again: unblock the receiver */
    return n;
}

int v42ec_tx_busy(const v42ec_t *e)
{
    if (e->protocol == V42EC_PROTO_MNP) {
        /* an LD the link owes goes out at the next bit */
        if (e->l.mnp.ld_due) return 1;
        if (e->hdlc_tx_on) return v42hdlc_tx_busy(&e->htx);
        return mnp2_tx_busy(&e->l.mnp.tx2) || !v42async_tx_idle(&e->atx);
    }
    return e->hdlc_tx_on && v42hdlc_tx_busy(&e->htx);
}

int v42ec_tx_idle(const v42ec_t *e)
{
    if (e->txr.len != 0) return 0;
    if (e->state == V42EC_ASYNC) return v42async_tx_idle(&e->atx);
    if (e->protocol == V42EC_PROTO_MNP) return mnp_unacked(&e->l.mnp) == 0 && !e->brk_tx_pend && v42ec__enc_idle(e);
    if (e->enc_dirty || enc_pending(e)) return 0;
    return v42lapm_unacked(&e->l.lapm) == 0 && !e->brk_tx_pend;
}

void v42ec_release(v42ec_t *e)
{
    switch (e->state) {
    case V42EC_DETECT:
    case V42EC_ASYNC:
        v42ec__finish(e, V42LAPM_R_LOCAL);
        break;
    case V42EC_ESTABLISH:
    case V42EC_CONNECTED:
        if (e->protocol == V42EC_PROTO_MNP) mnp_release(&e->l.mnp);    /* LD 255 */
        else v42lapm_release(&e->l.lapm);
        sync(e);
        break;
    default:
        break;
    }
}

void v42ec_abort(v42ec_t *e)
{
    if (e->state == V42EC_DISCONNECTED) return;
    e->rx_left = e->state == V42EC_CONNECTED && !e->reason_override;
    if (e->protocol == V42EC_PROTO_MNP) mnp_abort(&e->l.mnp);   /* only an LD owed still goes */
    else v42lapm_abort(&e->l.lapm, V42LAPM_R_LOCAL);   /* only a UA or DM owed still goes */
    e->orig_wait = 0;
    v42ec__finish(e, V42LAPM_R_LOCAL);
}

int v42ec_send_break(v42ec_t *e, int opt, int len10ms)
{
    if (e->state != V42EC_CONNECTED || e->brk_tx_pend) return -1;
    if (e->protocol == V42EC_PROTO_MNP) {
        mnp_t *m = &e->l.mnp;
        int ln = mnp_ln_of_brk(opt);
        if (ln < 0 || m->ln_code >= 0 || m->hst) return -1;   /* HST: LN codes are attention */
        if (ln == MNP_LN_INSEQ) {
            brk_pend_inseq(e, opt, len10ms);       /* feed_mnp() hands it on */
            return 0;
        }
        if (mnp_send_ln(m, ln) != 0) return -1;
        if (ln == MNP_LN_DESTRUCTIVE) {
            /* Table 4: what has not gone and what is not delivered is
             * discarded now; what the user writes from here is held until
             * the LNA, whose reset does not flush it */
            ring_reset(&e->txr); ring_reset(&e->rxr);
            v42ec__m5_restart(e);       /* what the decoder still held is of before the break too */
            e->brk_have = 0;
            e->mnp_brk = 1;
        }
        v42ec__mnp_sync(e);
        return 0;
    }
    if (opt == V42_BRK_NONDESTRUCTIVE_INSEQ) {
        if (e->l.lapm.brk_tx != 0) return -1;
        brk_pend_inseq(e, opt, len10ms);           /* feed_lapm() hands it on */
        return 0;
    }
    if (v42lapm_send_break(&e->l.lapm, opt, len10ms) != 0) return -1;
    sync(e);
    return 0;
}

int v42ec_get_break(v42ec_t *e, int *opt, int *len10ms)
{
    if (!e->brk_have || e->brk_after != 0) return 0;
    e->brk_have = 0;
    if (e->protocol == V42EC_PROTO_LAPM && e->l.lapm.brk_rx == 2) e->l.lapm.brk_rx = 0;
    *opt = e->brk_opt; *len10ms = e->brk_len;
    sync(e);
    return 1;
}

int v42ec_state(const v42ec_t *e) { return e->state; }

void v42ec_get_hst_info(const v42ec_t *e, v42ec_hst_info_t *h)
{
    if (e->hinfo.via == V42EC_HST_VIA_NONE) {
        h->via = V42EC_HST_VIA_NONE;
        h->t_flags = h->t_rates = h->t_f1 = h->o_flags = h->o_rates = h->o_f1 = -1;
        h->by = HST_XID_BY_NONE;
        return;
    }
    *h = e->hinfo;
}

/* the compression the XID agreed and the codec's counts: LAPM's fields; over
 * MNP-HST (#66), whose state has taken the union's place, the codec's own
 * (only a direction that started is agreed there: one refused released) */
static void comp_stats(const v42ec_t *e, v42ec_status_t *st)
{
    const v42lapm_t *l = &e->l.lapm;
    if (e->protocol == V42EC_PROTO_MNP) {
        st->comp_alg = e->comp_alg;
        st->comp_tx = e->comp_tx; st->comp_rx = e->comp_rx;
        if (e->comp_alg == V42EC_COMP_V42BIS) {
            const v42comp_dict_t *d = e->comp_tx ? &e->enc.bis.d : &e->dec.bis.d;
            st->comp_n2 = d->n2; st->comp_n7 = d->n7;
        } else if (e->comp_alg == V42EC_COMP_V44) {
            if (e->comp_tx) { st->v44_n2_tx = e->enc.v44.n2; st->v44_n7_tx = e->enc.v44.n7; st->v44_n8_tx = e->enc.v44.n8; }
            if (e->comp_rx) { st->v44_n2_rx = e->dec.v44.n2; st->v44_n7_rx = e->dec.v44.n7; st->v44_n8_rx = e->dec.v44.n8; }
        }
    } else if (l->v44_tx || l->v44_rx) {
        st->comp_alg = V42EC_COMP_V44;
        st->comp_tx = l->v44_tx; st->comp_rx = l->v44_rx;
        st->v44_n2_tx = l->v44_n2_tx; st->v44_n7_tx = l->v44_n7_tx; st->v44_n8_tx = l->v44_n8_tx;
        st->v44_n2_rx = l->v44_n2_rx; st->v44_n7_rx = l->v44_n7_rx; st->v44_n8_rx = l->v44_n8_rx;
    } else {
        st->comp_alg = (l->comp_tx || l->comp_rx) ? V42EC_COMP_V42BIS : V42EC_COMP_NONE;
        st->comp_tx = l->comp_tx; st->comp_rx = l->comp_rx;
        st->comp_n2 = l->comp_n2; st->comp_n7 = l->comp_n7;
    }
    if (e->comp_alg != V42EC_COMP_NONE) {
        if (e->comp_tx) ops(e)->enc_counts(e, &st->comp_in, &st->comp_out);
        if (e->comp_rx) ops(e)->dec_counts(e, &st->decomp_in, &st->decomp_out);
    }
}

void v42ec_get_status(const v42ec_t *e, v42ec_status_t *st)
{
    const v42lapm_t *l = &e->l.lapm;
    memset(st, 0, sizeof *st);
    st->state = e->state; st->reason = e->reason;
    st->protocol = e->protocol;
    st->tx_queued = e->txr.len;
    st->rx_avail = v42ec_read_avail(e);
    st->rx_frames = e->hrx.good;
    st->rx_frames_bad = e->hrx.bad_fcs + e->hrx.runts + e->hrx.aborts
                      + e->hrx.too_long + e->hrx.misaligned;
    st->async_overruns = e->async_overruns; st->async_framing = e->async_framing;
    if (e->protocol == V42EC_PROTO_MNP) {
        const mnp_t *m = &e->l.mnp;
        st->k_tx = st->k_rx = m->k;
        st->n401_tx = st->n401_rx = m->n401;
        st->unacked = mnp_unacked(m);
        st->rx_frames += m->rx2.frames;
        st->rx_frames_bad += m->rx2.bad;
        st->tx_i = m->tx_lt; st->tx_i_retx = m->tx_retx;
        st->rx_i = m->rx_lt; st->rx_i_dropped = m->rx_dropped;
        st->rx_rej = m->rx_rej;
        st->t401_expiries = m->t401_expiries; st->violations = m->violations;
        st->mnp_framing = m->framing; st->mnp_opt = m->opt;
        st->mnp_streamlined = m->layout == MNP_LAYOUT_STREAM;
        st->hst = m->hst;
        st->hst_rates = m->hst ? m->hst_rates : 0;
        st->hst_back300 = m->hst ? m->back300 : 0;
        st->attn_tx = m->attn_tx; st->attn_rx = m->attn_rx;
        st->rx_unknown = m->rx_unknown; st->rx_unknown_id = m->rx_unknown_id;
        st->peer_ld_reason = m->peer_ld_reason;
        st->peer_busy = m->state == MNP_S_CONNECTED && m->credit == 0;
        if (e->comp_alg != V42EC_COMP_NONE) comp_stats(e, st);    /* MNP5 or the XID on MNP-HST */
        return;
    }
    st->k_tx = l->k_tx; st->k_rx = l->k_rx;
    st->n401_tx = l->n401_tx; st->n401_rx = l->n401_rx;
    st->peer_busy = l->peer_busy;
    st->fcs32 = l->fcs32;
    st->unacked = v42lapm_unacked(l);
    st->tx_i = l->tx_i; st->tx_i_retx = l->tx_i_retx;
    st->rx_i = l->rx_i; st->rx_i_dropped = l->rx_i_dropped;
    st->tx_rej = l->tx_rej; st->rx_rej = l->rx_rej;
    st->t401_expiries = l->t401_expiries; st->violations = l->violations;
    comp_stats(e, st);
}
