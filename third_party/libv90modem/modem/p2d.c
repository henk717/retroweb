/* V.90 Phase 2, digital modem. See p2d.h and V.90 9.2.1. */
#include "p2d.h"
#include "p2common.h"

int p2_level(int dbm0)
{
    /* 0 dBm0 is an RMS of 15770 in 16-bit linear units; 1 dB = 0.8913 */
    int64_t v = 15770 << 4;
    for (; dbm0 < 0; dbm0++) v = (v * 29205) >> 15;
    return (int)(v >> 4);
}

static void go(p2d_t *p, p2d_state s) { p->state = s; p->t = 0; }
/* after our retrain within Phase 2, a time-out reports what began it */
static void fail(p2d_t *p, int why)
{
    if (p->rt_cause && (why == P2D_ERR_REV || why == P2D_ERR_TIME)) why = p->rt_cause;
    p->error = why; dpsktx_off(&p->tx); p->probing = 0; go(p, P2D_FAILED);
}

void p2d_info0d(const p2d_t *p, int ack, info0_t *i)
{
    int k;
    for (k = 0; k < (int)sizeof *i; k++) ((uint8_t *)i)[k] = 0;
    /* bits 15..18 describe a V.34 transmitter; see v90d's PROGRESS.md (V.34 fallback) */
    i->lo3000 = i->hi3000 = i->lo3200 = i->hi3200 = 1;
    /* bits 21:23: one symbol rate both ways in V.34 mode (0.9.0; it was
     * 5): our V.34 engine runs one rate both ways, and serves no other
     * (v34_call_cfg_from_v90 refuses INFO1a's up_sr != down_sr) */
    i->max_sr_diff = 0;
    i->ack = (uint8_t)ack;
    i->tx_power = (uint8_t)(-6 - p->cfg.tx_dbm0);
    i->max_tx_power = (uint8_t)p->cfg.max_tx_code;
    i->alaw = (uint8_t)p->cfg.alaw;
    /* bit 40: V.90's (V.92's) upstream at 3429 when our receiver offers it
     * (0.9.0), and with it bits 14 and 19, V.34 mode's 3429 supported and
     * not disallowed, as every server of the recorded calls (Gough Lui's
     * 2016 set) sends them; none of the three with the opt-out (up_sr_mask
     * without 3429: V90M_OPT_V34_NO_3429) */
    i->up3429 = (uint8_t)((p->cfg.up_sr_mask >> 5) & 1);
    i->sr3429 = i->allow3429 = i->up3429;
    /* bit 25, 1664-point constellations, always (0.9.0): a caller holds its
     * V.34 upstream to 28800 without it (BinModem 6.2.5 at 3429, live:
     * 28800 without, 31200 with; Table 9 NOTE 1's 1664 points). Our
     * receiver (p34d, v34dx) takes 33600 */
    i->c1664 = 1;
    i->v92 = (uint8_t)((p->v92 & P2D_V92_ON) != 0);  /* Table 15/V.92 bit 27 */
    /* bit 26, short Phase 2 (9.4): asked for by p2d_offer_short, and no more
     * once it has gone to the full Phase 2 */
    i->short_p2 = (uint8_t)((p->v92 & (P2D_V92_ON | P2D_V92_SHORT | P2D_V92_SHORT_FULL)) == (P2D_V92_ON | P2D_V92_SHORT));
}

static void send_info0d(p2d_t *p, int ack)
{
    info0_t i;
    uint8_t bits[INFO_MAX_BITS];
    int n;
    p2d_info0d(p, ack, &i);
    n = info0d_build(&i, bits);
    dpsktx_send(&p->tx, bits, n);
    p->n_info0d++;
}

