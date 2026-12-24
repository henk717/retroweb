/* MNP error control, the link (V.42 Annex A). See mnp.h. Clause numbers
 * are Annex A's; the values Annex A leaves open are from
 * docs/history/hst-facts.md, by section, tagged there. */
#include <string.h>
#include "mnp.h"
#include "v42_util.h"

/* establishment LD reasons (Table A.5); 4, retries out, and 255, the
 * user's, in the data phase (`MNP frames`) */
#define LD_NO_LR    1
#define LD_CONST1   2
#define LD_RETRY    4
#define LD_USER   255

/* a timer in ms: 1 when it runs out on this tick */
static int timer_run(int *t, int ms)
{
    if (*t <= 0) return 0;
    *t -= ms;
    if (*t > 0) return 0;
    *t = 0;
    return 1;
}

void mnp_cfg_default(mnp_cfg_t *c)
{
    c->k = 8;
    c->n401 = 64;
    c->opt = 2;
    c->framing = 3;
    c->t401_min_ms = 1500;
    c->n400 = 12;
}

int mnp_ln_of_brk(int brk_opt)
{
    switch (brk_opt) {
    case V42_BRK_DESTRUCTIVE_EXPEDITED: return MNP_LN_DESTRUCTIVE;
    case V42_BRK_NONDESTRUCTIVE_EXPEDITED: return MNP_LN_EXPEDITED;
    case V42_BRK_NONDESTRUCTIVE_INSEQ: return MNP_LN_INSEQ;
    default: return -1;
    }
}

int mnp_brk_of_ln(int ln_type)
{
    switch (ln_type) {
    case MNP_LN_DESTRUCTIVE: return V42_BRK_DESTRUCTIVE_EXPEDITED;
    case MNP_LN_EXPEDITED: return V42_BRK_NONDESTRUCTIVE_EXPEDITED;
    case MNP_LN_INSEQ: return V42_BRK_NONDESTRUCTIVE_INSEQ;
    default: return -1;
    }
}

/* Lb, Lf by framing; Llt, Lla by layout (A.7.5.1; `MNP frames`), shared by
 * the public formula and HST's extra LT ahead of its LA (MNP-R1) */
static void frame_parts(int framing, int layout, uint64_t *lb, uint64_t *lf, uint64_t *llt, uint64_t *lla)
{
    *lb = framing == 2 ? 10u : 8u; *lf = framing == 2 ? 7u : 4u;
    switch (layout) {
    case MNP_LAYOUT_OPT: *llt = 3; *lla = 4; break;
    case MNP_LAYOUT_STREAM: *llt = 2; *lla = 3; break;
    default: *llt = 5; *lla = 8; break;
    }
}

int mnp_t401_ms(int framing, int layout, int k, int n401, int tx_bps, int rx_bps, int floor_ms)
{
    uint64_t lb, lf, llt, lla;
    uint64_t tx = (uint64_t)clampi(tx_bps, 75, 10000000), rx = (uint64_t)clampi(rx_bps, 75, 10000000);
    uint64_t kk = (uint64_t)clampi(k, 1, 255), n = (uint64_t)clampi(n401, 1, 65535), num, den, ms;
    frame_parts(framing, layout, &lb, &lf, &llt, &lla);
    /* 2 x ((k/2) Lb (Lf + Llt + N401) / tx + Lb (Lf + Lla) / rx) in ms,
     * over the common denominator tx rx, rounded up */
    num = 1000u * (kk * lb * (lf + llt + n) * rx + 2u * lb * (lf + lla) * tx);
    den = tx * rx;
    ms = (num + den - 1u) / den + MNP_TRT_MS;
    if (ms > 3600000u) ms = 3600000u;
    return (int)ms < floor_ms ? floor_ms : (int)ms;
}

/* HST: what T401 adds to the formula (mnp.h): the far end's one LT ahead
 * of its LA, at rx_bps, and the back receiver's hold-back when what we
 * receive is the back channel */
static int hst_t401_extra(const mnp_t *m)
{
    uint64_t lb, lf, llt, lla, rx, bits;
    int lat;
    frame_parts(m->framing, m->layout, &lb, &lf, &llt, &lla);
    rx = (uint64_t)clampi(m->rx_bps, 75, 10000000);
    bits = lb * (lf + llt + (uint64_t)m->n401);
    lat = m->rx_bps <= 300 ? MNP_HST_LAT_300_MS : m->rx_bps <= 450 ? MNP_HST_LAT_450_MS : 0;
    return (int)((bits * 1000u + rx - 1u) / rx) + lat;
}

/* T401 and T404 for the parameters and rates in force. T404 from the rate
 * we receive LTs at: 3 s at 2400 bit/s and above, 7 s below (`Timers`) */
static void timers_again(mnp_t *m)
{
    m->t401_ms = mnp_t401_ms(m->framing, m->layout, m->k, m->n401, m->tx_bps, m->rx_bps, m->cfg.t401_min_ms);
    if (m->hst) m->t401_ms = imin(m->t401_ms + hst_t401_extra(m), 3600000);
    m->t404_ms = m->rx_bps >= 2400 ? 3000 : 7000;
}

void mnp_init(mnp_t *m, const mnp_cfg_t *c)
{
    memset(m, 0, sizeof *m);
    m->cfg = *c;
    m->cfg.k = clampi(c->k, 1, MNP_MAX_K);
    m->cfg.n401 = clampi(c->n401, 1, MNP_MAX_N401);
    m->cfg.opt = c->opt & 3;
    m->cfg.framing = clampi(c->framing, 2, 3);
    m->cfg.t401_min_ms = clampi(c->t401_min_ms, 1, 60000);
    m->cfg.n400 = clampi(c->n400, 1, 255);
    m->state = MNP_S_IDLE;
    m->framing = m->cfg.framing;
    m->k = m->cfg.k;
    m->n401 = m->cfg.n401;
    m->rx_n401 = m->n401;
    m->layout = MNP_LAYOUT_STD;
    m->tx_bps = m->rx_bps = 2400;
    m->last_nr = -1;
    m->ln_code = -1;
    m->vsa = m->vra = 1;
    m->rate_lna = 0;
    m->rx_layout = MNP_LAYOUT_STD;
    m->gb_nr = -1;
    mnp2_tx_init(&m->tx2);
    mnp2_rx_init(&m->rx2, MNP_MAX_BODY);
    timers_again(m);
}

