#ifdef P34D_XID_TRACE
#include <stdio.h>
#endif
/* V.90 Phases 3 and 4, digital modem. See p34d.h. */
#include <string.h>
#include "p34di.h"
#include "sup90.h"
#include "clock.h"
#include "probe.h"
#include "v34sr.h"
#include "../v90/v90_pcm.h"

/* our choices for the lengths the Recommendation leaves open */
#define TRN_KNOWN      512      /* symbols of TRN used as a known reference (9.3.1.2) */
#define TRN1D_SYMS     4800     /* TRN1d: >= 2040 T; 600 ms gives the echo canceller time */
#define EC_GUARD_MS    20       /* after TRN1d began + round trip: the caller has stopped Ja */
#define EC_FAST        3000     /* samples at full NLMS step */
#define RI_MIN_UNITS   32       /* Ri >= 192 T */
/* TRN2d before MP. 9.4.1 asks for at least 2040 T (340 data frames) and 400
 * frames, 0.3 s, were enough for two modems. A U.S. Robotics 56K of 1998
 * (flash 5.1.4) was still training on it as a known sequence then: it went
 * on repeating CPt through our MP and asked for a retrain 0.7 s later, each
 * time; with 1200 frames, 0.9 s, it answers with CP. */
#define TRN2D_FRAMES   1200

/* time limits */
#define T_FIRST_S_MS   6000     /* INFO1a to the first S: 70 ms nominal */
#define T_JA_MS        6000     /* S-bar to a valid DIL descriptor */
#define T_S_AFTER_JD   5100     /* 9.3.1.5, from the start of TRN1d, plus a round trip */
#define T_DIL_MS       6000     /* 9.3.2.10: 5000 ms from the first S-bar */
#define T_PHASE4_MS    15000    /* 9.4.1: B1 within 15 s plus 5 round trips of INFO1a, which is
                                   where this engine starts (its sample clock, now): one limit
                                   for the whole of Phase 4, a retrain of ours when it runs out */

/* rate renegotiation (9.6) */
#define RD_UNITS       64       /* Rd for 384 T (units completed when Rd-bar is asked for) */
#define RENEG_TRN2D    48       /* data frames of TRN2d: optional, <= 2000 ms; 36 ms here */
#define T_RENEG_S_MS   300      /* S heard, but no S-bar: send Rd all the same */
#define T_RENEG_MS     5000     /* 9.6.1: E within 5000 ms + 2 round trips of Rd-bar (plus
                                   T_RENEG_RTD; review M8: was a flat 6000) */
#define T_RENEG_RTD(p) (MS(T_RENEG_MS) + 2 * (int64_t)(p)->cfg.rtd)
#define CLEAR_MPS      4        /* MP sequences with drn = 0 before we go silent */

/* the start-up's rate from the noise data mode will have (data_snr) */
#define DOWN_RMS       5600     /* downstream data power assumed when not given: -9 dBm0 (as v92d's) */
#define Q_CODEC        13       /* a G.711 encoder's quantising noise, / 65536 of the power it encodes:
                                   37 dB under it (simulated, mu-law, a caller's signal with our echo
                                   at -12 to -32 dBm0: 36.8 to 37.2 dB) */

#ifdef P34D_TRACE
void p34d_trace(const p34d_t *p, int16_t rxs, int16_t x);
void p34d_trace_bit(const p34d_t *p, int bit);
#endif


/* the state and the directions that moved, as the engine stops (P34_STOPPED) */
static void note_stop(p34d_t *p)
{
    p->stop_note = (int16_t)((p->stop_note & P34_NOTE_FAR) | P34_STOPPED | (int)p->state
                             | (p->tx_ready ? P34_STOPPED_TX : 0) | (p->up.rx_ready ? P34_STOPPED_RX : 0));
}

static void fail(p34d_t *p, int err)
{
    note_stop(p);
    p->state = P34_FAILED; p->error = err; p->t = 0;
    p->tx_ready = p->up.rx_ready = 0;
    (void)v90tx_select(&p->tx, V90TX_SILENCE);
}

static void enter(p34d_t *p, p34d_state s)
{
#ifdef P34D_XID_TRACE
    if (p->in_reneg) fprintf(stderr, "P34 state %d left after %lu samples for %d\n", (int)p->state, (unsigned long)p->t, (int)s);
#endif
    p->state = s; p->t = 0;
}