void p2d_init(p2d_t *p, const p2d_cfg *cfg)
{
    int k;
    p->cfg = *cfg;
    if (p->cfg.tx_dbm0 > -6) p->cfg.tx_dbm0 = -6;
    if (p->cfg.tx_dbm0 < -21) p->cfg.tx_dbm0 = -21;
    p->level = p2_level(p->cfg.tx_dbm0);
    p->state = P2D_INFO0; p->error = P2D_OK; p->now = 0; p->t = 0;
    p->t_x = 0; p->n_recover = 0; p->n_restart = 0;
    dpsktx_init(&p->tx, DPSK_FC_B, p->level, 0);
    dpskrx_init(&p->rx, DPSK_FC_A);
    dpskrx_expect(&p->rx, INFO_PAYLOAD(INFO0A_BITS));
    probetx_init(&p->ptx, p->level);
    proberx_init(&p->prx);
    p->probing = 0;
    p->got0a = 0; p->resend = 0; p->n_info0d = 0;
    p->act_at = p->b_rev_line = p->rev2_at = p->probe_from = p->l2_from = 0;
    p->rtd = 0; p->tone_blocks = 0; p->rt_cause = 0;
    p->v92 = 0; p->pcm_up = 0; p->peer_v92 = 0; p->mode = P2D_MODE_V90;
    for (k = 0; k <= PROBE_NBIN; k++) p->snr[k] = p->rx_level[k] = 0;
    for (k = 0; k < (int)sizeof p->info0a; k++) ((uint8_t *)&p->info0a)[k] = 0;
    for (k = 0; k < (int)sizeof p->info1d; k++) ((uint8_t *)&p->info1d)[k] = 0;
    for (k = 0; k < (int)sizeof p->info1a; k++) ((uint8_t *)&p->info1a)[k] = 0;
    send_info0d(p, 0);
}

/* the INFO0d that p2d_init queued, dropped */
static void drop_info0d(p2d_t *p)
{
    dpsktx_init(&p->tx, DPSK_FC_B, p->level, 0);
    p->n_info0d = 0;
}

void p2d_init_retrain(p2d_t *p, const p2d_cfg *cfg)
{
    p2d_init(p, cfg);
    drop_info0d(p);                         /* a retrain has none */
    p->got0a = 1;
    dpsktx_on(&p->tx);
    go(p, P2D_WAIT_REV1);
}

void p2d_retrain_3429(p2d_t *p, int peer)
{
    p->info0a.sr3429 = p->info0a.allow3429 = (uint8_t)(peer != 0);
}

void p2d_retrain_c1664(p2d_t *p, int c1664)
{
    p->info0a.c1664 = (uint8_t)(c1664 != 0);
}

void p2d_offer_v92(p2d_t *p, int pcm_up)
{
    p->v92 = 1; p->pcm_up = pcm_up != 0;
    if (p->state == P2D_INFO0 && p->now == 0) {
        /* replace the INFO0d that p2d_init queued by one with bit 27 set */
        drop_info0d(p);
        send_info0d(p, 0);
    }
}

void p2d_retrain_v92(p2d_t *p, int pcm_up)
{
    p->v92 = 1; p->pcm_up = pcm_up != 0; p->peer_v92 = 1;
    p->info0a.v92 = 1;      /* the first INFO0a's bit 26, as peer_v92 */
}

void p2d_offer_short(p2d_t *p)
{
    p->v92 |= P2D_V92_SHORT;
    if (p->state == P2D_INFO0 && p->now == 0) {
        /* replace the queued INFO0d by one with bits 26 and 27 set */
        drop_info0d(p);
        send_info0d(p, 0);
    }
}

/* 9.4: both INFO0s say V.92 and ask for short Phase 2 (INFO0a bits 26 and 27) */
static int short_wanted(const p2d_t *p)
{
    return (p->v92 & (P2D_V92_ON | P2D_V92_SHORT | P2D_V92_SHORT_FULL)) == (P2D_V92_ON | P2D_V92_SHORT)
        && p->info0a.v92 && p->info0a.short_p2;
}