/* the framing frames go in now */
static int cur_framing(const mnp_t *m)
{
    return m->state == MNP_S_CONNECTED ? m->framing : m->est_framing;
}

/* the end: with an LD of this reason (0 none) when a framing is known */
static void finish(mnp_t *m, int ld_reason, int reason)
{
    int fr = cur_framing(m);
    if (m->state == MNP_S_DISCONNECTED) return;
    if (ld_reason > 0 && fr != 0) {
        m->ld_due = 1;
        m->ld_reason = ld_reason;
        m->tx_framing = fr;
        /* the layout of the data phase (HST: `02 reason`), else standard */
        m->ld_layout = m->state == MNP_S_CONNECTED ? m->layout : MNP_LAYOUT_STD;
    }
    m->state = MNP_S_DISCONNECTED;
    m->reason = reason;
    m->t401 = m->t402 = m->t404 = m->ln_t = m->est_t = 0;
}

/* credit we give: none while the user is busy, else the window */
static int credit_now(const mnp_t *m)
{
    return m->busy ? 0 : m->k;
}

int mnp_accept_lr(mnp_t *m, const uint8_t *f, int len, int framing_in)
{
    return mnp_accept_lr_ex(m, f, len, framing_in, 0);
}

int mnp_accept_lr_ex(mnp_t *m, const uint8_t *f, int len, int framing_in, int allow_mnp5)
{
    mnp_lr_t theirs, ours;
    int r;
    if (m->state != MNP_S_IDLE) return MNP_R_PROTOCOL;
    m->est_framing = framing_in == 2 ? 2 : 3;
    r = mnp_lr_parse(f, len, &theirs);
    if (r >= 0 && theirs.have_c0) {
        m->lr_c0_have = 1; m->lr_c0_flags = theirs.c0_flags; m->lr_c0_rates = theirs.c0_rates;
    }
    if (r == MNP_LR_BAD_CONST1) {                         /* A.7.1.5.1 */
        finish(m, LD_CONST1, MNP_R_NEGOTIATION);
        return MNP_R_NEGOTIATION;
    }
    memset(&ours, 0, sizeof ours);
    ours.const1 = 2;
    ours.mnp5 = (uint8_t)(allow_mnp5 != 0);
    ours.framing = m->cfg.framing;
    ours.k = m->cfg.k;
    ours.n401 = m->cfg.n401;
    ours.have_opt = 1;
    ours.opt = m->cfg.opt;
    ours.have_c0 = m->hst_offer;
    ours.c0_flags = MNP_C0_HST;
    ours.c0_rates = m->hst_offer_rates;
    /* an LR we cannot take: code 3 is the initiator's only (Table A.5
     * Note), the responder says it had no LR it could use */
    if (r < 0 || mnp_lr_merge(&ours, &theirs, m->hst_offer, &m->lr) < 0) {
        finish(m, LD_NO_LR, MNP_R_NEGOTIATION);
        return MNP_R_NEGOTIATION;
    }
    m->framing = m->lr.framing;
    m->k = imin(m->lr.k, MNP_MAX_K);
    m->n401 = m->lr.n401;
    m->opt = m->lr.have_opt ? m->lr.opt : 0;
    /* parameter 8 bit 0 (value 1) agreed: N401 256 both ways (A.6.4.1.8) */
    if (m->opt & 1) m->n401 = MNP_MAX_N401;
    m->rx_n401 = m->n401;
    m->layout = (m->opt & 2) ? MNP_LAYOUT_OPT : MNP_LAYOUT_STD;
    m->rx_layout = m->layout;
    if (m->lr.have_c0) {
        /* the HST profile: bit 0 from both, a rate in common; the
         * streamlined layouts when both LRs carry a non-zero parameter 8
         * (`MNP frames`, [BM]) */
        m->hst_rates = m->lr.c0_rates;
        m->back300 = (m->lr.c0_flags & MNP_C0_BACK300) != 0;
        m->hst = (m->lr.c0_flags & MNP_C0_HST) && m->hst_rates != 0;
    }
    if (m->hst) {
        m->streamlined = m->lr.have_opt && m->lr.opt != 0 && theirs.opt != 0;
        if (m->streamlined) m->layout = MNP_LAYOUT_STREAM;
        m->rx_layout = m->streamlined ? MNP_LAYOUT_STREAM : MNP_LAYOUT_ANY;
    }
    m->state = MNP_S_CONFIRMING;
    m->lr_due = 1;
    m->lr_tries = 0;
    timers_again(m);
    return 0;
}

/* our LR again (A.7.1.3) on T401 or a bad frame; after one such resend,
 * the next T401 expiry or bad frame rejects the connection (A.7.1.4).
 * A failure while the resend it asked for has not gone yet counts for
 * nothing: rejection comes only "after resending". A resend for a
 * repeated LR does not count as that resend (the lenient reading). */
static void lr_failure(mnp_t *m)
{
    if (m->lr_due) return;
    if (m->est_fail >= 1) { finish(m, LD_NO_LR, MNP_R_N400); return; }
    m->est_fail++;
    m->lr_due = 1;
}

/* the caller's LR again (A.7.1.3 c): our LR again, never a rejection;
 * at most N400 of ours in all, so the wait is bounded */
static void lr_repeated(mnp_t *m)
{
    if (m->lr_tries >= m->cfg.n400) finish(m, LD_NO_LR, MNP_R_N400);
    else m->lr_due = 1;
}

/* the sequence state at its start: on link up, and after a destructive
 * break, when "all state variables ... except those pertaining to break
 * transfer, are reset to their initial values" (Tables 4 and 5 note a) */
static void seq_init(mnp_t *m, int credit)
{
    m->vs = m->nxt = m->vh = 1;
    m->ack = 0;
    m->credit = imin(credit, m->k);
    m->last_nr = -1;
    m->retries = 0;
    m->stall = 0;
    m->gb_nr = -1;
    m->vr = 1;
    m->dup_seen = 0;
    m->rx_unacked = 0;
    m->la_due = 0;
    m->adv_credit = m->k;          /* R(k) at the start: the LRs' k (A.6.3.10) */
    m->hold_len = m->hold_pos = 0;
    m->t401 = m->t402 = 0;
    m->t404 = m->t404_ms;
}

