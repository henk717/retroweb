/* V.42 endpoint, MNP's part (V.42 Annex A, decisions of the HST spec):
 * detection picking MNP, following the MNP link, its frames to the
 * framers, and the HST link's window and setup. The line bits and
 * link_poll stay in v42.c, on the per-bit path. See v42.h. */
#include <string.h>
#include "v42_priv.h"

/* -------------------------------------------------------------------- MNP */
/* MNP on: is this body an LR (complete, its FCS already checked)? An LAPM
 * frame cannot be one: its second octet is a control field */
int v42ec__is_lr(const uint8_t *f, int len)
{
    mnp_lr_t lr;
    return mnp_lr_parse(f, len, &lr) != -1;
}

/* in LAPM's establishment, an LR still leads to MNP: answerer, no ODP,
 * LAPM has taken nothing (V.42 7.2.1.3: flags first, then the frame) */
int v42ec__lr_still_taken(const v42ec_t *e)
{
    return e->cfg.mnp.enable && e->sub == 0 && e->state == V42EC_ESTABLISH
        && e->protocol == V42EC_PROTO_LAPM && e->l.lapm.state == V42LAPM_IDLE
        && e->l.lapm.established == 0;
}

/* MNP on, detection: the start-stop hunter is inside a frame that begins
 * as an LR does, its LI (2..254) and type 1 (A.6.2; is_lr's first test),
 * so T400 is held for it. A caller that sends no LR (typed text, SYN DLE
 * STX included) gets T400 as with MNP off. */
int v42ec__lr_partly_in(const v42ec_t *e)
{
    const mnp2_rx_t *h = &e->phase.hunt2;
    return e->cfg.mnp.enable && e->sub == 0 && e->state == V42EC_DETECT && mnp2_rx_in_frame(h)
        && h->len >= 2 && h->buf[0] >= 2 && h->buf[0] <= 254 && h->buf[1] == 1;
}

/* Detection picks MNP: the link starts in LAPM's place with the caller's
 * LR (f is the hunter's or the HDLC receiver's, outside the union) and
 * answers in its framing fr */
void v42ec__mnp_pick(v42ec_t *e, const uint8_t *f, int len, int fr)
{
    e->protocol = V42EC_PROTO_MNP;
    e->state = V42EC_ESTABLISH;
    e->t400 = e->t_est = -1;
    e->want_hdlc = 0;
    e->adp_strip = 0;
    e->seen_resets = 0;
    e->mnp_brk = 0;
    ring_reset(&e->rxr);                 /* the LR's characters are not the user's */
    mnp_init(&e->l.mnp, &e->cfg.mnp.link);
    if (e->tx_bps > 0) mnp_set_rates(&e->l.mnp, e->tx_bps, e->rx_bps);    /* v42ec_set_rates */
    v42hdlc_rx_set_fcs(&e->hrx, V42HDLC_FCS16);
    if (e->hst_call) {
        /* the HST profile: our 0xC0 offer, from the pump in ANS_HST */
        int st;
        hst_link_t *L = e->link_get(e->link_ctx, &st);
        if (st == HST_LINK_ON && L) mnp_hst_offer(&e->l.mnp, L);
        /* kept for the reset at this call's CONNECTED: the LI and its LI
         * octets, at most V42EC_LR_CAP (is_lr: an LI of at most 254) */
        memcpy(e->lr_cap, f, (size_t)f[0] + 1);
        e->lr_cap_len = f[0] + 1; e->lr_cap_fr = fr;
    }
    /* a refusal: LD, then DISCONNECTED */
    if (mnp_accept_lr_ex(&e->l.mnp, f, len, fr, e->mnp5_enabled && !e->hst_call) == 0 && e->hst_call)
        e->agreed_due = 1;
    v42ec__mnp_sync(e);
}

/* a break is handed up once everything received before it is in the
 * user's buffer; LN types that are no break are dropped */