int p34d_init(p34d_t *p, const p34d_cfg *cfg)
{
    int r, k, best = 0, grace = P34_UP_GRACE_MS / 1000;
    int16_t best_db10 = 0;
    uint8_t noisy_fl = 0;
    /* a retrain of a call in data mode before: a Phase 4 below its best
     * upstream rate is booked as a drop from it (as v34dx_init) */
    if (p->state == P34_RETRAIN) {
        best = p->up_rate / 2400;
        if ((p->up_flags & P34_UP_DROPPED) && (p->up_flags >> 4) > best) best = p->up_flags >> 4;
        /* and the grace, doubled when our own up-step brought the retrain
         * (as v34dx_init) */
        if (p->up_grace > grace) grace = p->up_grace;
        if (p->in_reneg && (p->up_flags & P34_UP_LAST)) grace = grace >= 30 ? 60 : 2 * grace;
        /* (0.9.0, #30) and the training watch's memory (modem/suptrn.h) */
        best_db10 = p->best_db10; noisy_fl = sup_noisy_carry(p->noisy_fl, best);
    }
    memset(p, 0, sizeof *p);
    p->cfg = *cfg;
    p->state = P34_WAIT_S;
    p->up_grace = (uint8_t)grace;
    p->best_db10 = best_db10; p->noisy_fl = noisy_fl;
    if (best > 0) p->up_flags = (uint8_t)(((best > 15 ? 15 : best) << 4) | P34_UP_DROPPED);
    p->ja_at = p->sd_at = -1;
    r = v90tx_init(&p->tx, cfg->alaw, cfg->uinfo);
    ec_init(&p->ec); p->ec_mu = -1;
    tonedet_init(&p->tone_a, TONEDET_2400);
    sdet_init(&p->sdet, cfg->sym_rate, cfg->car_num, cfg->car_den);
    qamrx_init(&p->up.rx, cfg->sym_rate, cfg->car_num, cfg->car_den);
    v34trn_init(&p->up.ref, V34T_GPA);
    v34_tdem_init(&p->up.tdem, V34_GPA, 4);
    p->rxmode = RX_IDLE;
    p->b1_left = -1;

    p->jd.rates = cfg->down_rates ? cfg->down_rates : ((1u << V90_NUM_RATES) - 1);
    p->jd.cp16_train = 0; p->jd.cp16_reneg = 0; p->jd.max_ld = 3;

    p->mp.type = 0; p->mp.trellis = 0; p->mp.nonlinear = 0; p->mp.shaping = 0; p->mp.ack = 0;
    p->mp.rates = 0;
    for (k = 0; k < 13; k++) {          /* bit k = 4800 + 2400 k bit/s */
        v34_map_t m;
        unsigned rate = 4800u + 2400u * (unsigned)k;
        if (cfg->max_up_rate && rate > (unsigned)cfg->max_up_rate) break;
        if (v34_map_params((unsigned)cfg->sym_rate, rate, 0, &m) == 0) p->mp.rates |= (uint16_t)(1u << k);
    }
    if (cfg->echo_delay > P34_MAX_ECHO_DELAY) p->cfg.echo_delay = P34_MAX_ECHO_DELAY;
    ecdly_init(&p->ecd, p->cfg.echo_delay);
    ecdly_near(&p->ecd, p->cfg.rtd);
    if (r != 0) { fail(p, P34_ERR_UINFO); return -1; }
    /* V.90 5.2: 3000 and 3200; 3429 the optional one (0.9.0) */
    if (!p->mp.rates || (cfg->sym_rate != 3000 && cfg->sym_rate != 3200 && cfg->sym_rate != 3429)) { fail(p, P34_ERR_RATE); return -1; }
    return 0;
}

/* ---- sequences: frame sync hunt, parse ---- */

static void seq_reset(p34d_t *p, int want_cp)
{
    p->fn = 0; p->sh.ones = 0; p->want_cp = want_cp;
}

/* highest upstream rate both sides enable, not above drn * 2400; 0 if none */
static int pick_up_rate(const p34d_t *p, int drn)
{
    unsigned common = (unsigned)p->mp.rates & (unsigned)p->peer_up_rates;
    int k;
    for (k = 12; k >= 0; k--)
        if ((common & (1u << k)) && 4800 + 2400 * k <= drn * 2400) return 4800 + 2400 * k;
    return 0;
}

static void on_cp(p34d_t *p)
{
    const v90_cp_t *cp = &p->cp;
    int r;
    if (cp->drn == 0) { fail(p, P34_ERR_CLEARDOWN); return; }
    if (cp->silence) {                          /* CPs: parameters not to be used (8.5.2) */
        p->got_cps = 1;
        if (cp->ack) p->got_cps_ack = 1;
        return;
    }
    p->peer_up_rates = cp->rates;
    if (!cp->is_cp) {
        if (p->got_cpt) return;
        r = v90tx_load_cp(&p->tx, cp);
        if (r != 0) { fail(p, P34_ERR_CPT); return; }
        p->got_cpt = 1;
        /* what the equaliser made of the 4-point CPt: mse is |e|^2 / |d|^2 in Q16 */
        p->snr_db10 = v34up_snr_db10(p->up.rx.mse);
        return;
    }
    if (!p->got_cp) {
        r = v90tx_load_cp(&p->tx, cp);
        if (r != 0) { fail(p, P34_ERR_CP); return; }
        p->got_cp = 1;
        p->down_rate = (cp->drn + 20) * 4000 / 3;
    }
    if (cp->ack) p->got_cp_ack = 1;
}