/* the caller's INFO0a again (in p->rx.frame) before it has heard Tone B's
 * reversal (9.2.1.2.1, 9.4.1.2.1): back to the INFO0 exchange, INFO0d
 * again unless the INFO0a acknowledges ours */
static void info0a_back(p2d_t *p)
{
    info0a_parse(p->rx.frame, &p->info0a);
    p->resend = !p->info0a.ack;
    go(p, P2D_INFO0);
}

/* RTDEd, in the full and the short Phase 2: Tone A's reversal received
 * now, from Tone B's sent at b_rev_line; returns where it was on the line */
static int32_t measure_rtd(p2d_t *p)
{
    int32_t line = p->now - DPSK_RX_REV_DELAY;
    p->rtd = line - p->b_rev_line - TURN - p->cfg.io_delay;
    if (p->rtd < 0) p->rtd = 0;
    p->rev2_at = line;
    return line;
}

/* 9.2.1.2.1: the caller's INFO0a again (in p->rx.frame) once the INFO0
 * exchange is behind us. It has not heard us: INFO0d with bit 28 set, as
 * INFO0a came in correctly, then Tone B, and P2D_INFO0 goes on from there
 * (INFO0d again while INFO0a comes without bit 28; on Tone A, 9.2.1.1.3).
 * Past P2D_MAX_RESTART the INFO0a is ignored, as it was before 0.6.1, and
 * the state's own time-out ends the call. */
static void info0a_again(p2d_t *p)
{
    if (p->n_restart >= P2D_MAX_RESTART) return;
    p->n_restart++;
    info0a_parse(p->rx.frame, &p->info0a);
    p->got0a = 1; p->resend = 0;
    p->probing = 0;
    dpskrx_expect(&p->rx, INFO_PAYLOAD(INFO0A_BITS));
    send_info0d(p, 1);
    go(p, P2D_INFO0);
}

/* 9.4.1.2.2 (silent: Tone B once Tone A is heard, P2D_RECOVER) and
 * 9.4.1.2.3 (Tone B at once): short Phase 2 gives way to the full one */
static void short_full(p2d_t *p, int silent)
{
    p->v92 |= P2D_V92_SHORT_FULL;
    if (p->n_recover >= P2D_MAX_RECOVER) { fail(p, P2D_ERR_REV); return; }
    p->n_recover++;
    dpskrx_expect(&p->rx, INFO_PAYLOAD(INFO0A_BITS));
    if (silent) go(p, P2D_RECOVER);
    else { dpsktx_on(&p->tx); go(p, P2D_WAIT_REV1); }
}

/* 9.2.1.2.5 (no Tone A after our L2: we initiate a retrain, 9.5.1.1) and
 * 9.2.1.2.6 (no INFO1a, then the caller's Tone A, 9.5.1.2, or its
 * INFOMARKSa, for which we take 9.5.1.1 too): 70 ms of silence, then
 * Tone B and 9.2.1.1.3 on (P2D_RT_SIL, then P2D_WAIT_REV1). The INFO0
 * exchange stands. Counted with P2D_RECOVER's entries; past
 * P2D_MAX_RECOVER, the error. */
static void retrain_p2(p2d_t *p, int err)
{
    if (p->n_recover >= P2D_MAX_RECOVER) { fail(p, err); return; }
    p->n_recover++;
    p->rt_cause = err;
    p->probing = 0;
    dpsktx_init(&p->tx, DPSK_FC_B, p->level, 0);   /* silent at once */
    dpskrx_expect(&p->rx, INFO_PAYLOAD(INFO0A_BITS));
    go(p, P2D_RT_SIL);
}

/* band_reach's reach for symbol rate k on carrier hi that takes in the top
 * probing tone (150 * PROBE_NBIN Hz) past the band's top, as band()
 * places the band; band()'s 75 Hz at least */