void v42ec__mnp_brk_up(v42ec_t *e)
{
    int code;
    while (!e->brk_have && v42ec__drained(e) && mnp_get_ln(&e->l.mnp, &code)) {
        int opt = mnp_brk_of_ln(code);
        if (opt < 0) continue;
        brk_up(e, opt, 0);
    }
}

/* A destructive break discards partial codes, a run half handed on
 * included, and resets both rank tables. Preserve the call's traffic
 * counters. */
void v42ec__m5_restart(v42ec_t *e)
{
    mnp5_t *tx = &e->enc.m5, *rx = &e->dec.m5;
    unsigned long ti = tx->in, to = tx->out, ri = rx->in, ro = rx->out;
    if (e->comp_alg != V42EC_COMP_MNP5) return;
    mnp5_init(tx); mnp5_init(rx); e->enc_dirty = 0;
    tx->in = ti; tx->out = to; rx->in = ri; rx->out = ro;
}

/* follow what the MNP link has done: resets, state, the LT it holds,
 * busy, LNs */
void v42ec__mnp_sync(v42ec_t *e)
{
    mnp_t *m = &e->l.mnp;

    if (e->state == V42EC_DISCONNECTED) return;
    if (m->resets != e->seen_resets) {
        /* a destructive break reset the link (Tables 4 and 5): data in both
         * directions is discarded, unless it is our own break's LNA, whose
         * data was discarded when it was asked for and what the user wrote
         * since goes now (mnp.h, Breaks). One frame resets at most once,
         * and this runs after every frame. */
        if (e->state == V42EC_CONNECTED) e->phase.watch.seen = e->phase.watch.traffic = 0;
        e->seen_resets = m->resets;
        v42ec__m5_restart(e);
        if (e->mnp_brk) e->mnp_brk = 0;
        else {
            ring_reset(&e->txr); ring_reset(&e->rxr);
            e->brk_tx_pend = 0; e->brk_have = 0;
        }
    }
    switch (m->state) {
    case MNP_S_CONNECTED:
        if (e->state != V42EC_CONNECTED) {
            v42ec__watch_start(e);
            if (m->lr.mnp5 && v42ec__comp_start(e)) { mnp_release(m); return; }
        }
        e->state = V42EC_CONNECTED; e->lr_cap_len = 0; break;
    case MNP_S_DISCONNECTED: v42ec__ended(e, m->reason); return;
    default:                 e->state = V42EC_ESTABLISH; return;
    }
    /* the link holds one LT: into the ring before the next frame; through
     * the negotiated decoder, its stream running on from LT to LT */
    if (v42ec__drain(e) < 0) return;
    /* our credit is k: busy while the ring cannot take k LTs */
    mnp_set_busy(m, ring_free(&e->rxr) < (size_t)m->k * (size_t)m->n401);
    v42ec__mnp_brk_up(e);
}

/* queued user data into at most one new LT, and an in-sequence break
 * once the data written before it has gone */
static void feed_mnp(v42ec_t *e)
{
    mnp_t *m = &e->l.mnp;
    int room = mnp_can_send(m);

    if (room > 0) {
        uint8_t info[MNP_MAX_N401];
        size_t n;
        if (m->framing == 3 && room > HDLC_MAX_LT) room = HDLC_MAX_LT;
        n = v42ec__fill(e, info, (size_t)room);    /* through the agreed encoder, if any */
        if (n > 0) (void)mnp_send(m, info, (int)n);
    }
    if (e->brk_tx_pend && e->brk_tx_after == 0 && v42ec__enc_idle(e) && mnp_send_ln(m, MNP_LN_INSEQ) == 0)
        e->brk_tx_pend = 0;
}

/* the link's next frame into the framer of its framing, switching the
 * transmitter between HDLC (flags first) and start-stop at a frame's
 * boundary */