static void seq_try(p34d_t *p)
{
    int r;
    if (p->fn < 40) return;
    if (!p->want_cp) {
        if (p->state != P34_TRAIN) return;
        r = v90_dil_parse(p->fbuf, p->fn, &p->dil);
        if (r > 0) {
            p->fn = 0;
            if (v90tx_load_dil(&p->tx, &p->dil) != 0 || v90tx_set_jd(&p->tx, &p->jd) != 0) { fail(p, P34_ERR_JA); return; }
            (void)v90tx_select(&p->tx, V90TX_SD);
            /* our own signal now reaches the receiver and the canceller knows
             * nothing yet: hold everything until it does */
            p->rxmode = RX_HOLD;
            enter(p, P34_SD);
        }
    } else {
        r = v90_cp_parse(p->fbuf, p->fn, &p->cp);
        if (r > 0) { p->fn = 0; on_cp(p); }
    }
}

static void upstream_start(p34d_t *p);

/* half: this bit is the second of its 4-point symbol (bits 1 then 2) */
static void seq_bit(p34d_t *p, int bit, int half)
{
#ifdef P34D_TRACE
    p34d_trace_bit(p, bit);
#endif
    if (p->fn > 0 && p->fn < P34_FBUF) p->fbuf[p->fn++] = (uint8_t)bit;
    int sync = seqhunt_bit(&p->sh, bit);
    if (bit) {
        /* E: 20 ones. Inside a sequence a start bit breaks every run at 17;
         * SCR (all ones) only comes before the first CP (9.4.2.2). */
        if (p->want_cp && p->got_cp && p->sh.ones == 20 && !p->got_e) {
            p->got_e = 1;
            upstream_start(p);
        }
        return;
    }
    if (sync) {
        /* spec 4.3: the first frame of Ja (its DIL descriptor) begins Ja.
         * The sync's first bit is 17 bits back: 9 symbols (8 when this
         * zero is a symbol's second bit) before the one just decided; its
         * centre at our input from PP(0)'s (pp_q2) and the symbol count */
        if (!p->want_cp && p->state == P34_TRAIN && p->ja_at < 0) {
            int32_t idx = p->up.rx.nsym - 1 - (9 - half);
            /* a symbol is 32000 / S quarter samples, S exact (v34sr.h:
             * 24000 / 7 at 3429, where the rounded rate is 125 ppm off) */
            int64_t q2 = (int64_t)p->pp_q2 + (int64_t)idx * 32000 * v34sr_den(p->cfg.sym_rate) / v34sr_num(p->cfg.sym_rate);
            p->ja_at = (int32_t)((q2 + 2) / 4);
        }
        /* frame sync and its start bit. What was collected before may be a
         * complete sequence that was not tried yet. */
        if (p->fn > 18) { p->fn -= 18; seq_try(p); if (p->state == P34_FAILED || p->rxmode != RX_SEQ) return; }
        memset(p->fbuf, 1, 17); p->fbuf[17] = 0; p->fn = 18;
    } else if (p->fn > 0 && (p->fn & 15) == 0) {
        seq_try(p);
    }
    if (p->fn >= P34_FBUF) p->fn = 0;
}

/* ---- upstream data mode ---- */

static void put_data(void *user, int bit)
{
    p34d_t *p = (p34d_t *)user;
    if (p->up.rx_ready && p->cfg.putbit) p->cfg.putbit(p->cfg.user, bit);
}

/* E has just ended: B1 starts with the next symbol */
static void upstream_start(p34d_t *p)
{
    v34_cfg_t c;
    int rate = pick_up_rate(p, p->mp.max_rate);
    memset(&c, 0, sizeof c);
    if (!rate) { fail(p, P34_ERR_RATE); return; }
    c.symbol_rate = (uint16_t)p->cfg.sym_rate; c.data_rate = (uint16_t)rate;
    c.trellis = V34_TRELLIS_16; c.expanded = 0; c.nonlinear = 0; c.scrambler = V34_GPA;
    if (v34up_data_begin(&p->up, &c, put_data, p) != 0) { fail(p, P34_ERR_RATE); return; }
    p->up_flags = (uint8_t)(p->up_flags & ~P34_HOLD);   /* B1 next: data again (review I1) */
    p->up_rate = rate;
    p->rxmode = RX_DATA;
    p->b1_left = 0;
    sdet_init(&p->sdet, p->cfg.sym_rate, p->cfg.car_num, p->cfg.car_den);  /* watches for S from here on */
}

/* ---- retrain ---- */

static void retrain(p34d_t *p, int ours)
{
    note_stop(p);
    p->tx_ready = p->up.rx_ready = 0;
    p->retrain_ours = (int16_t)ours;
    (void)v90tx_select(&p->tx, V90TX_SILENCE);
    enter(p, P34_RETRAIN);
}

/* ---- rate renegotiation ---- */

/* A renegotiation begins (ours, or the caller's S): what Phase 4 or the last
 * one heard of CP, CP' and E is not this one's answer (9.6.1.1.1: MP until
 * CP). They are heard again only after the caller's S-bar. */
static void reneg_begin(p34d_t *p, int far)
{
    p->stop_note = (int16_t)(far ? p->stop_note | P34_NOTE_FAR : p->stop_note & ~P34_NOTE_FAR);
    p->got_cp = p->got_cp_ack = p->got_e = 0;
    p->got_cps = p->got_cps_ack = 0;
    p->in_reneg = 1;
}