static int reach_top(int k, int hi)
{
    int s = p2_sr[k], fc = s * p2_car[k][hi][0] / p2_car[k][hi][1], r = 150 * PROBE_NBIN - (fc + s / 2);
    return r > 75 ? r : 75;
}

/* a projected rate one step under r, or 0 ("cannot be used") where that
 * would be under P2D_MIN_RATE */
static uint8_t under(int r)
{
    return (uint8_t)(r - 1 >= P2D_MIN_RATE ? r - 1 : 0);
}

void p2d_project(const p2d_cfg *cfg, const info0_t *info0a, const int *snr, const int *rx_level, info1d_t *d)
{
    int k, share[PROBE_NBIN + 1];
    /* above 12 (28800) only for a caller with 1664-point constellations
     * (INFO0a bit 25; Table 9 NOTE 1). With the floor below, 3200 tops at
     * 12 and 3429 at 13: 14 is never reached */
    const int cap = info0a->c1664 ? 14 : 12;
    band_shares(rx_level, share);
    for (k = 0; k < 6; k++) {
        int hi = (cfg->up_hi_carrier >> k) & 1, top = p2_top[k] < cap ? p2_top[k] : cap, v, rate;
        d->sr[k].hi_carrier = (uint8_t)hi;
        d->sr[k].preemph = 0;
        d->sr[k].max_rate = 0;
        if (!((cfg->up_sr_mask >> k) & 1)) continue;
        /* 3429: only for a caller whose INFO0a says it has the rate and may
         * send it (bits 14 and 19; Table 9's "consistent with ... INFO0a") */
        if (k == 5 && !(info0a->sr3429 && info0a->allow3429)) continue;
        /* What our receiver (a linear equaliser) makes of the band, as
         * p2call projects the downstream of V.34 and p2ans its upstream: the
         * tones' SNRs, each no better than the noise that follows the signal
         * allows (P2D_FLOOR_DB10 under the whole of it: a weak tone, where
         * the line falls off, is as poor as it will be in data mode), over
         * the band and its edges. 3429's band (Table 2's 1959 Hz, 245 to
         * 3673 Hz) has the 3750 Hz tone, 77 Hz past its top, for the witness
         * of that edge, where the line falls off first */
        v = band_reach(snr, rx_level, k, hi, 0, 0, P2D_FLOOR_DB10, share, k == 5 ? reach_top(k, hi) : 75);
        /* 9 dB for the first bit, 3 dB for each further bit per symbol, in
         * 2400 bit/s; Table 8's top for the symbol rate within the cap;
         * P2D_MIN_RATE (4800) at least, the lowest V.34 upstream of V.90
         * (MP drn 2..14; p34d's and v34dx's lowest at 3000 and above). 0 is
         * "cannot be used", for a rate the caller cannot or may not send */
        rate = (int)((int64_t)(v - 90) * p2_sr[k] / (30 * 2400));
        if (rate > top) rate = top;
        if (rate < P2D_MIN_RATE) rate = P2D_MIN_RATE;
        d->sr[k].max_rate = (uint8_t)rate;
    }
    if (d->sr[5].max_rate == 0) return;
    if (P2D_3429_FORCE) {
        /* the bench's A/B (P2D_3429_FORCE): 3429 the one best rate, so that
         * a caller taking the highest must take it; the others under it
         * (0, not offered, when it projects the lowest) */
        for (k = 0; k < 5; k++)
            if (d->sr[k].max_rate >= d->sr[5].max_rate) d->sr[k].max_rate = under(d->sr[5].max_rate);
        return;
    }
    /* 3429 (0.9.0) reaches 3845 Hz (Table 2's 1959 Hz, 10 % excess band).
     * Where the line falls off up there, our receiver (a linear equaliser,
     * the caller's upstream not precoded) does worse at 3429 than at 3200.
     * In simulation (test/v90link.h's lines, 0.9.0): the 3750 Hz tone 9 to
     * 13 dB under the band, 3429 a step or two less than 3200 on most
     * loops; 3.7 to 8 dB under, the same rate with 2 to 3 dB less margin;
     * within 2.2 dB, a step more on half the seeds; flat, a step more on
     * most lines. The projection above sees part of it (the 3750 Hz tone
     * is its one witness past 3673 Hz, and the probing never reaches 3845
     * Hz). So 3429 is projected under the best of 3000 and 3200 (a caller
     * choosing the highest takes one of them; none for it when they
     * project the lowest) unless the 3750 Hz tone is within
     * P2D_3429_TILT_DB10 of the tones' mean level from 600 to 3300 Hz. */
    {
        int tilt, best = d->sr[3].max_rate > d->sr[4].max_rate ? d->sr[3].max_rate : d->sr[4].max_rate;
        if (best > 0 && (!p2d_tilt_db10(rx_level, &tilt) || tilt < P2D_3429_TILT_DB10) && d->sr[5].max_rate >= best)
            d->sr[5].max_rate = under(best);    /* (0 "cannot be used": no tie at the lowest) */
    }
}