void v42ec__mnp_next(v42ec_t *e)
{
    mnp_t *m = &e->l.mnp;
    uint8_t f[MNP_MAX_BODY];
    int n;
    if (e->state == V42EC_CONNECTED) feed_mnp(e);
    n = mnp_tx_frame(m, f);
    if (n <= 0) return;
    if (m->hst_role == HST_ROLE_FWD && e->link_get && !e->link_none) {
        /* (#51) holding HST forward: our LTs sent new and again, to the
         * mailbox at each frame, where they change (none at a bit: cost) */
        int st = HST_LINK_NONE;
        hst_link_t *L = e->link_get(e->link_ctx, &st);
        if (L && st == HST_LINK_ON) { L->tx_lt = m->tx_lt; L->tx_retx = m->tx_retx; }
    }
    if (m->tx_framing == 3) {
        if (!e->hdlc_tx_on) { e->hdlc_tx_on = 1; v42hdlc_tx_flags(&e->htx, 2); }
        (void)v42hdlc_tx_frame(&e->htx, f, n, 0);
    } else {
        e->hdlc_tx_on = 0;
        (void)mnp2_tx_frame(&m->tx2, f, n);
    }
    if (m->rev_lna_out) {
        /* an LNA granting a reversal or a rate change: its closing flag is
         * waited for */
        m->rev_lna_out = 0;
        m->rev_wait = 1;
        m->rev_frame0 = e->htx.frames;
    }
    v42ec__mnp_sync(e);
}

/* ----------------------------------------------------------- the HST link */
/* an HST call: an LR may still start MNP (detection, or LAPM's
 * establishment before LAPM has taken anything) */
int v42ec__hst_hunting(const v42ec_t *e)
{
    return e->protocol != V42EC_PROTO_MNP
        && (e->state == V42EC_DETECT
            || (e->state == V42EC_ESTABLISH && e->l.lapm.established == 0));
}

/* An HST call, T400's place (decision 19): from the tick that sees our
 * training out, V42EC_HST_WINDOW_MS for an LR, then NO_EC (no start-stop,
 * whatever cfg.fallback says); on the XID path for the caller's first
 * frame (mnp.heard), there being no LR. L NULL (the modem has left ANS_HST
 * before the window began): it begins at once. A window that has run out
 * stays at 0, so a reset cannot start it again. 1 when it has ended the
 * endpoint. */
int v42ec__hst_window(v42ec_t *e, const hst_link_t *L, unsigned ms)
{
    int xid;
    /* the XID's MNP, held since the commit: at the first tick that sees our
     * forward channel's training out, its timers and frames go (once; a
     * tick, not a bit, so that the ON path at every bit pays nothing) */
    if (e->xid_call == V42EC_XID_COMMITTED && (!L || L->trained)) {
        e->xid_call = V42EC_XID_UP;
        if (e->protocol == V42EC_PROTO_MNP) mnp_line_restored(&e->l.mnp);
    }
    xid = e->xid_call == V42EC_XID_UP && e->protocol == V42EC_PROTO_MNP
          && e->state == V42EC_CONNECTED && !e->l.mnp.heard;
    if (!xid && !v42ec__hst_hunting(e)) return 0;
    if (e->hst_win < 0) {
        if (!L || L->trained) e->hst_win = V42EC_HST_WINDOW_MS;
        return 0;
    }
    /* stopped, no LR can come; on the XID path the stop is the switch
     * itself, up to the caller's back channel, and the window its limit */
    if (e->stopped && !xid) return 0;
    e->hst_win -= (int)ms;
    if (e->hst_win > 0) return 0;
    e->hst_win = 0;
    if (e->protocol == V42EC_PROTO_LAPM) v42lapm_abort(&e->l.lapm, V42LAPM_R_PROTOCOL);
    if (xid) mnp_abort(&e->l.mnp);
    v42ec__finish(e, V42EC_R_NO_EC);
    return 1;
}

/* ------------------------------------------------- HST through the XID */
/* the point of no return (decision 5): the agreement into the mailbox and
 * the info, MNP-HST in LAPM's place in the union (no LR, held until our
 * forward channel is up), the user's data kept */
