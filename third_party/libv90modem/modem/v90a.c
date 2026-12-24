/* V.90 analogue modem: init, the sample tick, the public calls. See v90a.h;
 * the rest is in v90a_up90.c, v90a_up92.c, v90a_down.c, v90a_watch.c. */
#include <string.h>
#include "v90a_priv.h"
#include "fixmath.h"

/* the call ends with err (V90A_ERR_*) */
void v90a__end(v90a_t *a, int err)
{
    if (err == V90A_ERR_HANGUP && a->clear_err) err = a->clear_err;
    /* a Phase 3 or 4 that fails (9.3.2, 9.4.2; 9.5.2.2, 9.6.2.2 of V.92), the
     * first or a retrain's, and a renegotiation without Ed (9.6.2) are a
     * retrain of ours (v90a_tick). A start-up with its retrains used up ends
     * here, with what failed last; after data the retrain refused ends the
     * call (V90A_ERR_RETRAINS). No rate that fits: one retrain, then the end */
    a->rt_check = (a->state == V90A_P3 || a->state == V90A_P4 || a->state == V90A_RENEG)
                  && err != V90A_ERR_CLEARDOWN && err != V90A_ERR_HANGUP && (err != V90A_ERR_RATE || rate_again(a))
                  && err != V90A_ERR_RETRAINS && !a->clearing
                  && (a->t_data != CLK_NONE || a->rt_recent < V90A_MAX_RETRAINS);
    a->state = V90A_ENDED; a->error = err; a->t = 0;
    a->tx_ready = a->rx_ready = 0;
    a->us = U_OFF; a->md_on = 0;
}

/* ---- start ---- */

static void p2_cfg(const v90a_t *a, p2call_cfg *pc)
{
    memset(pc, 0, sizeof *pc);
    pc->level = a->cfg.level; pc->io_delay = a->cfg.echo_delay > 0 ? a->cfg.echo_delay : 0;
    pc->uinfo = a->cfg.uinfo; pc->md_len = a->cfg.md_len;
    pc->max_rate = a->cfg.max_rx_bps;
    pc->v92 = a->cfg.v92;
    pc->sr_mask = a->cfg.sr_mask;
}

void v90a_init(v90a_t *a, const v90a_cfg *cfg)
{
    p2call_cfg pc;
    memset(a, 0, sizeof *a);
    a->cfg = *cfg;
    if (a->cfg.uinfo <= 0) a->cfg.uinfo = 90;
    if (a->cfg.md_len <= 0) a->cfg.md_len = 22;
    if (a->cfg.md_len > 127) a->cfg.md_len = 127;
    if (a->cfg.z_q4 <= 0) a->cfg.z_q4 = V90A_Z_CP;
    if (a->cfg.echo_delay < 0) a->cfg.echo_delay = -1;
    if (a->cfg.echo_delay > V90A_MAX_ECHO_DELAY) a->cfg.echo_delay = V90A_MAX_ECHO_DELAY;
    ecdly_init(&a->ecd, a->cfg.echo_delay);         /* (-1: 0 until measured) */
    a->max_rx0 = a->cfg.max_rx_bps;
    p2_cfg(a, &pc);
    p2call_init_v90(&a->p2, &pc);
    tonedet_init(&a->tone_b, TONEDET_1200);
    a->state = V90A_P2;
    a->t_info1a = a->t_ja = a->t_ja_end = a->t_sd = a->t_jd = a->t_jdp = a->t_dil_end = CLK_NONE;
    a->t_ri = a->t_ribar = a->t_mp = a->t_ed = a->t_data = CLK_NONE;
    a->dil_m0 = a->dil_end = a->ri_m0 = a->ribar_m0 = a->m_trn2d = a->m_b1d = -1;
    a->t_su = a->t_jp = a->t_cpt = a->t_suvd = CLK_NONE;
}

/* ---- the echo's delay and the canceller's training (v90a.h) ---- */

/* learn from sample at of the training signal until the echo of its end is
 * back: full step for a quarter of that, then 2^-2, then 2^-4 (as on MD) */
static void ec_learn(v90a_t *a, int32_t at)
{
    a->ecm = 1; a->ecm_at = at; a->ecm_end = a->ecm_len + a->ecd.delay;
    a->erle_rx = a->erle_res = 0;
}