static void link_up(mnp_t *m, int credit)
{
    m->state = MNP_S_CONNECTED;
    seq_init(m, credit);
    m->lr_due = 0;
    m->est_t = 0;
}

/* a destructive break took effect: the link starts its sequences again */
static void brk_reset(mnp_t *m)
{
    seq_init(m, m->k);
    m->resets++;
}

/* LTs stored and not acknowledged; of them, sent at least once */
static int stored(const mnp_t *m) { return (uint8_t)(m->vs - 1 - m->ack); }
static int sent(const mnp_t *m)   { return (uint8_t)(m->vh - 1 - m->ack); }

static void on_la(mnp_t *m, int nr, int nk)
{
    int advanced, dup, off = (uint8_t)(nr - m->ack);
    m->rx_la++;
    if (off > sent(m)) { m->violations++; return; }      /* N(R) never sent */
    advanced = off != 0;
    dup = !advanced && m->last_nr == nr;
    m->last_nr = nr;
    m->stall = 0;                                         /* the far end answers */
    m->credit = imin(nk, m->k);                           /* A.6.6.2.2 */
    if (advanced) {
        int pos;
        m->ack = (uint8_t)nr;
        m->retries = 0;
        m->gb_nr = -1;
        pos = (uint8_t)(m->nxt - m->ack);
        if (pos == 0 || pos > (uint8_t)(m->vh - m->ack)) m->nxt = (uint8_t)(m->ack + 1);
    }
    if (stored(m) == 0) m->t401 = 0;
    else if (advanced || m->t401 == 0) m->t401 = m->t401_ms;
    if (dup && sent(m) > 0 && m->credit > 0) {           /* A.7.3.5 a: go back */
        if (m->hst) {                                     /* HST: once per N(R) (mnp.h) */
            if (m->gb_nr == nr) return;
            m->gb_nr = nr;
        }
        if (m->retries >= m->cfg.n400) { finish(m, LD_RETRY, MNP_R_N400); return; }
        m->retries++;
        m->nxt = (uint8_t)(m->ack + 1);
    }
}

static void on_lt(mnp_t *m, int ns, const uint8_t *d, int n)
{
    m->rx_lt++;
    if (n < 1 || n > m->rx_n401) { m->rx_bad++; m->la_due = 1; return; }
    if (ns == m->vr) {
        /* no room: discarded, an LA (A.7.3.2.3) */
        if (credit_now(m) == 0 || m->hold_pos < m->hold_len) { m->rx_dropped++; m->la_due = 1; return; }
        memcpy(m->hold, d, (size_t)n);
        m->hold_len = n;
        m->hold_pos = 0;
        m->vr++;
        m->rx_unacked++;
        m->dup_seen = 0;
        if (m->t402 == 0) m->t402 = m->t401_ms / 2;      /* T402 = T401 / 2 (A.7.5.2) */
        if (m->k == 1) m->la_due = 1;
    } else if (ns == (uint8_t)(m->vr - 1) && !m->dup_seen) {
        m->dup_seen = 1;                                  /* the first one: no LA */
    } else {
        m->la_due = 1;                                    /* out of sequence */
    }
}

/* the highest agreed rate code at most the cap; the lowest agreed if
 * none is that low */
static int cap_code(const mnp_t *m)
{
    int c;
    for (c = m->hst_cap; c >= 2; c--)
        if ((m->hst_rates >> c) & 1) return c;
    for (c = 2; c <= 7; c++)
        if ((m->hst_rates >> c) & 1) return c;
    return 2;
}

/* HST, holding back: the backlog over which we ask for the forward
 * channel, what our back channel drains in MNP_HST_DRAIN_MS */
static size_t hst_backlog(const mnp_t *m)
{
    size_t d = (size_t)m->tx_bps * MNP_HST_DRAIN_MS / 8000u;
    return d > MNP_HST_BACKLOG ? d : MNP_HST_BACKLOG;
}

static void hst_hold(mnp_t *m)
{
    m->attn_hold = 1;
    m->attn_hold_ms = 0;
}

/* HST: an attention code received (mnp.h; `Data and attention`) */
static void hst_attn(mnp_t *m, int code)
{
    int act = code >> 4, r = code & 15;
    /* 0x0R is a reversal too: a Courier V.Everything sent 0x04 holding
     * back at 9600 and, given our LNA, stopped its back channel and trained
     * forward at 9600, as it does after 0x14 (hst-facts `Reversal`, [REC]) */
    if (act == 0) act = 1;
    if (act > 3 || r < 2 || r > 7 || !((m->hst_rates >> r) & 1)) {
        m->violations++;                                  /* an LNA, nothing more */
        return;
    }
    if (act == 1) {                                       /* 0x1R: the forward channel at R */
        if (m->hst_role != HST_ROLE_FWD) { m->violations++; return; }
        m->rev_grant = 1;
        m->rev_code = r;
        hst_hold(m);
        if (r > m->hst_cap) m->cap_due = 1;               /* granted, then our 0x2R at the cap */
        return;
    }
    if (m->hst_role == HST_ROLE_BACK && r > m->hst_cap) { /* never received above max_up */
        m->violations++;
        m->cap_due = 2;
        return;
    }
    /* 0x2R, 0x3R: the pump's. Holding forward, once our LNA has gone
     * (it goes at the old rate, ahead of the change); holding back, the
     * holder's own change, at once */
    if (m->hst_role == HST_ROLE_FWD) m->rate_grant = code;
    else m->rate_order = code;
    hst_hold(m);
}

