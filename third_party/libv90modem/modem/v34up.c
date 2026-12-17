/* The shared V.34 upstream receiver. See v34up.h. */
#include "v34up.h"
#include "v34sr.h"

/* v34up_dec16 with gate_eq V34UP_GATE_LOCK: the receiver's MSE (qamrx_t.mse,
 * Q16) from which it is taken to be out of lock: -18 dB, worse than any
 * line 16 points are decided on */
#define V34UP_LOCK_MSE 1024

void v34up_sync_pp(v34up_t *u, const sdet_t *sd, int sym_rate)
{
    int32_t d = (int32_t)(((int64_t)132000 * 256 * v34sr_den(sym_rate)) / v34sr_num(sym_rate)) - (SDET_DELAY(sd) + 1) * 256;
    qamrx_sync(&u->rx, d);
}

int v34up_known(v34up_t *u, int n_trn)
{
    qamrx_t *r = &u->rx;
    int32_t dr, di;
    int n = r->nsym - 1;
    if (n < V34_PP_LEN) v34_pp(n, &dr, &di); else v34trn_next(&u->ref, &dr, &di);
    qamrx_update(r, dr, di, QRX_EQ | QRX_CARRIER | (n > 300 ? QRX_TIMING : 0), n < 600 ? 10 : 11);
    return n >= V34_PP_LEN + n_trn - 1;
}

unsigned v34up_dec4(v34up_t *u, unsigned upd_flags)
{
    qamrx_t *r = &u->rx;
    v34_pt_t pt;
    int32_t dr = r->zr < 0 ? -QRX_REF : QRX_REF, di = r->zi < 0 ? -QRX_REF : QRX_REF;
    qamrx_update(r, dr, di, upd_flags, 12);
    pt.re = (int16_t)(dr < 0 ? -V34_ONE : V34_ONE); pt.im = (int16_t)(di < 0 ? -V34_ONE : V34_ONE);
    return v34_tdem_put(&u->tdem, pt);
}

unsigned v34up_dec16(v34up_t *u, int gate_eq)
{
    qamrx_t *r = &u->rx;
    v34_pt_t pt;
    int32_t lev = (int32_t)(((int64_t)QRX_REF * v34_gain_q14(V34_ENERGY_16PT_Q8)) >> 14);
    int qr = r->zr >= 2 * lev ? 3 : r->zr >= 0 ? 1 : r->zr >= -2 * lev ? -1 : -3;
    int qi = r->zi >= 2 * lev ? 3 : r->zi >= 0 ? 1 : r->zi >= -2 * lev ? -1 : -3;
    int32_t dr = qr * lev, di = qi * lev;
    unsigned eq = QRX_EQ;
    if (gate_eq) {
        int32_t er = r->zr - dr, ei = r->zi - di;
        if (er < 0) er = -er;
        if (ei < 0) ei = -ei;
        if (!(er < lev / 2 && ei < lev / 2)) {
            eq = 0;
            /* far from every point, and the receiver out of lock (its MSE
             * V34UP_LOCK_MSE or worse, where a noisy line in lock is well
             * below): the carrier and timing loops take the quadrant's
             * centre (2 lev, 2 lev), which the 16 points average to, not
             * the 16-point decision. A phase detector without bias that
             * pulls in over 45 degrees either way (90 is the differential
             * decoder's). A packet bearer's slip of the stream (a late
             * packet played late, a jerk) turns the carrier by its length;
             * past 20 degrees or so the 16-point decisions alone drove the
             * loop's frequency away for good, and the client's MP' and E
             * were never decoded (K56flex: K56D_ERR_NO_E). In lock, as
             * before (the quadrant's centre is a noisy detector there).
             * K56flex (0.7.8) and x2d (0.8.0, line E: the same receiver, the
             * same runaway after a slip in the client's MP) */
            if (gate_eq == V34UP_GATE_LOCK && r->mse >= V34UP_LOCK_MSE) {
                dr = r->zr < 0 ? -2 * lev : 2 * lev;
                di = r->zi < 0 ? -2 * lev : 2 * lev;
            }
        }
    }
    qamrx_update(r, dr, di, eq | QRX_CARRIER | QRX_TIMING | QRX_DENSE, 12);
    pt.re = (int16_t)(qr * V34_ONE); pt.im = (int16_t)(qi * V34_ONE);
    return v34_tdem_put(&u->tdem, pt);
}