int v90a__ec_begin(v90a_t *a, int32_t len)
{
    a->ecm = 0; a->ecm_srch = 0;
    /* given as 0, the training's echo comes with it: the caller's own
     * schedule. -1 with a training signal too short for the search near us
     * and a quarter of it to learn on: the same, the delay as it is */
    if (a->cfg.echo_delay == 0 || (a->cfg.echo_delay < 0 && ECDLY_SAMPLES + len / 4 > len)) return 0;
    a->ecm_n = 0; a->ecm_len = len;
    v90arx_ec(&a->rx, -1);              /* (the receiver is fresh: its canceller empty until it learns) */
    if (a->cfg.echo_delay > 0) {
        ec_learn(a, a->ecd.delay);      /* given: from when the echo of the training begins */
    } else {
        /* -1: it learns at once on the delay as it is (0: a near hybrid's
         * echo, the usual one), while the search near us looks */
        ecdly_restart(&a->ecd);
        a->ecd.base = 0; a->ecd.floor = 0;
        a->ecm_srch = 1; a->ecm_delay = a->ecd.delay;
        ec_learn(a, 1);
    }
    return 1;
}

/* the canceller's delay a host's slip moved it to, within its history
 * (0.9.0: v90arx_slip's ec_move) */
static int ec_clamp(int32_t want)
{
    return want < 0 ? 0 : want > ECDLY_HIST - EC_NTAP - 2 ? ECDLY_HIST - EC_NTAP - 2 : (int)want;
}

/* the delay the canceller learns on moves: afresh from the next sample */
static void ec_relearn(v90a_t *a, int32_t n)
{
    ec_init(&a->rx.ec);
    v90arx_ec(&a->rx, -1);
    ec_learn(a, n + 1);
}

/* A search's peak is an echo only when it clears the noise: its
 * correlation coefficient (the peak over the root of the window's energy
 * times that of what we sent against it) at least 5/16. Over the 256
 * samples of the window, with what we sent white (MD, TRN1u) and nothing of
 * it in what came back, each lag's coefficient has a standard deviation of
 * 1/16; 5/16 is five of them, which one of the 1280 lags reaches by chance
 * (Gaussian, independent lags) about once in 1400 searches, the largest
 * being about 4/16. Seen in test_orig_v90 / v92: no echo, 3.0/16 to
 * 4.4/16 over 15 searches; the echoes (19.5 and 16 dB down, behind a 2 km
 * loop) 9.0/16 to 9.7/16. Without it a line with no echo moved the
 * canceller to a lag of noise (140 to 1253) */
static int ec_clear(const ecdly_t *d)
{
    uint64_t ew = 0, eh = 0;
    int i, at = d->s_pos - ECDLY_WIN - d->best_lag;     /* (as ecdly.c's search) */
    for (i = 0; i < ECDLY_WIN; i++) {
        int32_t h = d->hist[(at + i) & (ECDLY_HIST - 1)];
        ew += (uint64_t)((int32_t)d->win[i] * d->win[i]);
        eh += (uint64_t)(h * h);
    }
    return 16 * d->best > 5 * (int64_t)isqrt_u64(ew) * isqrt_u64(eh);
}

/* one sample of the training signal (after ecdly_next); rx as received */
static void ec_train(v90a_t *a, int16_t rx)
{
    int32_t n = ++a->ecm_n, q;
    if (a->ecm_srch == 1 && ecdly_measure(&a->ecd, n, rx, 1)) {
        int32_t base = ecdly_near_base(a->p2.rtd), far_at = n > base ? n : base;
        a->ecm_srch = 0;
        if (!ec_clear(&a->ecd)) a->ecd.delay = a->ecm_delay;   /* no echo near us */
        else if (a->ecd.delay != a->ecm_delay) ec_relearn(a, n);
        /* Phase 2's round trip past the search near us: the line's hybrid
         * may be that far (we are on a packet network). Searched for there
         * while the canceller learns on the delay found near us; the
         * stronger peak of the two is the echo it takes. (Not when that
         * search's window would reach past the training signal) */
        if (base > 0 && far_at + ECDLY_SAMPLES <= a->ecm_len) {
            a->ecm_best = a->ecd.best; a->ecm_delay = a->ecd.delay;
            ecdly_restart(&a->ecd);
            ecdly_near(&a->ecd, a->p2.rtd);
            a->ecm_srch = 2; a->ecm_far_at = far_at;
        }
    } else if (a->ecm_srch == 2 && n > a->ecm_far_at && ecdly_measure(&a->ecd, n - a->ecm_far_at, rx, 1)) {
        a->ecm_srch = 0;
        if (a->ecd.best > a->ecm_best && ec_clear(&a->ecd)) ec_relearn(a, n);
        else a->ecd.delay = a->ecm_delay;
    }
    if (a->ecm != 1) return;
    q = (a->ecm_end - a->ecm_at) / 4;
    if (n == a->ecm_at) v90arx_ec(&a->rx, 0);
    else if (n == a->ecm_at + q) v90arx_ec(&a->rx, 2);
    else if (n == a->ecm_at + 2 * q) v90arx_ec(&a->rx, 4);
    else if (n >= a->ecm_end) {
        v90arx_ec(&a->rx, -1);
        a->erle_db10 = probe_db10(a->erle_rx + 1, a->erle_res + 1);
        a->ecm = 2;
    }
}