static void on_ln(mnp_t *m, int nsa, int code)
{
    if (nsa == m->vra && m->hst) {                        /* attention, not a break */
        m->vra++;
        m->attn_rx = code;
        m->attn_cmp = 1;
        hst_attn(m, code);
    } else if (m->hst && nsa == (uint8_t)(m->vra - 1) && (!m->attn_cmp || code != m->attn_rx)) {
        /* HST: the last N(SA) with a new code is a new attention, not a
         * repeat. A Courier sent 0x35, 0x36 and 0x37 all with N(SA) 1, and
         * each was carried out (hst-facts.md `Rate changes`, [REC]); Annex
         * A would take the second and third for repeats of the first. V(RA)
         * stays; the same code again is a repeat (below: an LNA alone),
         * unless the state it asked for has since changed another way
         * (attn_cmp 0: our own LN acknowledged, a reversal, the forward
         * rate moved off it), when the same code is a new request too */
        m->attn_rx = code;
        m->attn_cmp = 1;
        hst_attn(m, code);
    } else if (nsa == m->vra) {                           /* A.7.4.3 */
        /* no room: neither taken nor acknowledged; it comes again */
        if (m->lnq_n == MNP_LNQ) return;
        m->lnq[m->lnq_n++] = code;
        m->vra++;
        m->attn_rx = code;
        /* Table 5, destructive: what has not gone and what is not
         * delivered is discarded, the sequences start again; the LNA
         * follows (A.6.7.1.4). While our own LN 1 waits for its LNA, that
         * LNA's reset is the one (Table 4): one reset per break. */
        if (code == MNP_LN_DESTRUCTIVE && !m->brk_wait) brk_reset(m);
    }
    m->lna_due = 1;
    m->lna_nr = (uint8_t)nsa;
}

static void on_lna(mnp_t *m, int nr)
{
    if (m->ln_code < 0) return;
    if (nr == m->vsa) {                                   /* A.7.4.6 */
        if (m->hst && (m->ln_code >> 4) == 1) {           /* our 0x1R granted */
            m->rev_rx = 1;
            m->rev_code = m->ln_code & 15;
        } else if (m->hst && m->hst_role == HST_ROLE_BACK && ((m->ln_code >> 4) == 2 || (m->ln_code >> 4) == 3)) {
            m->rate_order = m->ln_code;                   /* ours granted: the receiver follows */
        }
        if (m->hst && ((m->ln_code >> 4) == 2 || (m->ln_code >> 4) == 3)) m->rate_lna = 1;
        if (m->hst) m->attn_cmp = 0;                      /* our change taken: the far end's last code is stale */
        m->vsa++;
        m->ln_code = -1;
        m->ln_send = 0;
        m->ln_t = 0;
        if (m->brk_wait) { m->brk_wait = 0; brk_reset(m); }   /* Table 4 note a */
    } else if (m->ln_tries - 1 >= m->cfg.n400) {
        /* sent again on each wrong LNA (A.7.4.7), counted with T401's
         * retransmissions (A.7.4.8): a far end that keeps answering so
         * does not hold the link for ever */
        finish(m, LD_RETRY, MNP_R_N400);
    } else {
        m->ln_send = 1;                                   /* A.7.4.7 */
    }
}

void mnp_rx_bad(mnp_t *m)
{
    m->rx_bad++;
    if (m->state == MNP_S_CONFIRMING) lr_failure(m);      /* A.7.1.3 b */
    else if (m->state == MNP_S_CONNECTED) m->la_due = 1;  /* A.7.3.3 a */
}

/* HST, the caller's layout not known (rx_layout MNP_LAYOUT_ANY): both
 * readings of a frame. One fits: the caller's layout is that one's. Both
 * fit: if exactly one is an LT in sequence (N(S) = V(R)) the layout is
 * that one's and so is the frame; if they are of different types and
 * neither is, the frame is not acted on (-1: an LA asks for it again),
 * so a standard LNA is never data and a streamlined LT never an LD;
 * else the tie rule of mnp_hdr_parse (no LT in sequence either way). An
 * LR teaches nothing (always standard). Only once connected (V(R)). */
static int parse_learn(mnp_t *m, const uint8_t *f, int len, mnp_hdr_t *h)
{
    mnp_hdr_t a, s;
    int r = mnp_hdr_parse(f, len, MNP_LAYOUT_ANY, m->state == MNP_S_CONNECTED ? m->vr : 1, h);
    int ra, rs, fa, fs, ain, sin;
    if (m->state != MNP_S_CONNECTED || r != 0 || h->type == MNP_LR) return r;
    ra = mnp_hdr_parse(f, len, m->layout | MNP_RX_ALL, -1, &a);
    rs = mnp_hdr_parse(f, len, MNP_LAYOUT_STREAM, -1, &s);
    fa = ra == 0 && a.layout != MNP_LAYOUT_STREAM;          /* the standard reading fits */
    fs = rs == 0 && s.layout == MNP_LAYOUT_STREAM;          /* the streamlined one does */
    if (fa != fs) {
        m->rx_layout = fs ? MNP_LAYOUT_STREAM : (m->layout | MNP_RX_ALL);
        return r;
    }
    ain = a.type == MNP_LT && a.ns == m->vr;
    sin = s.type == MNP_LT && s.ns == m->vr;
    if (ain != sin) {
        m->rx_layout = sin ? MNP_LAYOUT_STREAM : (m->layout | MNP_RX_ALL);
        *h = sin ? s : a;
        return 0;
    }
    return a.type != s.type ? -1 : r;
}

/* HST, connected, the caller's layout streamlined: the short frames a
 * Courier V.Everything sent on the bench (hst-facts "MNP frames", [REC]),
 * which no streamlined type collides with: an LT of n octets, `N(S)<<4 |
 * (8 + n), octets`, its N(S) the one nearest V(R) with those 4 high bits
 * (seen: n 1 `19 0D`, 2 `FA 7E 2F`, 3 `FB 2B 2B 2B`, [REC] 2026-12-04 to
 * 12-09; 4 to 7 by the same rule, [OURS]; before #66 only n 1 was taken,
 * and a Courier resent each other one and the LTs behind it); an
 * LA with an LT, `08 N(S) N(R) N(k) octets`; and `03 N(R) N(k)`, which it
 * sends straight after its LA when an LT of ours is lost (N(R) the last it
 * took): an LA, and the go-back it asks at once (the LA before it makes it
 * a repeat), not a T401 or its next LA ~2 s on. 1 when f was one (acted on) */