/* Rd begins on the next data frame boundary; Rd-bar and TRN2d follow by themselves */
static void start_rd(p34d_t *p)
{
    if (!p->in_reneg) reneg_begin(p, 0);                            /* ours */
    p->tx_ready = 0;
    p->t_mark = p->now;
    (void)v90tx_select(&p->tx, V90TX_RD);
    enter(p, P34_RD);
}

/* The upstream's SNR in data mode, 0.1 dB, from TRN2d's (snr2) at the end of
 * the start-up's TRN2d (0.8.0 F20). The caller's encoder (an ATA's, a line
 * card's) quantises the caller's signal together with the echo of our
 * downstream its hybrid returns, and its noise follows the sum of the two.
 * The canceller takes the echo away, not that noise. TRN2d is sent with the
 * caller's training constellation (CPt, V.90 8.6.5), data mode with the one
 * it asks for in CP, which may be several dB louder (an HT802 behind a WebTV:
 * -16.0 dBm0 in TRN2d, -12.5 in data mode, and data mode's SNR 2 to 3 dB under
 * TRN2d's, 26400 taken and 1.6 to 3.8 % of the frames lost). CP comes after
 * our MP has named the ceiling (9.4.1.3), so data mode's level is taken as
 * the most INFO0d allowed the caller (cfg.down_rms, V.90 Table 15). The echo
 * path's gain is the canceller's taps' (ec_norm, learnt on TRN1d with the
 * caller silent); our TRN2d's power and the caller's are measured over
 * TRN2d. The noise data mode adds: Q_CODEC of the echo's growth. snr2 when
 * there is no quantiser (cfg.rx_linear) or nothing to add */
static int32_t data_snr(const p34d_t *p, int32_t snr2)
{
    int64_t c, g, ed, e2, n;
    int64_t drms = p->cfg.down_rms > 0 ? p->cfg.down_rms : DOWN_RMS;
    int32_t s;
    if (p->cfg.rx_linear || p->trn2_n <= 0) return snr2;
    c = p->trn2_cpw / p->trn2_n;
    if (c <= 0) return snr2;
    g = ec_norm(&p->ec);                                /* Q42: the echo path's power gain */
    if (g > ((int64_t)1 << 46)) g = (int64_t)1 << 46;   /* (+12 dB: no hybrid returns more) */
    g >>= 14;                                           /* Q28: times a power under 2^30 it fits */
    ed = (g * (drms * drms)) >> 28;
    e2 = (g * (p->trn2_tpw / p->trn2_n)) >> 28;
    if (ed <= e2) return snr2;
    n = ((c * p->up.rx.mse) >> 16) + (((ed - e2) * Q_CODEC) >> 16);
    s = probe_db10(c, n > 0 ? n : 1);
    return s < snr2 ? s : snr2;
}

/* S in data mode (9.6.1.2.1): stop delivering data, follow S to its S-bar.
 * What the caller sent before S is data, every whole mapping frame of it:
 * the decoder's decision delay still holds some (V34_VIT_DEPTH 4D symbols,
 * S among the newest), and they go on now. Called on each sample from S
 * heard on, until S is followed (an S too new in the decoder is waited
 * for, SDET_RUN_WAIT) */
static void s_heard(p34d_t *p)
{
    if (!v34up_s_flush(&p->up, &p->sdet)) return;
#ifdef P34D_XID_TRACE
    fprintf(stderr, "P34 S heard in data mode (state %d), mse %d\n", (int)p->state, (int)p->up.rx.mse);
#endif
    if (!p->in_reneg) reneg_begin(p, 1);
    sres_resume(&p->sres);
    p->rxmode = RX_SRES;
    sup90d_far_reneg(p);    /* (the supervisor's: a drop of ours restored) */
    if (p->state == P34_DATA) enter(p, P34_RENEG_S);
}

/* ---- one received symbol ---- */