/* QRX_SURE's limit for v34up_data, with every change of the gain: half the
 * points' spacing (2 V34_ONE, which scale_out makes gain / 2), squared: an
 * error that far is near the cell's edge, so more likely the wrong cell than
 * noise */
static void sure_set(v34up_t *u)
{
    u->rx.sure_e2 = (uint64_t)((int64_t)u->gain * u->gain / 16);
}

int v34up_data_begin(v34up_t *u, const v34_cfg_t *c, v34_putbit_fn put, void *user)
{
    int32_t d;
    if (v34_params_init(&u->par, c) != 0) return -1;
    v34_rx_init(&u->vrx, &u->par, put, user);
    u->gain = (int32_t)v34_gain_q14(u->par.energy_tx_q8);
    sure_set(u);
    /* the error this rate tolerates: SNR = 9 dB + 3 dB per bit per symbol,
     * less the slack; 3 dB is a factor of two */
    d = V34UP_SNR0_DB10 + 30 * c->data_rate / c->symbol_rate - V34UP_SLACK_DB10;
    u->mse_limit = 65536 >> (d / 30);
    u->mse_limit -= u->mse_limit * (d % 30) / 60;
    u->q_bad = u->q_dead = u->q_slow = 0;
    u->run = u->run_good = 0;
    u->since_hole = V34UP_NO_HOLE; u->hole_len = 0;
    u->rx.c_hold = -1; u->rx.glide = 0;     /* QRX_GLIDE: the new data mode's centroid */
    u->quiet = 0;
    return 0;
}

static inline int data_sym(v34up_t *u, int watch_dead, int watch_slow, int coast)
{
    qamrx_t *r = &u->rx;
    v34_pt_t in, tent, sent;
    int32_t dr, di;
    /* (v34_nl_decode and v34_nl_encode are identities at nonlinear 0) */
    in = v34up_scale_in(u);
    if (u->par.cfg.nonlinear) in = v34_nl_decode(&u->par, in);
    v34_rx_put(&u->vrx, in, &tent);
    sent = u->par.cfg.nonlinear ? v34_nl_encode(&u->par, tent) : tent;
    v34up_scale_out(u, sent, &dr, &di);
    /* QRX_SURE (its limit set with the gain, sure_set): half the points' spacing:
     * near the cell's edge, so more likely the wrong cell than noise. Not
     * before B1 has passed: the loop is still settling from training. Nor
     * once the error has been over the rate's limit for V34UP_SURE_QBAD
     * symbols in a row: the carrier is then out of lock, not hit (a
     * whole-symbol shift of a bearer turns it by f_c x the shift, every
     * point in the wrong cell), and with only sure points steering it
     * the loop would never pull back in (0.8.0 line E, with PR #22). And
     * only with the error watch on (watch_slow), whose count is that gate:
     * x2d keeps it off, and its upstream stayed garbled after a late
     * packet, no retrain (0.8.0 re-review of 0cee445) */
    if (coast) qamrx_update(r, dr, di, QRX_DENSE | QRX_GLIDE | QRX_COAST, 13);    /* (GLIDE: its hold kept) */
    else qamrx_update(r, dr, di, QRX_EQ | QRX_CARRIER | QRX_TIMING | QRX_DENSE | QRX_GLIDE
                      | (u->rx_ready && watch_slow && u->q_bad < V34UP_SURE_QBAD ? QRX_SURE : 0), 13);
    if (v34up_b1_in(u)) {
        if (u->vrx.b1_errors * 8 > u->vrx.b1_bits) return V34UP_B1_BAD;
        u->rx_ready = 1;
    }
    return v34up_watch(u, watch_dead, watch_slow);
}