static int usr_short(mnp_t *m, const uint8_t *f, int len)
{
    if (len >= 2 && (f[0] & 0x0F) >= 0x09 && len == 1 + (f[0] & 0x0F) - 8) {
        int d = ((f[0] >> 4) - m->vr) & 15;
        if (d >= 8) d -= 16;
        m->heard = 1;
        on_lt(m, (uint8_t)(m->vr + d), f + 1, len - 1);
        return 1;
    }
    if (len == 3 && f[0] == 0x03) {
        m->heard = 1;
        m->rx_rej++;
        on_la(m, f[1], f[2]);
        if (m->state == MNP_S_CONNECTED && sent(m) > 0 && m->credit > 0 && m->gb_nr != f[1] && f[1] == m->ack) {
            if (m->retries >= m->cfg.n400) { finish(m, LD_RETRY, MNP_R_N400); return 1; }
            m->retries++;
            m->gb_nr = f[1];
            m->nxt = (uint8_t)(m->ack + 1);
        }
        return 1;
    }
    if (len >= 5 && f[0] == 0x08) {
        m->heard = 1;
        on_la(m, f[2], f[3]);
        if (m->state == MNP_S_CONNECTED) on_lt(m, f[1], f + 4, len - 4);   /* unless the LA ended it */
        return 1;
    }
    return 0;
}

void mnp_rx_frame(mnp_t *m, const uint8_t *f, int len)
{
    mnp_hdr_t h;
    int r;
    if (m->state != MNP_S_CONFIRMING && m->state != MNP_S_CONNECTED) return;
    if (m->hst && m->state == MNP_S_CONNECTED && m->rx_layout == MNP_LAYOUT_STREAM && usr_short(m, f, len)) return;
    /* plain MNP: Annex A's layouts only; HST: every layout (mnp.h) */
    if (m->hst && m->rx_layout == MNP_LAYOUT_ANY) r = parse_learn(m, f, len, &h);
    else r = mnp_hdr_parse(f, len, m->hst ? m->rx_layout : m->layout,
                           m->state == MNP_S_CONNECTED ? m->vr : 1, &h);
    if (r == MNP_PARSE_UNKNOWN) {
        /* counted and dropped, unacknowledged (`MNP frames`) */
        m->rx_unknown++;
        m->rx_unknown_id = f[0];
        return;
    }
    if (r < 0) { mnp_rx_bad(m); return; }
    m->heard = 1;                                         /* the far end is there (mnp_start_xid) */
    /* our destructive LN is out: data from the far end is discarded, and
     * its LAs speak of the sequences about to start again (Table 4) */
    if (m->brk_wait && (h.type == MNP_LT || h.type == MNP_LA)) {
        if (h.type == MNP_LT) { m->rx_lt++; m->rx_dropped++; }
        return;
    }
    switch (h.type) {
    case MNP_LR:
        if (m->state == MNP_S_CONFIRMING) lr_repeated(m);   /* A.7.1.3 c */
        return;
    case MNP_LD:
        m->peer_ld_reason = h.reason;
        finish(m, 0, MNP_R_PEER_DISC);
        return;
    case MNP_LA:
        if (m->state == MNP_S_CONFIRMING) {               /* A.7.1.3 */
            link_up(m, h.nk);
            m->last_nr = h.nr;
            return;
        }
        on_la(m, h.nr, h.nk);
        return;
    case MNP_LT:
        if (m->state == MNP_S_CONFIRMING) {
            /* the confirming LA was lost: up, this LT dropped, an LA */
            link_up(m, m->k);
            m->rx_lt++;
            m->rx_dropped++;
            m->la_due = 1;
            return;
        }
        on_lt(m, h.ns, h.data, h.dlen);
        return;
    case MNP_LN:
        if (m->state == MNP_S_CONNECTED) on_ln(m, h.ns, h.code);
        return;
    case MNP_LNA:
        if (m->state == MNP_S_CONNECTED) on_lna(m, h.nr);
        return;
    default:
        return;
    }
}

/* can an LT go now, new or again? Within the credit (A.7.3.1, A.7.3.4) */
static int lt_ready(const mnp_t *m)
{
    int pos = (uint8_t)(m->nxt - m->ack);
    return !m->brk_wait && !m->attn_hold && m->nxt != m->vs && pos <= m->credit;
}

static int build(uint8_t *f, int layout, const mnp_hdr_t *h)
{
    return mnp_hdr_build(f, MNP_MAX_BODY, layout, h);
}

static int send_la(mnp_t *m, uint8_t *f)
{
    mnp_hdr_t h;
    memset(&h, 0, sizeof h);
    h.type = MNP_LA;
    h.nr = (uint8_t)(m->vr - 1);
    h.nk = credit_now(m);
    m->tx_la++;
    m->t404 = m->t404_ms;
    if (m->conf_la) {
        /* through the XID, the confirming LA: N(R) 0; the LTs taken are
         * still owed, by the LA after it (mnp.h) */
        m->conf_la = 0;
        if (h.nr != 0) {
            h.nr = 0;
            m->adv_credit = h.nk;
            m->la_due = 1;
            return build(f, m->layout, &h);
        }
    }
    m->adv_credit = h.nk;
    m->rx_unacked = 0;
    m->la_due = 0;
    m->t402 = 0;
    return build(f, m->layout, &h);
}

static int send_lt(mnp_t *m, uint8_t *f)
{
    mnp_hdr_t h;
    uint8_t ns = m->nxt;
    int slot = ns % MNP_MAX_K;
    if (ns == m->vh) {
        m->vh++;
        m->tx_lt++;
    } else {
        m->tx_retx++;
        if (ns == (uint8_t)(m->ack + 1)) m->t401 = 0;     /* restarted below */
    }
    memset(&h, 0, sizeof h);
    h.type = MNP_LT;
    h.ns = ns;
    h.data = m->slot[slot];
    h.dlen = m->slot_len[slot];
    m->nxt++;
    if (m->t401 == 0) m->t401 = m->t401_ms;
    return build(f, m->layout, &h);
}

/* HST, our transmitter the slow channel: the far end's forward faster */
static int hst_slow(const mnp_t *m)
{
    return m->hst && m->tx_bps > 0 && m->tx_bps < m->rx_bps;
}