/* with the slip watch on: this tick's decisions to their phase
 * (v90a__on_dec), and its repair (v90arx_slip_found) where it came among
 * them */
static void on_decs(v90a_t *a, int nd)
{
    int32_t m0 = 0;
    int i, n = 0, at = 0, c = v90arx_slip_found(&a->rx, &m0, &n, &at);
    for (i = 0; i < nd && a->state != V90A_ENDED; i++) {
        if (c && i == at) { v90a__slip_found(a, m0, n); c = 0; }
        v90a__on_dec(a, &a->rx.out[i]);
    }
    if (c && a->state != V90A_ENDED) v90a__slip_found(a, m0, n);
}

static int16_t tick(v90a_t *a, int16_t rx)
{
    int32_t y;
    int16_t ref;
    int i, nd;
    a->now++; a->t++;
    if (a->state == V90A_ENDED) return 0;
    if (a->state == V90A_P2) {
        int16_t o = p2call_tick(&a->p2, rx);
        if (a->p2.state == P2L_DONE) { a->info0d = a->p2.info0d; v90a__start_p3(a); }
        else if (a->p2.state == P2L_FAILED) v90a__end(a, a->t_data != CLK_NONE ? V90A_ERR_RETRAINS : V90A_ERR_PHASE2);
        /* a retrain's Phase 2 (after data mode: orig's start-up limit is
         * over) has V90A_RT_P2_MS, whatever p2call's own limits do (D5) */
        else if (a->t_data != CLK_NONE && a->t > MS(V90A_RT_P2_MS)) v90a__end(a, V90A_ERR_RETRAINS);
        return o;
    }
    if (a->pcm) {
        /* V.92: the symbols on the network clock as the receiver keeps it */
        pcmtx_clock(&a->ptx);
        while (pcmtx_due(&a->ptx)) {
            int16_t sy = v90a__up92_symbol(a);
            if (a->state == V90A_ENDED) return 0;
            pcmtx_put(&a->ptx, sy, a->rx.step + a->rx.slew);
            if (a->slip) { pcmtx_slip(&a->ptx, a->slip); a->slip = 0; }
        }
        y = pcmtx_out(&a->ptx);
        if (a->ec_len > 0) {
            /* the canceller learns on TRN1u: full step for a quarter of it,
             * then 2^-2, then 2^-4, frozen at its end */
            int32_t q = a->ec_len / 4;
            if (a->ec_n == 0 || a->ec_n == q || a->ec_n == 2 * q) v90arx_ec(&a->rx, a->ec_n == 0 ? 0 : a->ec_n == q ? 2 : 4);
            if (++a->ec_n >= a->ec_len) {
                v90arx_ec(&a->rx, -1);
                a->erle_db10 = probe_db10(a->erle_rx + 1, a->erle_res + 1);
                a->ec_len = 0;
            }
        }
    } else {
        if (v34mod_due(&a->mod)) {
            int32_t re, im;
            v90a__up_symbol(a, &re, &im);
            v34mod_put(&a->mod, re, im);
            if (a->state == V90A_ENDED) return 0;
        }
        y = v34mod_tick(&a->mod);
    }
    if (a->md_on) {
        /* MD: uniform white noise at the transmit level (RMS of a uniform
         * variable is its peak over sqrt 3); the canceller at full step for
         * a quarter of it, then 2^-2, then 2^-4 */
        int32_t v, q = a->md_total / 4, mu;
        a->md_rng = a->md_rng * 1664525u + 1013904223u;
        v = (int32_t)(a->md_rng >> 16) - 32768;
        y += (int32_t)(((int64_t)v * a->cfg.level) / 18919);
        mu = a->md_samples < q ? 0 : a->md_samples < 2 * q ? 2 : 4;
        if (!a->ecm && (a->md_samples == 0 || a->md_samples == q || a->md_samples == 2 * q)) v90arx_ec(&a->rx, mu);
        a->md_samples++;
    }
    if (y > 32767) y = 32767;
    if (y < -32768) y = -32768;
    if (a->cfg.law) y = v90_octet_linear(a->cfg.law == 2, pcm_encode(a->cfg.law == 2, (int16_t)y));
    ecdly_put(&a->ecd, (int16_t)y);
    /* the host's slip (v90a_slip, 0.9.0): at its sample, in data mode */
    if (a->slip_due && a->now == a->slip_at) {
        a->slip_due = 0;
        if (a->state == V90A_DATA && a->ds == D_DATA) (void)v90arx_slip(&a->rx, a->slip_d, 0);
    }
    /* a packet bearer's fill held as a hole of zeros: in data mode only (0.8.0) */
    v90arx_fill_watch(&a->rx, a->state == V90A_DATA && a->ds == D_DATA);
    if (a->rx.slip_hold > 0) {
        /* a slip under way (the only time either is due): the canceller's
         * reference moves with the stream (ec_move: the echo reaches us
         * through the host's buffer as the rest does), within the history,
         * and its own history with it, or its taps would see a seam for
         * their 12 ms (a one-sample insertion behind a hybrid at -16 dB
         * retrained, measured); a drop's zeros go in before this sample */
        if (a->rx.ec_move) {
            int16_t hx[EC_NTAP];
            int k;
            /* the delay as moved, unclamped: an undone move comes back to it
             * exactly (one clamped at 0 or the history's end then lost what
             * it could not move by); afresh when another than us set it */
            if (!a->ec_moved || a->ecd.delay != ec_clamp(a->ec_want)) a->ec_want = a->ecd.delay;
            a->ec_moved = 1;
            a->ec_want += a->rx.ec_move;
            a->ecd.delay = ec_clamp(a->ec_want);
            a->rx.ec_move = 0;
            for (k = 0; k < EC_NTAP; k++) hx[k] = ecdly_ref(&a->ecd, 1 + k);
            ec_reline(&a->rx.ec, hx);
        }
        while (a->rx.slip_owed > 0 && (nd = v90arx_owed(&a->rx)) >= 0)
            for (i = 0; i < nd && a->state != V90A_ENDED; i++) v90a__on_dec(a, &a->rx.out[i]);
        if (a->state == V90A_ENDED) return 0;
    }
    ref = ecdly_ref(&a->ecd, 0);
    ecdly_next(&a->ecd);
    if (a->ecm == 1) ec_train(a, rx);
    nd = v90arx_tick(&a->rx, rx, ref);
    /* the digital modem's retrain: Tone B for more than 50 ms (9.5.2.2 / 9.7.2.2) */
    if (tonedet_tick(&a->tone_b, a->rx.eout)) a->rt_due = 2;
    if (a->ecm ? a->ecm == 1 && a->ecm_n - a->ecm_at > (a->ecm_end - a->ecm_at) * 3 / 4
               : (a->md_on && a->md_samples > a->md_total * 3 / 4) || (a->ec_len > 0 && a->ec_n > a->ec_len * 3 / 4)) {
        a->erle_rx += (int64_t)rx * rx;
        a->erle_res += (int64_t)a->rx.eout * a->rx.eout;
    }
    if (a->cfg.slip_watch) on_decs(a, nd);
    else for (i = 0; i < nd && a->state != V90A_ENDED; i++) v90a__on_dec(a, &a->rx.out[i]);
    if (a->state == V90A_DATA && a->ds == D_DATA && clk_diff(a->rx.n, a->rx.n0) >= CLK_REBASE_AT) v90a__rebase(a);
    if (a->state != V90A_ENDED) v90a__watch(a);
    if (a->job != JOB_NONE && a->state != V90A_ENDED && !a->rx.dsn_ran) {
        if (a->job_new) a->job_new = 0;         /* (begun this tick: the first step in the next) */
        else v90a__job_step(a);
    }
    return (int16_t)y;
}