static void xid_commit(v42ec_t *e, hst_link_t *L, int by)
{
    v42lapm_hst_t t = e->l.lapm.hst_theirs, o = e->l.lapm.hst_ours;
    /* answering, our response's set is the agreement; calling (#66), the
     * response's, its rates those in common with our offer */
    uint8_t rates = e->cfg.originator ? (uint8_t)(t.rates & o.rates) : o.rates;
    uint8_t flags = e->cfg.originator ? t.flags : o.flags;
    mnp_xid_t x;
    int cbad;
    e->hinfo.via = V42EC_HST_VIA_XID;
    e->hinfo.t_flags = t.c0 ? t.flags : -1; e->hinfo.t_rates = t.c0 ? t.rates : -1; e->hinfo.t_f1 = t.f1;
    e->hinfo.o_flags = o.flags; e->hinfo.o_rates = o.rates; e->hinfo.o_f1 = o.f1;
    e->hinfo.by = by;
    e->xid_call = V42EC_XID_COMMITTED;
    L->xid_by = by;
    L->agreed = 1;
    L->agreed_rates = rates;
    L->back300 = (flags & 0x08) != 0;
    L->xid_commit = 1;
    x.rates = rates;
    x.back300 = L->back300;
    /* the compression the XID agreed (#66), started while the link's
     * union still holds LAPM's agreement (mnp_start_xid writes over it):
     * calling, what a Courier's response granted beside its set
     * (V.42 bis over MNP-HST from its first LT); answering, none (our
     * response leaves it out). Refused: released once MNP stands */
    cbad = v42ec__comp_start(e);
    mnp_start_xid(&e->l.mnp, &e->cfg.mnp.link, &x, L);
    if (e->tx_bps > 0) mnp_set_rates(&e->l.mnp, e->tx_bps, e->rx_bps);
    e->protocol = V42EC_PROTO_MNP;
    v42ec__watch_start(e);
    e->state = V42EC_CONNECTED;
    e->t400 = e->t_est = -1;
    e->hst_call = 1;
    e->hst_win = -1;
    e->want_hdlc = e->want_async = 0;
    e->adp_strip = 0;
    e->seen_resets = 0;
    e->mnp_brk = 0;
    e->brk_have = 0;
    ring_reset(&e->rxr);                 /* what detection kept is not the user's */
    e->hdlc_tx_on = 1;
    v42hdlc_rx_init(&e->hrx);
    v42hdlc_rx_set_fcs(&e->hrx, V42HDLC_FCS16);
    e->hrx.tail_id = 0x07;                  /* the Courier's LNA run on after an LT it cut */
    if (cbad) mnp_release(&e->l.mnp);
}

static void xid_decline(v42ec_t *e, hst_link_t *L)
{
    e->xid_call = V42EC_XID_DECLINED;
    L->xid_declined = 1;
}

/* HST_LINK_XID, every poll (hst_link.h): our set allowed, offered, then
 * committed or declined */