int mnp_tx_frame(mnp_t *m, uint8_t *f)
{
    mnp_hdr_t h;
    memset(&h, 0, sizeof h);
    if (m->ld_due) {                                      /* tx_framing set by finish */
        m->ld_due = 0;
        h.type = MNP_LD;
        h.reason = m->ld_reason;
        return build(f, m->ld_layout, &h);
    }
    m->tx_framing = cur_framing(m);
    if (m->xid && m->stopped) return 0;                   /* held until our forward channel is up */
    if (m->state == MNP_S_CONFIRMING) {
        if (!m->lr_due) return 0;
        m->lr_due = 0;
        m->lr_tries++;
        m->est_t = MNP_T401_EST_MS;
        return mnp_lr_build(f, MNP_MAX_BODY, &m->lr);
    }
    if (m->state != MNP_S_CONNECTED) return 0;
    /* expedited LNs at once, "immediately following the transmission in
     * progress", ahead of an LNA too: when both ends break at once each
     * LN then meets the other end's break still waiting, one reset each;
     * a non-expedited one once the LTs pending at its request are
     * acknowledged (A.7.4.1) */
    if (m->ln_send && m->ln_code >= 0 && (m->ln_code != MNP_LN_INSEQ || stored(m) == 0)) {
        m->ln_send = 0;
        m->ln_tries++;
        m->ln_t = m->t401_ms;
        m->attn_tx = m->ln_code;
        h.type = MNP_LN;
        h.ns = m->vsa;
        h.code = m->ln_code;
        if (m->own_rc == 1) {
            /* (#51) our own 0x2R as holder: carried out once this LN's
             * closing flag is out, as a grant's LNA (v42_mnp.c); a repeat
             * at T401 is not carried out again */
            m->own_rc = 2;
            m->rate_grant = m->ln_code;
            m->rev_lna_out = 1;
        }
        return build(f, m->layout, &h);           /* standard unless streamlined */
    }
    if (m->lna_due) {
        m->lna_due = 0;
        h.type = MNP_LNA;
        h.nr = m->lna_nr;
        if (m->rev_grant || m->rate_grant) m->rev_lna_out = 1;   /* it grants a reversal or a change */
        return build(f, m->layout, &h);
    }
    {
        int ready = lt_ready(m), half = m->k / 2 > 0 ? m->k / 2 : 1;
        /* A.7.3.3: an LA when due, for LTs taken when we have none to send
         * or k/2 of them, and when credit comes back. HST on the slow
         * channel: for any LT taken, before our next LT (MNP_HST_BACK_N401;
         * while the far end's LTs keep coming ours waits for a gap, as a
         * Courier's does there) */
        if (!m->brk_wait && (m->la_due || (m->rx_unacked > 0 && (!ready || hst_slow(m) || m->rx_unacked >= half))
                             || (m->adv_credit == 0 && credit_now(m) > 0)))
            return send_la(m, f);
        if (ready) return send_lt(m, f);
    }
    return 0;
}

/* a break LN (types 1 to 3) holds the user's data until its LNA (Table 4) */
static int ln_holds_data(const mnp_t *m)
{
    return !m->hst && m->ln_code >= MNP_LN_DESTRUCTIVE && m->ln_code <= MNP_LN_INSEQ;
}

int mnp_can_send(const mnp_t *m)
{
    if (m->state != MNP_S_CONNECTED || stored(m) >= m->k || ln_holds_data(m)) return 0;
    return hst_slow(m) && m->n401 > MNP_HST_BACK_N401 ? MNP_HST_BACK_N401 : m->n401;
}

int mnp_send(mnp_t *m, const uint8_t *d, int n)
{
    int slot;
    if (n < 1 || n > mnp_can_send(m)) return -1;
    slot = m->vs % MNP_MAX_K;
    memcpy(m->slot[slot], d, (size_t)n);
    m->slot_len[slot] = (uint16_t)n;
    m->vs++;
    /* no credit: T401 bounds the wait for it */
    if (m->credit == 0 && m->t401 == 0) m->t401 = m->t401_ms;
    return 0;
}

int mnp_unacked(const mnp_t *m)
{
    return m->state == MNP_S_CONNECTED ? stored(m) : 0;
}

int mnp_rx_avail(const mnp_t *m, const uint8_t **p)
{
    if (m->hold_pos >= m->hold_len) return 0;
    if (p) *p = m->hold + m->hold_pos;
    return m->hold_len - m->hold_pos;
}

void mnp_rx_consume(mnp_t *m, int n)
{
    if (n <= 0) return;
    m->hold_pos += imin(n, m->hold_len - m->hold_pos);
    if (m->hold_pos >= m->hold_len) m->hold_pos = m->hold_len = 0;
}

void mnp_set_busy(mnp_t *m, int busy)
{
    busy = busy != 0;
    if (busy && !m->busy) m->la_due = 1;      /* N(k) 0 at once */
    m->busy = busy;                           /* cleared: the credit rule sends it */
}

int mnp_send_ln(mnp_t *m, int code)
{
    if (m->state != MNP_S_CONNECTED || m->ln_code >= 0) return -1;
    m->ln_code = code & 0xFF;
    m->ln_send = 1;
    m->ln_tries = 0;
    if (m->ln_code == MNP_LN_DESTRUCTIVE && !m->hst) {
        /* Table 4, destructive: LTs not yet sent are discarded, nothing
         * more goes and what comes is discarded until the LNA, then the
         * sequences start again; what is not delivered is discarded */
        m->brk_wait = 1;
        m->vs = m->nxt = m->vh;
        m->t401 = m->t402 = 0;
        m->retries = m->stall = 0;
        m->la_due = 0;
        m->rx_unacked = 0;
        m->hold_len = m->hold_pos = 0;
    }
    return 0;
}

int mnp_get_ln(mnp_t *m, int *code)
{
    if (m->lnq_n == 0) return 0;
    *code = m->lnq[0];
    memmove(m->lnq, m->lnq + 1, (size_t)(m->lnq_n - 1) * sizeof m->lnq[0]);
    m->lnq_n--;
    return 1;
}