int p2d_tilt_db10(const int *rx_level, int *db10)
{
    int64_t s = 0;
    int m, n = 0;
    *db10 = 0;
    for (m = 1; m <= PROBE_NBIN; m++)
        if (probe_has_tone(m) && 150 * m >= 600 && 150 * m <= 3300) { s += rx_level[m]; n++; }
    if (s <= 0 || rx_level[PROBE_NBIN] <= 0) return 0;
    *db10 = probe_db10((int64_t)rx_level[PROBE_NBIN] * rx_level[PROBE_NBIN] * n * n, s * s);
    return 1;
}

/* turn the probing measurements into INFO1d */
static void probe_result(p2d_t *p)
{
    int m;
    for (m = 1; m <= PROBE_NBIN; m++) {
        p->snr[m] = probe_has_tone(m) ? proberx_snr(&p->prx, m) : 0;
        p->rx_level[m] = proberx_level(&p->prx, m);
    }
    p->info1d.min_pwr_red = 0;
    p->info1d.add_pwr_red = 0;
    p->info1d.md_len = 0;
    p2d_project(&p->cfg, &p->info0a, p->snr, p->rx_level, &p->info1d);
    p->info1d.freq_off = (int16_t)proberx_freq_off(&p->prx);
}

static void send_info1d(p2d_t *p)
{
    uint8_t bits[INFO_MAX_BITS];
    int n;
    if (p->n_info0d > 0) p->peer_v92 = p->info0a.v92;   /* a retrain has no INFO0a */
    /* 9.3/V.92: Table 17 when both sides indicated V.92, else 8.2.3.2/V.90 */
    if ((p->v92 & P2D_V92_ON) && p->peer_v92) n = info1d_build_v92(&p->info1d, p->pcm_up, bits);
    else n = info1d_build(&p->info1d, bits);
    dpsktx_send(&p->tx, bits, n);
}