static void rx_symbol(p34d_t *p, v34slip_t *sl)
{
    qamrx_t *r = &p->up.rx;

    switch (p->rxmode) {
    case RX_KNOWN:
        if (v34up_known(&p->up, TRN_KNOWN)) { p->rxmode = RX_SEQ; seq_reset(p, 0); }
        break;

    case RX_SEQ: {
        /* 4-point decisions; TRN, Ja, SCR, CPt, CP and E all look like this */
        unsigned bits = sl ? v34slip_dec4(sl, &p->up, QRX_EQ | QRX_CARRIER | QRX_TIMING)
                           : v34up_dec4(&p->up, QRX_EQ | QRX_CARRIER | QRX_TIMING);
        seq_bit(p, (int)(bits & 1), 0);
        if (p->rxmode == RX_SEQ) seq_bit(p, (int)((bits >> 1) & 1), 1);
        break;
    }

    case RX_SRES:
        if (sres_symbol(&p->sres, r)) {
            if (p->in_reneg) {
                /* CP follows. 8.5.2 resets the caller's scrambler and
                 * differential encoder before the first CPt only, so here they
                 * are in a state we do not know: the descrambler finds its way
                 * within 23 bits, and CP is repeated */
                seq_reset(p, 1);
                p->got_cp = p->got_cp_ack = p->got_e = 0;
                p->got_cps = p->got_cps_ack = 0;
                p->rxmode = RX_SEQ;
                break;
            }
            p->s_events++;
            if (p->dil.n == 0 || p->s_events >= 2) {
                /* Phase 3 is over; CPt follows with scrambler and differential
                 * encoder started from zero (8.5.2) */
                v34_tdem_init(&p->up.tdem, V34_GPA, 4);
                seq_reset(p, 1);
                p->rxmode = RX_SEQ;
            } else {
                sres_init(&p->sres);        /* SCR or silence, then the S that ends the DIL */
            }
        }
        break;

    case RX_DATA: {
        /* the error watch's symbols over the limit in a row, as they stood
         * before this one (an alarm clears them) */
        int32_t inrow = p->up.q_bad;
        /* the watches are off during a renegotiation */
        int ev;
        if (!sl) ev = v34up_data(&p->up, !p->in_reneg, !p->in_reneg);
        else {
            /* (0.9.0, #68) the slip watch (p34d_tick_slip): its repair a note, which a
             * rule of the supervisor's on the same symbol replaces */
            ev = v34slip_data(sl, &p->up, 1, 1);
            if (sl->fixed) { sl->fixed = 0; supnote(&p->note, SUPR_V90D_SLIP, SUPA_REPAIR, CEV_FRAMES, 0); }
        }
        sup90d_data(p, ev, inrow);
        break;
    }

    default:    /* RX_IDLE, RX_HOLD: keep the grid running, change nothing */
        qamrx_update(r, r->zr, r->zi, 0, 12);
        break;
    }
}

/* ---- the procedure ---- */

uint8_t p34d_tick(p34d_t *p, int16_t rxs) { return p34d_tick_slip(p, rxs, NULL); }