void mnp_tick(mnp_t *m, unsigned ms)
{
    int t = ms > 60000u ? 60000 : (int)ms;
    if (m->stopped || t == 0) return;
    if (m->state == MNP_S_CONFIRMING) {
        if (timer_run(&m->est_t, t)) lr_failure(m);      /* A.7.1.3 a */
        return;
    }
    if (m->state != MNP_S_CONNECTED) return;
    if (timer_run(&m->t401, t)) {                         /* A.7.3.5 b */
        m->t401_expiries++;
        m->gb_nr = -1;                                    /* a repeated N(R) may go back again */
        if (stored(m) > 0) {
            /* HST: while an attention holds our LTs (bounded,
             * MNP_HST_HOLD_MAX_MS) none can go, so an expiry counts no retry */
            if (m->attn_hold) {
                if (m->credit > 0) m->nxt = (uint8_t)(m->ack + 1);
            } else if (m->credit > 0) {
                /* again from the first unacknowledged LT; N400 of them (A.7.3.6) */
                if (m->retries >= m->cfg.n400) { finish(m, LD_RETRY, MNP_R_N400); return; }
                m->retries++;
                m->nxt = (uint8_t)(m->ack + 1);
            } else {
                /* no credit: nothing to send again; N400 T401s with no LA
                 * at all is a dead far end */
                if (m->stall >= m->cfg.n400) { finish(m, LD_RETRY, MNP_R_N400); return; }
                m->stall++;
            }
            m->t401 = m->t401_ms;
        }
    }
    if (timer_run(&m->t402, t) && m->rx_unacked > 0) m->la_due = 1;   /* A.7.3.3 g */
    if (timer_run(&m->t404, t)) m->la_due = 1;                        /* A.7.3.3 d */
    if (timer_run(&m->ln_t, t) && m->ln_code >= 0) {                  /* A.7.4.7, A.7.4.8 */
        /* N400 retransmissions, as for an LT */
        if (m->ln_tries - 1 >= m->cfg.n400) finish(m, LD_RETRY, MNP_R_N400);
        else m->ln_send = 1;
    }
}

void mnp_line_stopped(mnp_t *m)
{
    m->stopped = 1;
}

void mnp_line_restored(mnp_t *m)
{
    m->stopped = 0;
}

void mnp_release(mnp_t *m)
{
    finish(m, LD_USER, MNP_R_LOCAL);
}

void mnp_abort(mnp_t *m)
{
    finish(m, 0, MNP_R_LOCAL);
}

void mnp_set_rates(mnp_t *m, int tx_bps, int rx_bps)
{
    if (tx_bps > 0) m->tx_bps = tx_bps;
    if (rx_bps > 0) m->rx_bps = rx_bps;
    timers_again(m);
}

/* ------------------------------------------------------------ HST profile */
void mnp_start_xid(mnp_t *m, const mnp_cfg_t *c, const mnp_xid_t *x, const hst_link_t *L)
{
    mnp_init(m, c);
    m->framing = m->est_framing = m->tx_framing = 3;
    m->rx_n401 = MNP_MAX_N401;
    m->k = MNP_XID_K;                    /* the recording's, whatever cfg.k (the first LA's N(k)) */
    m->opt = 0;
    m->hst_offer = 1;
    m->hst_offer_rates = (uint8_t)(L->offer_rates & MNP_C0_RATES);
    m->hst = 1;
    m->hst_rates = x->rates;
    m->back300 = x->back300 != 0;
    m->streamlined = 1;
    m->layout = m->rx_layout = MNP_LAYOUT_STREAM;
    m->hst_role = L->role;
    m->hst_cap = L->cap_up_code;
    m->hst_epoch = L->epoch;
    m->xid = 1;
    m->heard = 0;
    m->state = MNP_S_CONNECTED;
    timers_again(m);
    seq_init(m, m->k);
    m->conf_la = 1;
    m->vsa = m->vra = 1;
    m->rate_lna = 0;
    m->la_due = 1;
    m->stopped = 1;
}

void mnp_hst_offer(mnp_t *m, const hst_link_t *L)
{
    m->hst_offer = 1;
    m->hst_offer_rates = (uint8_t)(L->offer_rates & MNP_C0_RATES);
    m->hst_role = L->role;
    m->hst_cap = L->cap_up_code;
    m->hst_epoch = L->epoch;
}

/* mnp_hst_poll's last part: our attention LN, if one is due (below) */
static void hst_attention(mnp_t *m, hst_link_t *L, size_t queued)
{
    int code = 0;

    /* our attention, one LN at a time: the pump's, the cap, the policy.
     * Holding back, the pump's request supersedes our 0x2R/0x3R still
     * waiting for its LNA: that LNA comes on the forward channel, whose
     * receiver is what the pump is asking about again (a failed retrain).
     * Whether V(SA) moves on (A.7.4.6 without the LNA) goes by the far
     * end's way, as it has shown it (rate_lna):
     * - none of ours acknowledged yet: it stays. A Courier V.Everything
     *   holding forward keeps its V(RA) on a 0x2R/0x3R (no LNA, a repeat of
     *   the same N(SA) carried out each time; its own LNs after a 0x2R go
     *   with the same N(SA)), and takes a 0x1R only at that V(RA): after
     *   our 0x35 and 0x25 it ignored ten 0x15s one N(SA) ahead, 104 s
     *   (hst-facts `Data and attention`, [REC] 2026-12-08). The new
     *   request goes with the same N(SA);
     * - one acknowledged (Annex A: V(RA) steps on each): it moves on only
     *   on evidence that the far end has this one: the pump saw the
     *   holder's training for it (ln_acted, for this LN: cleared at every
     *   LN sent), or it has gone twice (both lost: p^2). Sent once only, it
     *   goes again now, ahead of the new request, rather than at its T401
     *   (holding back T401 is 11 s at 450/9600, more at 300); the far end
     *   takes it if it lacked it, and the new one follows in order. A wrong
     *   guess leaves our N(SA) one ahead of the far V(RA): it then
     *   acknowledges every later LN and acts on none (A.7.4.3), for the
     *   rest of the call [OURS; docs/limits.md] */
    if (m->ln_code >= 0 && L->ln_req && m->hst_role == HST_ROLE_BACK
        && ((m->ln_code >> 4) == 2 || (m->ln_code >> 4) == 3) && ((L->ln_req >> 4) == 2 || (L->ln_req >> 4) == 3)) {
        if (!m->rate_lna || m->ln_tries == 0 || m->ln_tries >= 2 || L->ln_acted) {
            if (m->rate_lna && m->ln_tries > 0) m->vsa++;
            m->ln_code = -1;
            m->ln_send = 0;
            m->ln_t = 0;
        } else {
            m->ln_send = 1;
        }
    }
    if (m->ln_code >= 0) return;
    /* our 0x1R granted, the pump not yet switched: the roles change, so
     * what it asked is the old role's and goes at the switch (rc_clear).
     * Taken here, in the poll that brings the LNA, it outlived the pump's
     * state and went after the reversal back with no receiver armed: the
     * Courier switched by marks and its forward channel was lost
     * (hstring-B1/B2, 2026-12-09, [REC]) */
    if (L->ln_req) {
        if (L->rev_lna_rx && L->role == HST_ROLE_BACK) return;
        code = L->ln_req;
        L->ln_req = 0;
    } else if (m->cap_due == 2) {
        code = 0x20 | cap_code(m);
        m->cap_due = 0;
    } else if (m->hst_role == HST_ROLE_BACK && !m->attn_hold && m->far_ms >= MNP_HST_FAR_MS
               && L->fwd_code >= 2 && L->fwd_code <= 7
               && queued > hst_backlog(m)) {
        /* the reversal policy (D14, untransmitted octets only), at the
         * forward rate in force, under our ceiling (cap_fwd_code) */
        code = 0x10 | (L->cap_fwd_code && L->fwd_code > L->cap_fwd_code ? L->cap_fwd_code : L->fwd_code);
    }
    if (code != 0 && mnp_send_ln(m, code & 0xFF) == 0) {
        if (L->ln_own && code == L->ln_own && m->hst_role == HST_ROLE_FWD) m->own_rc = 1;   /* (#51) */
        L->ln_own = 0;
        hst_hold(m);
        L->ln_acted = 0;                     /* evidence is for the LN it was seen for */
    }
}