int16_t p2d_tick(p2d_t *p, int16_t x)
{
    int ev = dpskrx_tick(&p->rx, x);
    int32_t out;

    /* the exchange as a whole (spec D5): the states' own limits start again
     * on every return to INFO0 or WAIT_REV1 */
    if (p->state != P2D_DONE && p->state != P2D_FAILED && p->t_x >= MS(P2D_EXCHANGE_MS)) fail(p, P2D_ERR_TIME);

    /* The caller may start over while either side is probing. Answer
     * a valid INFO0a now instead of waiting for INFO1a or a timeout.
     * info0a_again stops the probe and enforces the same restart limit. */
    if ((ev & DPSK_EV_FRAME) && p->rx.flen == INFO_PAYLOAD(INFO0A_BITS) &&
        (p->state == P2D_PROBE_RX || p->state == P2D_WAIT_REV3 ||
         p->state == P2D_REPLY3 || p->state == P2D_L1 || p->state == P2D_L2)) {
        info0a_again(p);
        ev = 0;
    }
    switch (p->state) {
    case P2D_INFO0:
        if (ev & DPSK_EV_FRAME) {
            int again = p->got0a;
            info0a_parse(p->rx.frame, &p->info0a);
            p->got0a = 1;
            /* a repeated INFO0a without the acknowledge bit: the far end has not got ours */
            p->resend = (again && !p->info0a.ack);
        }
        if (!dpsktx_busy(&p->tx)) {
            if (p->resend || (!p->got0a && p->rx.steady >= MS(50))) {
                send_info0d(p, p->got0a);
                p->resend = 0;
            } else if (p->got0a && p->rx.steady >= TONE_SEEN) {
                go(p, short_wanted(p) ? P2D_SHORT_REV : P2D_WAIT_REV1);
            }
        }
        if (p->t > MS(5000)) fail(p, P2D_ERR_INFO0);
        break;

    case P2D_WAIT_REV1:
        if (ev & DPSK_EV_FRAME) {           /* 9.2.1.2.1: INFO0a again */
            info0a_back(p);
        } else if (ev & DPSK_EV_REVERSAL) {
            p->act_at = p->now - DPSK_RX_REV_DELAY + TURN - DPSK_TX_DELAY - p->cfg.io_delay;
            p->rt_cause = 0;                /* our retrain answered: what follows is its own */
            go(p, P2D_REPLY1);
        } else if (p->t > MS(10000)
                   || (p->rt_cause && p->t > MS(P2D_RT_REV1_MS) + 2 * p->rtd + MS(300))) {
            /* after our retrain (P2D_RT_SIL): the caller's 9.2.2.2.4 window,
             * 2000 ms + two round trips from its Tone B, and a margin */
            fail(p, P2D_ERR_REV);
        }
        break;

    case P2D_REPLY1:
        if (REV_DUE(p)) {
            dpsktx_reverse(&p->tx);
            p->act_at = p->now;
            p->b_rev_line = p->now + DPSK_TX_DELAY;
        }
        if (p->now == p->act_at + TAIL && p->t > 0) {
            dpsktx_off(&p->tx);
            go(p, P2D_WAIT_REV2);
        }
        break;

    case P2D_WAIT_REV2:
        if (ev & DPSK_EV_FRAME) {
            info0a_again(p);
        } else if (ev & DPSK_EV_REVERSAL) {
            int32_t line = measure_rtd(p);
            /* tone A runs 10 ms on, then L1 for 160 ms, then L2 */
            p->probe_from = line + TAIL + MS(160) + MS(10);
            proberx_init(&p->prx);
            go(p, P2D_PROBE_RX);
        } else if (p->t > MS(2000)) {
            if (p->n_recover >= P2D_MAX_RECOVER) fail(p, P2D_ERR_REV);
            else { p->n_recover++; go(p, P2D_RECOVER); }    /* 9.2.1.2.3 */
        }
        break;

    case P2D_RECOVER:
        if (ev & DPSK_EV_FRAME) info0a_again(p);
        else if (p->rx.steady >= TONE_SEEN) { dpsktx_on(&p->tx); go(p, P2D_WAIT_REV1); }
        else if (p->t > MS(5000)) fail(p, P2D_ERR_REV);
        break;

    case P2D_PROBE_RX:
        if (p->now >= p->probe_from) {
            proberx_tick(&p->prx, x);
            if (p->prx.nblk >= PROBE_BLOCKS) {
                probe_result(p);
                dpsktx_on(&p->tx);
                go(p, P2D_WAIT_REV3);
            }
        }
        break;

    case P2D_WAIT_REV3:
        if (ev & DPSK_EV_REVERSAL) {
            p->act_at = p->now - DPSK_RX_REV_DELAY + TURN - DPSK_TX_DELAY - p->cfg.io_delay;
            go(p, P2D_REPLY3);
        } else if (p->now - p->rev2_at > MS(900) + p->rtd + MS(700)) {
            /* 9.2.1.2.4 (the 900 ms run from the end of our probing reception here) */
            p->act_at = p->now + TURN;
            go(p, P2D_REPLY3);
        }
        break;

    case P2D_REPLY3:
        if (REV_DUE(p)) {
            dpsktx_reverse(&p->tx);
            p->act_at = p->now;
        }
        if (p->now == p->act_at + TAIL && p->t > 0) dpsktx_off(&p->tx);
        if (p->now == p->act_at + TAIL + DPSK_TX_DELAY && p->t > 0) {
            probetx_init(&p->ptx, p->level);
            proberx_init(&p->prx);
            p->tone_blocks = 0;
            p->probing = 1;
            go(p, P2D_L1);
        }
        break;

    case P2D_L1:
        (void)tone_under_probe(&p->prx, &p->tone_blocks, x, 16);
        /* one sample short of P2N_L1's: kept (p2common.h) */
        if (p->t >= MS(160) - 1) { p->probing = 2; p->tone_blocks = 0; go(p, P2D_L2); }
        break;

    case P2D_L2:
        if (tone_under_probe(&p->prx, &p->tone_blocks, x, 16)) {
            p->probing = 0;
            dpskrx_expect(&p->rx, INFO_PAYLOAD(INFO1A_BITS));
            dpskrx_expect_also(&p->rx, INFO_PAYLOAD(INFO0A_BITS));     /* 9.2.1.2.1 */
            send_info1d(p);
            go(p, P2D_INFO1D);
        } else if (p->t > MS(650) + p->rtd + MS(100)) {
            retrain_p2(p, P2D_ERR_TONE_A);  /* 9.2.1.2.5: we initiate a retrain (9.5.1.1) */
        }
        break;

    case P2D_INFO1D:
        if (dpsktx_busy(&p->tx)) p->t = 0;
        else if (p->t == 60) { dpsktx_off(&p->tx); go(p, P2D_WAIT_INFO1A); }
        break;

    case P2D_WAIT_INFO1A:
        if ((ev & DPSK_EV_FRAME) && p->rx.flen == INFO_PAYLOAD(INFO0A_BITS)) {
            info0a_again(p);                /* the caller lost our INFO1d and starts over */
        } else if (ev & DPSK_EV_FRAME) {
            info1a_parse(p->rx.frame, &p->info1a);
            switch (info1a_kind(&p->info1a)) {
            case INFO1A_PCM:
                /* Table 18/V.92 needs V.92 at both ends and bit 70 of INFO1d */
                if (!((p->v92 & P2D_V92_ON) && p->peer_v92 && p->pcm_up)) { fail(p, P2D_ERR_PCM_UP); break; }
                p->mode = P2D_MODE_V92; go(p, P2D_DONE);
                break;
            case INFO1A_V90: p->mode = P2D_MODE_V90; go(p, P2D_DONE); break;
            default:         p->mode = P2D_MODE_V34; go(p, P2D_DONE); break;
            }
        } else if (p->t > MS(700) + p->rtd + MS(300)) {
            /* 9.2.1.2.6: no INFO1a; Tone A (more than 50 ms, 9.5.1.2) or
             * INFOMARKSa (binary ones, 8.2.3.3: a frame hunter's last 60 bits,
             * 100 ms, all ones) is a retrain, INFO1a is still taken; neither
             * within P2D_INFO1A_LISTEN_MS more, the error */
            if (p->rx.steady > MS(50) || dpskrx_ones(&p->rx, 60)) retrain_p2(p, P2D_ERR_INFO1A);
            else if (p->t > MS(700) + p->rtd + MS(300) + MS(P2D_INFO1A_LISTEN_MS) + p->rtd) fail(p, P2D_ERR_INFO1A);
        }
        break;

    case P2D_RT_SIL:                        /* 9.5.1.1, 9.5.1.2: 70 ms of silence, then Tone B */
        if (p->t >= MS(70)) { dpsktx_on(&p->tx); go(p, P2D_WAIT_REV1); }
        break;

    case P2D_SHORT_REV:
        /* 9.4.1.1.3: Tone A heard; Tone B, on since INFO0d ended, for 50 ms
         * more at least, its reversal, 10 ms of it, then silence */
        if (ev & DPSK_EV_FRAME) {           /* 9.4.1.2.1: INFO0a again */
            info0a_back(p);
        } else if (p->t == MS(50)) {
            dpsktx_reverse(&p->tx);
            p->b_rev_line = p->now + DPSK_TX_DELAY;
        } else if (p->t == MS(50) + TAIL) {
            dpsktx_off(&p->tx);
            go(p, P2D_SHORT_WAIT_REV);
        }
        break;

    case P2D_SHORT_WAIT_REV:
        if (ev & DPSK_EV_FRAME) {
            info0a_again(p);
        } else if (ev & DPSK_EV_REVERSAL) {
            (void)measure_rtd(p);           /* 9.4.1.1.4: as in the full Phase 2 (WAIT_REV2) */
            p->peer_v92 = p->info0a.v92;
            dpskrx_expect(&p->rx, INFO_PAYLOAD(INFO1A_BITS));
            dpskrx_expect_also(&p->rx, INFO_PAYLOAD(INFO0A_BITS));     /* 9.4.1.2.1 */
            go(p, P2D_SHORT_INFO1A);
        } else if (p->now - p->b_rev_line >= MS(P2D_SHORT_WAIT_MS)) {
            short_full(p, 1);               /* 9.4.1.2.2 */
        }
        break;

    case P2D_SHORT_INFO1A:
        if ((ev & DPSK_EV_FRAME) && p->rx.flen == INFO_PAYLOAD(INFO0A_BITS)) {
            info0a_again(p);
        } else if (ev & DPSK_EV_FRAME) {
            int kind;
            info1a_parse(p->rx.frame, &p->info1a);
            kind = info1a_kind(&p->info1a);
            if (kind == INFO1A_PCM) {
                /* Table 18/V.92: PCM upstream, which needs our bit 70 as in the
                 * full Phase 2. Without it, one we cannot serve: the caller has
                 * seen no INFO1d to tell it so, and the full Phase 2's will */
                if (!((p->v92 & P2D_V92_ON) && p->peer_v92 && p->pcm_up)) { short_full(p, 0); break; }
                p->mode = P2D_MODE_V92; p->v92 |= P2D_V92_SHORT_RAN; go(p, P2D_DONE);
            } else if (kind == INFO1A_V90 && ((p->cfg.up_sr_mask >> p->info1a.up_sr) & 1)) {
                /* Table 19/V.92: V.34 upstream at a rate our receiver has */
                p->mode = P2D_MODE_V90; p->v92 |= P2D_V92_SHORT_RAN; go(p, P2D_DONE);
            } else {
                short_full(p, 0);           /* one we cannot serve: as none (9.4.1.2.3) */
            }
        } else if (p->now - p->b_rev_line >= MS(P2D_SHORT_WAIT_MS)) {
            short_full(p, 0);               /* 9.4.1.2.3 */
        }
        break;

    case P2D_DONE:
    case P2D_FAILED:
    case P2D_NSTATES:       /* not a state */
        break;
    }

    out = dpsktx_tick(&p->tx);
    if (p->probing) out += probetx_tick(&p->ptx, p->probing == 1);
    if (out > 32767) out = 32767;
    if (out < -32768) out = -32768;
    p->now++; p->t++;
    if (p->state != P2D_DONE && p->state != P2D_FAILED) p->t_x++;
    return (int16_t)out;
}