void v42ec__xid_poll(v42ec_t *e, hst_link_t *L, unsigned ms)
{
    v42lapm_t *l = &e->l.lapm;
    if (e->xid_call != V42EC_XID_NONE && !L->ep_seen) {
        /* a new, zeroed mailbox: a new call, and a host that did not reset
         * us between the two */
        v42ec_set_link(e, e->link_get, e->link_ctx);
    }
    L->ep_seen = 1;
    e->link_r = L->pre_r;
    if (e->xid_call == V42EC_XID_NONE) { e->xid_call = V42EC_XID_OPEN; e->xid_ms = -1; }
    if (e->xid_call != V42EC_XID_OPEN) return;
    /* LAPM's start left: an LR picked MNP, start-stop, the end, LAPM up */
    if (e->protocol == V42EC_PROTO_MNP || (e->state != V42EC_DETECT && e->state != V42EC_ESTABLISH)) {
        xid_decline(e, L);
        return;
    }
    v42lapm_hst_allow(l, L->offer_rates);
    if (e->cfg.originator) {
        /* calling (#66): our set in our XID command (none without the
         * opening rate in our offer), the response taking it, our DM
         * handed out: the commit, the DM's bits still going (the pump's
         * cut waits for them). A response without HST (our SABME), LAPM
         * gone on without our set (no XID, or sent before the link): no
         * HST */
        if (!(L->offer_rates & V42LAPM_HST_OPEN) || l->hst_sabme
            || (l->state != V42LAPM_IDLE && l->state != V42LAPM_NEGOTIATING)) { xid_decline(e, L); return; }
        if (l->hst_ours.have) L->xid_offered = 1;
        if (l->hst_sent) xid_commit(e, L, HST_XID_BY_DM);
        return;
    }
    if (l->xid_seen && !l->hst_ours.have) { xid_decline(e, L); return; }   /* our response has no set */
    if (l->hst_sabme) { xid_decline(e, L); return; }                       /* the caller stays in LAPM */
    if (!l->hst_sent) return;
    if (e->xid_ms < 0) { e->xid_ms = 0; L->xid_offered = 1; }
    e->xid_ms += (int)ms;
    if (l->hst_dm && e->xid_ms <= V42EC_XID_COMMIT_MS) { xid_commit(e, L, HST_XID_BY_DM); return; }
    if (L->xid_cd && e->xid_ms <= V42EC_XID_COMMIT_MS) { xid_commit(e, L, HST_XID_BY_CARRIER); return; }
    if (e->xid_ms >= V42EC_XID_COMMIT_MS) xid_decline(e, L);
}

void v42ec_set_link(v42ec_t *e, hst_link_get_fn get, void *ctx)
{
    if (!e->cfg.mnp.enable && !e->hst_orig) get = NULL;     /* MNP off */
    if (get) {
        /* a link is for a call not yet decided: start that call afresh,
         * as v42ec_reset with our configuration would, so that a host
         * that links again between calls without a reset still meets the
         * next caller's LR in detection (an originator's MNP asked for
         * again: v42ec_init reads it as hst_orig). MNP5's permission is
         * the host's word on this endpoint, as the configuration is: kept
         * (v42ec_reset drops it before it comes here) */
        v42ec_cfg_t c = e->cfg;
        uint8_t mnp5 = e->mnp5_enabled;
        c.mnp.enable = c.mnp.enable || e->hst_orig;
        v42ec_init(e, &c);
        e->mnp5_enabled = mnp5;
    }
    e->link_get = get;
    e->link_ctx = get ? ctx : NULL;
    /* no HST call in progress for this link yet */
    e->hst_call = 0;
    e->link_none = 0;
    e->hst_win = -1;
    e->link_r = 0;
    e->lr_cap_len = 0;
    e->agreed_due = 0;
    e->xid_call = V42EC_XID_NONE;
    e->xid_ms = -1;
    memset(&e->hinfo, 0, sizeof e->hinfo);
}

int v42ec_linked(const v42ec_t *e) { return e->link_get != NULL; }

void v42ec_reset(v42ec_t *e, const v42ec_cfg_t *cfg)
{
    hst_link_get_fn get = e->link_get;
    void *ctx = e->link_ctx;
    int keep = 0, win = e->hst_win, n = e->lr_cap_len, fr = e->lr_cap_fr;
    unsigned r = e->link_r;
    uint8_t lr[V42EC_LR_CAP];

    /* the reset at this HST call's CONNECTED: ON now, nothing sent since
     * the last start, the same mailbox (its ring read count not gone back) */
    if (get && e->hst_call && !e->tx_seen) {
        int st;
        hst_link_t *L = get(ctx, &st);
        keep = st == HST_LINK_ON && L && L->ep_seen && L->pre_r - r < 0x80000000u;
    }
    if (keep && n > 0) memcpy(lr, e->lr_cap, (size_t)n);
    v42ec_init(e, cfg);
    if (!get) return;
    v42ec_set_link(e, get, ctx);
    if (!e->link_get || !keep) return;      /* MNP off: unlinked; or a new call */
    e->hst_call = 1;
    e->t400 = -1;
    e->hst_win = win;
    e->link_r = r;
    if (n > 0) v42ec__mnp_pick(e, lr, n, fr);      /* answered again; kept again */
}