/* at an epoch, holding back, our 0x2R/0x3R carried out (the pump saw the
 * holder's training for it, ln_acted, and the change is done): done with;
 * V(SA) moves on only for a far end that acknowledges them (rate_lna,
 * hst_attention). A Courier V.Everything sends no LNA for one, and carried
 * it out again at each T401's repeat (hst-facts `Rate changes`, [REC]
 * 2026-12-05) */
static void ln_carried_out(mnp_t *m, hst_link_t *L)
{
    if (m->hst_role != HST_ROLE_BACK || !L->ln_acted || ((m->ln_code >> 4) != 2 && (m->ln_code >> 4) != 3)) return;
    if (m->rate_lna) m->vsa++;
    m->ln_code = -1;
    m->ln_send = 0;
    m->ln_t = 0;
    L->ln_acted = 0;
}

void mnp_hst_poll(mnp_t *m, hst_link_t *L, unsigned ms, size_t queued)
{
    int t = ms > 60000u ? 60000 : (int)ms;

    if (!m->hst_offer || L == NULL) return;
    L->rx_bad = m->rx_bad;
    if (m->state == MNP_S_CONNECTED && !m->la_told && (!m->xid || m->heard)) { m->la_told = 1; L->la_rx = 1; }
    if (m->state == MNP_S_DISCONNECTED && m->reason == MNP_R_PEER_DISC) L->far_ld = 1;
    if (!m->hst || m->state != MNP_S_CONNECTED) return;

    /* the pump's state: a role taken anew starts the far end's time */
    if (L->role != m->hst_role) { m->hst_role = L->role; m->far_ms = 0; m->attn_cmp = 0; }
    else if (m->hst_role == HST_ROLE_BACK && m->far_ms < 1000000) m->far_ms += t;
    m->hst_cap = L->cap_up_code;
    if (L->epoch != m->hst_epoch) {
        /* a reversal or rate change done: LTs go again; a reversal
         * granted above the cap is followed by our 0x2R now */
        m->hst_epoch = L->epoch;
        m->attn_hold = 0;
        /* the far end's last code compared against no more once the change
         * done is not that code's: a reversal (any role change), a rate
         * other than its R (a retrain or a rate change of another's) */
        if (m->attn_cmp && ((m->attn_rx >> 4) == 1 || (m->attn_rx & 15) != L->fwd_code)) m->attn_cmp = 0;
        m->la_due = 1;          /* the LAs in flight at the switch are lost: acknowledge anew [OURS] */
        if (m->own_rc == 2) {
            /* (#51) our own 0x2R as holder carried out: done with, as the
             * holder's own are (ln_carried_out); V(SA) moves on only for a
             * far end that acknowledges them */
            if (m->ln_code >= 0 && (m->ln_code >> 4) == 2) {
                if (m->rate_lna) m->vsa++;
                m->ln_code = -1;
                m->ln_send = 0;
                m->ln_t = 0;
            }
            m->own_rc = 0;
        }
        if (m->ln_code >= 0) ln_carried_out(m, L);
        if (L->tx_bps > 0 && L->rx_bps > 0) mnp_set_rates(m, L->tx_bps, L->rx_bps);
        if (m->cap_due == 1 && m->hst_role == HST_ROLE_BACK) m->cap_due = 2;
    }
    if (m->attn_hold) {
        m->attn_hold_ms += t;
        if (m->attn_hold_ms >= MNP_HST_HOLD_MAX_MS) m->attn_hold = 0;
    }
    /* what goes to the pump */
    if (m->rate_order) { L->rate_order = m->rate_order; m->rate_order = 0; }
    if (m->rev_rx) { m->rev_rx = 0; L->rev_lna_rx = 1; L->rev_code = m->rev_code; }
    /* recovery's watch: holding forward, LTs out, credit given, N(R) still */
    if (m->hst_role == HST_ROLE_FWD && stored(m) > 0 && m->credit > 0 && m->ack == m->rec_ack) {
        if (!m->stopped) m->noack_ms += t;
        if (m->noack_ms >= 2 * m->t401_ms) { m->noack_ms = 0; L->recover = 1; }
    } else {
        m->noack_ms = 0;
        m->rec_ack = m->ack;
    }

    /* our attention (hst_attention) acts only on a request of the pump's
     * (ln_req) or, with no LN of ours in flight (ln_code < 0), on the
     * cap's 0x2R due (cap_due 2) or, holding back, the reversal policy;
     * otherwise it is skipped (holding forward: every bit's poll) */
    if (L->ln_req || (m->ln_code < 0 && (m->cap_due == 2 || m->hst_role == HST_ROLE_BACK)))
        hst_attention(m, L, queued);
}