int16_t v90a_tick(v90a_t *a, int16_t rx)
{
    int16_t y;
    if (a->state == V90A_RETRAIN) {
        /* 9.5.2 / 9.7.2: 70 ms of silence, then Tone A and Phase 2 */
        a->now++; a->t++;
        if (a->t >= MS(70)) {
            p2call_cfg pc;
            p2_cfg(a, &pc);
            p2call_init_v90_retrain(&a->p2, &pc, &a->info0d);
            a->state = V90A_P2; a->t = 0;
        }
        return 0;
    }
    y = tick(a, rx);
    /* our cleardown goes on to its end (V90A_ERR_HANGUP) whatever the
     * digital modem does meanwhile: its Tone B is not a retrain then */
    if (a->clearing) a->rt_due = 0;
    if (a->rt_due || (a->state == V90A_ENDED && a->rt_check)) {
        /* the digital modem's Tone B, our receiver's watch, or a Phase 3,
         * 4 or renegotiation of ours that failed */
        v90a__begin_retrain(a, a->rt_due == 2 ? 0 : a->rt_due ? WHY_RX_ERRORS : WHY_OURS);
        return 0;
    }
    return y;
}

int v90a_slip(v90a_t *a, int delta, int32_t rel)
{
    if (a->state != V90A_DATA || a->ds != D_DATA || delta == 0) return -1;
    if (rel <= 0) return v90arx_slip(&a->rx, delta, -rel);
    if (a->slip_due) return -1;
    /* this tick's now is a->now + 1 (v90a_tick counts first) */
    a->slip_at = a->now + 1 + (uint32_t)rel; a->slip_d = delta; a->slip_due = 1;
    return 0;
}