uint8_t p34d_tick_slip(p34d_t *p, int16_t rxs, v34slip_t *sl)
{
    uint8_t octet;
    int16_t x, tl;
    v90tx_sig_t sig;

    p->now++; p->t++;
    /* spec 4.3: our first Sd at our port, its phase against the caller's Ja
     * onset modulo 48 samples (an Agere's TRN1d verdict follows it) */
    if (p->sd_at < 0 && v90tx_signal(&p->tx) == V90TX_SD) {
        p->sd_at = (int32_t)p->now;
        if (p->ja_at >= 0) p->sd_ph1 = (int)(((p->sd_at - p->ja_at) % 48 + 48) % 48) + 1;
    }
    octet = v90tx_tick(&p->tx);
    /* the echo of this octet begins cfg.echo_delay samples from now: the
     * canceller is given what we sent that long ago */
    tl = (int16_t)v90_octet_linear(p->cfg.alaw, octet);
    ecdly_put(&p->ecd, tl);
    x = ec_tick(&p->ec, ecdly_ref(&p->ecd, 0), rxs, p->ec_mu);
    ecdly_next(&p->ecd);
    if (linegone(&p->gone, rxs, p->rxmode == RX_DATA)) x = 0;
#ifdef P34D_TRACE
    p34d_trace(p, rxs, x);      /* live/replay.c: what the canceller left */
#endif
    sig = v90tx_signal(&p->tx);
    /* the start-up's TRN2d: the caller's power and ours (data_snr) */
    if (p->state == P34_TRN2D && sig == V90TX_TRN2D) {
        p->trn2_cpw += (int32_t)x * x; p->trn2_tpw += (int32_t)tl * tl; p->trn2_n++;
    }

    /* 9.4.1: no B1 within 15 s plus 5 round trips of INFO1a. Counted from
     * INFO1a, not from the start of each state of Phase 4: a caller that
     * gave up in our MP (and whose Tone A we did not hear) hung up at 32 s,
     * before limits of each state would have run out at 36 s; 9.4.1 has
     * about 24.7 s there (2026-11-28). Every state before data mode: P34_SIL
     * and P34_RT, after P34_DATA in the enum, are one too outside a
     * renegotiation (the caller's CPs in the start-up's Phase 4) */
    if (!p->in_reneg && (p->state < P34_DATA || p->state == P34_SIL || p->state == P34_RT)
        && (int64_t)p->now > MS(T_PHASE4_MS) + 5 * (int64_t)p->cfg.rtd) {
        retrain(p, WHY_OURS); return octet;
    }

    /* receiver */
    if (p->state == P34_WAIT_S) {
        (void)qamrx_tick(&p->up.rx, x);         /* input level for the AGC */
        if (tonedet_tick_guarded(&p->tone_a, x)) { retrain(p, 0); return octet; }  /* (below) */
        if (sdet_tick(&p->sdet, x)) {
            if (p->cfg.md_len > 0 && p->s_events == 0) {
                p->s_events = 1;                /* (reused as "MD comes next" here) */
                enter(p, P34_MD);
            } else {
                /* PP(0) is centred 16.5 symbols after the S / S-bar boundary,
                 * and the event came SDET_DELAY samples after it */
                v34up_sync_pp(&p->up, &p->sdet, p->cfg.sym_rate);
                /* (v34up_sync_pp: PP(0)'s centre reaches the input that many
                 * samples, in Q8, after the next sample) */
                /* (in quarter samples; S exact, as v34up_sync_pp takes it) */
                p->pp_q2 = (int32_t)(4 * (p->now + 1)) + (int32_t)((((int64_t)132000 * 256 * v34sr_den(p->cfg.sym_rate)) / v34sr_num(p->cfg.sym_rate)
                                                              - (SDET_DELAY(&p->sdet) + 1) * 256) / 64);
                p->s_events = 0;
                p->rxmode = RX_KNOWN;
                enter(p, P34_TRAIN);
            }
        } else if ((int64_t)p->t > MS(T_FIRST_S_MS) + MS(p->cfg.md_len * 35)) {
            retrain(p, WHY_OURS);               /* 9.3.1 leaves it to us */
        }
        return octet;
    }
    if (p->state == P34_MD) {
        (void)qamrx_tick(&p->up.rx, x);
        if ((int64_t)p->t >= MS(p->cfg.md_len * 35)) {
            sdet_init(&p->sdet, p->cfg.sym_rate, p->cfg.car_num, p->cfg.car_den);
            enter(p, P34_WAIT_S);
        }
        return octet;
    }
    if (p->state == P34_FAILED || p->state == P34_RETRAIN) return octet;

    /* (0.9.0, #68) the slip watch: in data mode (B1 passed, no renegotiation)
     * and in the 4-point sequences of Phases 3 and 4; started again at each
     * change between them (slip_ok, the mode it watches in) */
    if (sl && ((p->rxmode == RX_DATA && p->up.rx_ready && !p->in_reneg) || p->rxmode == RX_SEQ)) {
        int mode = p->rxmode == RX_DATA ? V34UP_SL_DATA : V34UP_SL_SEQ;
        if (p->slip_ok != mode) { v34slip_init(sl, mode); p->slip_ok = (uint8_t)mode; }
        if (v34slip_tick(sl, &p->up, x)) rx_symbol(p, sl);
        else if (sl->fixed) { sl->fixed = 0; supnote(&p->note, SUPR_V90D_SLIP, SUPA_REPAIR, CEV_FRAMES, 0); }
    } else {
        p->slip_ok = 0;
        if (v34up_tick(&p->up, x, p->rxmode == RX_DATA)) rx_symbol(p, NULL);
    }
    if (p->state == P34_FAILED) return octet;
    if (p->rxmode == RX_DATA) {
        (void)sdet_tick(&p->sdet, x);
        if (p->sdet.present >= SDET_PRESENT) s_heard(p);
    }
    /* Tone A asks for a retrain in data mode and in Phase 4 alike: a caller
     * may give a start-up up there (a U.S. Robotics 56K did, 0.7 s into our
     * MP, and went unheard until T_PHASE4_MS). During DIL, require the
     * guard as well (Tone A is sent with it: V.34 10.1.2.1, by way of V.90
     * 8.2.1) to reject 2400 Hz energy alone; the retrain itself is 9.3.1,
     * 9.5.1.2. The same watch runs through all of Phase 3 (but not over
     * the caller's MD, which may be anything): a caller that hears no Sd
     * 1.5 s into its Ja shall retrain (9.3.2.4), and one that does not
     * answer our Jd with S may send Tone A instead (2026-12); both went
     * unheard until a limit of ours ended the call. Its guard tone, 1800 Hz,
     * can pass for S where the carrier is near it (1829 Hz), which takes us
     * on to P34_DIL with no S-bar to come: hence the watch before S-bar too.
     * S itself has nothing at 2400 Hz */
    if (p->state <= P34_JD || (p->state == P34_DIL && p->s_events <= 1 && p->rxmode == RX_SRES)) {
        if (tonedet_tick_guarded(&p->tone_a, x)) { retrain(p, 0); return octet; }
    } else if (p->state >= P34_RI && p->state <= P34_RT) {
        if (tonedet_tick(&p->tone_a, x)) { retrain(p, 0); return octet; }
    } else if (p->in_reneg && tonedet_tick(&p->tone_a, x)) {
        retrain(p, 0); return octet;
    }

    /* transmitter sequencing and time limits. Phase 3's limits ask for a
     * retrain, as V.92's engine does: 9.3.1.5 orders it when no S answers
     * Jd, 9.3.1 allows it elsewhere (0.9.7 and before ended the call) */
    switch (p->state) {
    case P34_TRAIN:
        if (p->t > MS(T_JA_MS)) retrain(p, WHY_OURS);
        break;

    case P34_SD:
        if (sig == V90TX_TRN1D) {
            uint32_t n = v90tx_symbols(&p->tx);
            int32_t from = p->cfg.rtd + MS(EC_GUARD_MS);
            int32_t len = TRN1D_SYMS;
            if (n == 1) p->t_mark = p->now;
            /* the caller is silent now: learn the echo of TRN1d; first find
             * out how late it is (ecdly.h) when not known, on the change from
             * sample to sample */
            p->ec_mu = v34up_ec_schedule(&p->ec, &p->ecd, p->cfg.echo_delay < 0, 1, rxs, (int32_t)n, &from, EC_FAST, 0);
            if (p->cfg.echo_delay < 0) len += from;
            if ((int32_t)n >= len) {
                p->ec_mu = -1;
                (void)v90tx_select(&p->tx, V90TX_JD);
                sres_init(&p->sres);
                p->s_events = 0;
                p->rxmode = RX_SRES;
                enter(p, P34_JD);
            }
        }
        break;

    case P34_JD:
        if (sres_in_s(&p->sres) || p->s_events) {
            /* 9.3.1.5: complete the current Jd, then Jd'; the DIL (or Ri when
             * none was asked for) follows by itself */
            (void)v90tx_select(&p->tx, V90TX_JD_PRIME);
            enter(p, P34_DIL);
        } else if (clk_diff(p->now, p->t_mark) > MS(T_S_AFTER_JD) + p->cfg.rtd) {
            retrain(p, WHY_OURS);
        }
        break;

    case P34_DIL:
        if (p->rxmode == RX_SEQ) {
            /* the S-bar that ends Phase 3 has passed */
            tonedet_init(&p->tone_a, TONEDET_2400);
            if (p->dil.n > 0) (void)v90tx_select(&p->tx, V90TX_RI);     /* at the end of this DIL-segment */
            enter(p, P34_RI);
        } else if (p->t > MS(T_DIL_MS) + MS(1000)) {
            retrain(p, WHY_OURS);
        }
        break;

    case P34_RI:
        if (p->got_cpt && sig == V90TX_RI && v90tx_units(&p->tx) >= RI_MIN_UNITS) {
            (void)v90tx_select(&p->tx, V90TX_RI_BAR);                   /* then TRN2d by itself */
            enter(p, P34_TRN2D);
        }
        break;

    case P34_TRN2D:
        if (sig == V90TX_TRN2D && v90tx_units(&p->tx) >= TRN2D_FRAMES) {
            /* upstream rate from what the line gave the 4-point signal: each
             * 3 dB above about 9 dB is worth one bit per symbol (16-state
             * trellis code, a margin of 3 dB) */
            /* measured now, at the end of TRN2d, not when CPt arrived: the
             * loops have had 0.3 s more to settle after the re-acquisition */
            p->snr_db10 = v34up_snr_db10(p->up.rx.mse);
            /* (0.8.0 F20: less the noise data mode adds, data_snr) */
            p->snr_data_db10 = data_snr(p, p->snr_db10);
            if (p->cfg.noisy_rt) sup90d_trained(p);     /* (0.9.0, #30: the raw measure) */
            int drn = v34up_rate_n(p->snr_data_db10, p->cfg.sym_rate);
#ifdef V34UP_RATE_PLUS
            drn += V34UP_RATE_PLUS;         /* (tools/burst-sweep.sh only: past the rule's rate) */
#endif
            if (drn > 14) drn = 14;
            if (drn < 2) drn = 2;
            if (p->cfg.max_up_rate && drn * 2400 > p->cfg.max_up_rate) drn = p->cfg.max_up_rate / 2400;
            p->mp.max_rate = (uint8_t)drn;
            if (v90tx_set_mp(&p->tx, &p->mp) != 0 || v90tx_select(&p->tx, V90TX_MP) != 0) { fail(p, P34_ERR_RATE); break; }
            enter(p, P34_MP);
        }
        break;

    case P34_MP:
        if (p->clearing) {
            /* 9.7: the caller has been told; nothing more to wait for */
            if (sig == V90TX_MP && v90tx_units(&p->tx) >= CLEAR_MPS) fail(p, P34_ERR_HANGUP);
        } else if (sig == V90TX_MP && v90tx_units(&p->tx) >= 1 && (p->got_cp || p->got_cps)) {
            (void)v90tx_select(&p->tx, V90TX_MP_ACK);
            enter(p, P34_MP_ACK);
        } else if (p->in_reneg && (int64_t)p->t > T_RENEG_RTD(p)) {
            /* 9.6.1 asks for a retrain. A caller that never answered our
             * Rd with S (the receiver is still on its data) may have gone,
             * the line bringing noise or a tone after its hang-up; or it is
             * there and noise hid our Rd or its S. The retrain tells them
             * apart: its Phase 2 fails with nobody there (the answerer:
             * lost, P34_RD_RETRAIN). Silence for half a second now (0.9.9; one
             * symbol of it before, as a tone's pause is), or a second Rd unanswered
             * in the call, is the caller gone: a lost call, as the calling
             * side's renegotiation that runs out */
            if (p->rxmode != RX_DATA) retrain(p, 1);
            /* our Rd for the frames (a stream that moved), unanswered: the
             * retrain 0.7.7 made at once, cause rx_frames, every time; not
             * the caller-gone rule, which a caller ignoring our Rd would
             * otherwise meet at its second slip (line E review I1) */
            else if (p->up_flags & P34_RN_FRAMES) retrain(p, WHY_RX_FRAMES);
            else if (p->up.quiet > p->cfg.sym_rate / 2 || p->rd_unanswered == P34_RD_SPENT) fail(p, P34_ERR_CARRIER);
            else { p->rd_unanswered = P34_RD_RETRAIN; retrain(p, WHY_RX_LOST); }
        }
        break;

    case P34_MP_ACK:
        if (sig == V90TX_MP_ACK && v90tx_units(&p->tx) >= 1 && !p->got_cp && p->got_cps_ack) {
            /* 9.6.1.2.5: Ed, then silence in data frame alignment */
            (void)v90tx_select(&p->tx, V90TX_ED);
            enter(p, P34_SIL);
        } else if (sig == V90TX_MP_ACK && v90tx_units(&p->tx) >= 1 && (p->got_cp_ack || p->got_e)) {
            v90tx_set_getbit(&p->tx, p->cfg.getbit, p->cfg.user);
            (void)v90tx_select(&p->tx, V90TX_ED);                       /* then B1d, then data */
            enter(p, P34_ED);
        } else if (p->in_reneg && (int64_t)p->t > T_RENEG_RTD(p)) {
            retrain(p, (p->up_flags & P34_RN_FRAMES) ? WHY_RX_FRAMES : 1);     /* 9.6.1 */
        }
        break;

    case P34_ED:
        if (sig == V90TX_DATA) p->tx_ready = 1;
        if (p->tx_ready && p->up.rx_ready) {
#ifdef P34D_XID_TRACE
            fprintf(stderr, "P34 data again (reneg %d), state %d lasted %lu samples, up %d\n", p->in_reneg, (int)p->state, (unsigned long)p->t, (int)p->up_rate);
#endif
            p->in_reneg = 0; p->up_flags = (uint8_t)(p->up_flags & ~P34_RN_FRAMES);
            p->up_flags2 = resync_back(p->up_flags2);
            enter(p, P34_DATA); }
        else if (p->in_reneg && (int64_t)p->t > T_RENEG_RTD(p)) retrain(p, (p->up_flags & P34_RN_FRAMES) ? WHY_RX_FRAMES : 1);
        break;

    case P34_SIL:
        if (sig == V90TX_ED && v90tx_pending(&p->tx) == V90TX_NONE) {
            (void)v90tx_select(&p->tx, V90TX_SILENCE);                  /* in place of B1d */
        } else if (sig == V90TX_SILENCE && p->got_cp) {
            /* 9.6.1.2.6: a CP without the request: Rt, Rt-bar, MP */
            (void)v90tx_select(&p->tx, V90TX_RT);
            enter(p, P34_RT);
        } else if ((int64_t)p->t > T_RENEG_RTD(p)) {
            retrain(p, 1);
        }
        break;

    case P34_RT:
        if (sig == V90TX_RT && v90tx_units(&p->tx) >= RD_UNITS && v90tx_pending(&p->tx) == V90TX_NONE) {
            (void)v90tx_select(&p->tx, V90TX_RT_BAR);                   /* then MP by itself */
        } else if (sig == V90TX_MP) {
            enter(p, P34_MP);
        } else if ((int64_t)p->t > T_RENEG_RTD(p)) {
            retrain(p, 1);
        }
        break;

    case P34_RENEG_S:
        /* 9.6.1.2.2: after the S-to-S-bar transition, Rd. If the S-bar is
         * missed the caller is waiting for Rd all the same. */
        if (p->rxmode == RX_SEQ || p->t > MS(T_RENEG_S_MS)) {
#ifdef P34D_XID_TRACE
            fprintf(stderr, "P34 reneg: %s after %lu samples, Rd\n", p->rxmode == RX_SEQ ? "S-bar found" : "no S-bar", (unsigned long)p->t);
#endif
            start_rd(p);
        }
        break;

    case P34_RD:
        if (sig == V90TX_RD && v90tx_units(&p->tx) >= RD_UNITS && v90tx_pending(&p->tx) == V90TX_NONE) {
            (void)v90tx_select(&p->tx, V90TX_RD_BAR);                   /* then TRN2d by itself */
        } else if (sig == V90TX_TRN2D && v90tx_units(&p->tx) >= RENEG_TRN2D) {
            if (p->clearing) p->mp.max_rate = 0;
            else sup90d_reneg_limit(p);
            if (v90tx_set_mp(&p->tx, &p->mp) != 0 || v90tx_select(&p->tx, V90TX_MP) != 0) { fail(p, P34_ERR_RATE); break; }
            enter(p, P34_MP);
        } else if ((int64_t)p->t > T_RENEG_RTD(p)) {
            retrain(p, 1);
        }
        break;

    default:
        break;
    }
    return octet;
}


int p34d_renegotiate(p34d_t *p)
{
    if (p->state != P34_DATA) return -1;
    start_rd(p);
    return 0;
}

int p34d_cleardown(p34d_t *p)
{
    if (p->state != P34_DATA) return -1;
    p->clearing = 1;
    start_rd(p);
    return 0;
}

int p34d_retrain(p34d_t *p)
{
    if (p->state != P34_DATA && !p->in_reneg) return -1;
    retrain(p, 1);
    return 0;
}

/* ---- for the supervisor's rules (sup90d.c, p34di.h) ---- */

void p34d__retrain(p34d_t *p, int ours) { retrain(p, ours); }
void p34d__fail(p34d_t *p, int err) { fail(p, err); }
void p34d__start_rd(p34d_t *p) { start_rd(p); }