int v34up_data(v34up_t *u, int watch_dead, int watch_slow) { return data_sym(u, watch_dead, watch_slow, 0); }
int v34up_data_coast(v34up_t *u, int watch_dead, int watch_slow) { return data_sym(u, watch_dead, watch_slow, 1); }

int v34up_watch(v34up_t *u, int watch_dead, int watch_slow)
{
    const qamrx_t *r = &u->rx;
    if (u->rx_ready && watch_dead) {
        if (r->mse > V34UP_DEAD_MSE) { if (++u->q_dead > V34UP_BAD_SYMS) return V34UP_DEAD; }
        else u->q_dead = 0;
    }
    if (u->rx_ready && watch_slow) {
        /* the error's mean (v34up_mse_mean), and the watch: up on a symbol
         * over the limit, down on one under it (q_bad, symbols over it in
         * a row, is QRX_SURE's gate; never more than q_slow) */
        if (u->mse_m <= 0) u->mse_m = (int64_t)r->mse << 8;
        else u->mse_m += (((int64_t)r->mse << 8) - u->mse_m) / V34UP_MEAN_SYMS;
        /* (the run: V34UP_RUN_GOOD under the limit in a row end it) */
        if (r->mse > u->mse_limit) { u->run++; u->run_good = 0; }
        else if (u->run && ++u->run_good >= V34UP_RUN_GOOD) u->run = u->run_good = 0;
        if (r->mse > u->mse_limit) {
            u->q_bad++;
            if (++u->q_slow > V34UP_BAD_SYMS) { u->q_slow = u->q_bad = 0; return V34UP_SLOW; }
        } else {
            u->q_bad = 0;
            if (u->q_slow > 0) u->q_slow--;
        }
    }
    /* loss of the upstream signal */
    if (u->zpw < (int64_t)QRX_REF * QRX_REF / 8) {
        if (u->since_hole) u->hole_len = 0;     /* (a new hole) */
        u->hole_len++; u->since_hole = 0;
    }
    else if (u->since_hole < V34UP_NO_HOLE) u->since_hole++;
    if (u->zpw < (int64_t)QRX_REF * QRX_REF / 8) {
        if (++u->quiet > V34UP_LOSS_SYMS) return V34UP_LOST;
    } else {
        u->quiet = 0;
    }
    /* out of step with the far end's frames (0.7.7) */
    if (u->rx_ready && watch_dead && v34_rx_frames_lost(&u->vrx)) return V34UP_FRAMES;
    return V34UP_NONE;
}

int v34up_retry(v34up_t *u, const v34_cfg_t *alt)
{
    v34_putbit_fn put = u->vrx.put;
    void *user = u->vrx.user;
    if (v34_params_init(&u->par, alt) != 0) return -1;
    v34_rx_init(&u->vrx, &u->par, put, user);
    u->gain = (int32_t)v34_gain_q14(u->par.energy_tx_q8);
    sure_set(u);
    return 0;
}

int v34up_replay_sym(v34up_t *u, int16_t re, int16_t im)
{
    v34_pt_t x;
    x.re = re; x.im = im;
    v34_rx_put(&u->vrx, v34_nl_decode(&u->par, x), NULL);
    return v34up_b1_in(u);
}

int v34up_s_flush(v34up_t *u, const sdet_t *sd)
{
    if (u->rx_ready) {
        unsigned n = v34_rx_s_run(&u->vrx);
        if (n == 0 && v34_rx_s_begins(&u->vrx) && sd->present < SDET_PRESENT + SDET_RUN_WAIT) return 0;
        if (n > 0) v34_rx_flush_before(&u->vrx, n);
    }
    u->rx_ready = 0;
    return 1;
}

int v34up_ec_schedule(ec_t *ec, ecdly_t *ecd, int measure, int diff, int16_t rxs,
                      int32_t n, int32_t *from, int32_t fast, int mu_fast)
{
    if (measure) {
        if (ecdly_measure(ecd, n - *from, rxs, diff)) ec_init(ec);
        *from += ECDLY_SAMPLES;
    }
    if (n < *from) return -1;
    if (n < *from + fast) return mu_fast;
    return 3;
}