int v90a_tx_rate(const v90a_t *a) { return a->state == V90A_DATA ? a->up_rate : 0; }
int v90a_rx_rate(const v90a_t *a) { return a->state == V90A_DATA ? a->down_rate : 0; }

int v90a_snr_db10(const v90a_t *a)
{
    /* the mean power of the data constellations' levels over the error */
    int64_t pw = 0;
    int s, u, n = 0, v;
    if (a->state != V90A_DATA) return -1;
    for (s = 0; s < 6; s++)
        for (u = 0; u < 128; u++)
            if ((a->cp.mask[a->cp.idx[s]][u >> 3] >> (u & 7)) & 1 && a->res.lv[s][u] > 0) {
                pw += (int64_t)a->res.lv[s][u] * a->res.lv[s][u];
                n++;
            }
    if (!n) return -1;
    v = probe_db10(pw / n, v90arx_mse(&a->rx) > 0 ? (int64_t)v90arx_mse(&a->rx) : 1);
    return v < 0 ? 0 : v > 600 ? 600 : v;
}

int v90a_cleardown(v90a_t *a)
{
    if (a->state != V90A_DATA) return -1;
    a->clearing = 1;
    a->rx_ready = a->tx_ready = 0;
    a->state = V90A_RENEG; a->t = 0;
    if (a->pcm) {
        /* 9.11: a renegotiation, CPu with drn = 0; what an earlier one or
         * Phase 4 heard is not this one's (v90a__renegotiate) */
        v92aseq_restart(&a->aseq); a->got_suvd = a->got_cpd = a->got_ack = a->got_ed = 0;
        a->ru_due = 1; a->cpus_left = CLEAR_CPS;
    } else go_s(a);
    return 0;
}

int v90a_retrain(v90a_t *a)
{
    if ((a->state != V90A_DATA && a->state != V90A_RENEG) || a->clearing || a->rt_recent >= V90A_MAX_RETRAINS) return -1;
    v90a__begin_retrain(a, 1);
    return 0;
}

int v90a_renegotiate(v90a_t *a, int max_rx_bps)
{
    if (a->state != V90A_DATA) return -1;
    if (max_rx_bps > 0) a->cfg.max_rx_bps = a->max_rx0 > 0 && max_rx_bps > a->max_rx0 ? a->max_rx0 : max_rx_bps;
    return v90a__renegotiate(a, 1);
}
