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

/* Some callers change level between E and B1. At 33600 a 6% drop
 * moves the outer points by a whole cell, so decision-directed tracking
 * cannot pull the gain back. Compare the first mapping frame against
 * the known ones of B1 before the Viterbi decoder releases any bits.
 * |re| + |im| is unchanged by quadrant rotations, including those due
 * to the initial differential and trellis states. */
static int b1_level(int re, int im)
{
    return (re < 0 ? -re : re) + (im < 0 ? -im : im);
}

void v34up_b1_gain(v34up_t *u)
{
    v34_rx_t *rx = &u->vrx;
    v34_tx_t ref;
    v34_pt_t x[8];
    int level[8];
    int i, got = 0, want = 0, scale, error = 0;
    if (u->par.precode || u->par.cfg.nonlinear || u->par.map.L < 512) return;
    v34_tx_init(&ref, &u->par, NULL, NULL);
    for (i = 0; i < 8; i++) {
        v34_pt_t pt;
        v34_tx_symbol(&ref, &pt, NULL);
        x[i].re = rx->xd[i][0]; x[i].im = rx->xd[i][1];
        got += b1_level(x[i].re, x[i].im);
        level[i] = b1_level(pt.re, pt.im);
        want += level[i];
    }
    /* Each reference coordinate is an odd multiple of V34_ONE, so
     * want is positive. got <= 16 * 32768. Q10 ratio. Leave ordinary level variation to the equaliser.
     * Require a consistent step of 4 to 10%, with mean absolute
     * residual below a quarter of the point spacing (2 * V34_ONE). */
    scale = (got * 1024 + want / 2) / want;
    if (scale < 922 || scale > 1126 || (scale > 983 && scale < 1065)) return;
    for (i = 0; i < 8; i++) {
        int d = b1_level(x[i].re, x[i].im) - level[i] * scale / 1024;
        error += d < 0 ? -d : d;
    }
    if (error >= 4 * V34_ONE) return;

    u->gain = (u->gain * scale + 512) / 1024;
    sure_set(u);
    v34_rx_init(rx, &u->par, rx->put, rx->user);
    for (i = 0; i < 8; i++) {
        x[i].re = clip16(x[i].re * 1024 / scale);
        x[i].im = clip16(x[i].im * 1024 / scale);
        v34_rx_put(rx, x[i], NULL);
    }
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
    if (coast) { qamrx_update(r, dr, di, QRX_DENSE | QRX_GLIDE, 13); qamrx_coast(r); }     /* (GLIDE: its hold kept) */
    else qamrx_update(r, dr, di, QRX_EQ | QRX_CARRIER | QRX_TIMING | QRX_DENSE | QRX_GLIDE
                      | (u->rx_ready && watch_slow && u->q_bad < V34UP_SURE_QBAD ? QRX_SURE : 0), 13);
    if (v34up_b1_in(u)) {
        if (!v34up_b1_ok(u)) return V34UP_B1_BAD;
        u->rx_ready = 1;
    }
    return v34up_watch(u, watch_dead, watch_slow);
}

int v34up_data(v34up_t *u, int watch_dead, int watch_slow) { return data_sym(u, watch_dead, watch_slow, 0); }
int v34up_data_coast(v34up_t *u, int watch_dead, int watch_slow) { return data_sym(u, watch_dead, watch_slow, 1); }

/* the receiver's input is within 12 dB of the level its gain was set for */
static int line_there(const qamrx_t *r)
{
    int64_t rms = 2048 * 256 / r->gain;
    return r->pw * 16 >= rms * rms;
}

int v34up_watch(v34up_t *u, int watch_dead, int watch_slow)
{
    const qamrx_t *r = &u->rx;
    /* No signal: a hole, or the far end gone. The error of deciding silence
     * says nothing of the line, so the watches stand still (0.9.9: they asked
     * for a renegotiation or a retrain into a stall that was about to end).
     * Not the run: resync_slip knows a slip by its run beginning where the
     * hole does, so it counts the hole's symbols too */
    int low = u->zpw < (int64_t)QRX_REF * QRX_REF / 8;
    /* A burst can shrink the equaliser until all it makes of a good signal
     * is this weak. Then the line is there, and it is the watches that have
     * the receiver trained again: past 1/8 s of it, longer than a hole takes
     * to leave the input's power */
    int deaf = low && u->quiet > (int32_t)u->par.cfg.symbol_rate / 8 && line_there(r);
    int silent = low && !deaf;
    if (u->rx_ready && watch_dead && !silent) {
        if (r->mse > V34UP_DEAD_MSE) { if (++u->q_dead > V34UP_BAD_SYMS) return V34UP_DEAD; }
        else u->q_dead = 0;
    }
    if (u->rx_ready && watch_slow) {
        /* (the run: V34UP_RUN_GOOD under the limit in a row end it) */
        if (r->mse > u->mse_limit) { u->run++; u->run_good = 0; }
        else if (u->run && ++u->run_good >= V34UP_RUN_GOOD) u->run = u->run_good = 0;
    }
    if (u->rx_ready && watch_slow && !silent) {
        /* the error's mean (v34up_mse_mean), and the watch: up on a symbol
         * over the limit, down on one under it (q_bad, symbols over it in
         * a row, is QRX_SURE's gate; never more than q_slow) */
        if (u->mse_m <= 0) u->mse_m = (int64_t)r->mse << 8;
        else u->mse_m += (((int64_t)r->mse << 8) - u->mse_m) / V34UP_MEAN_SYMS;
        if (r->mse > u->mse_limit) {
            u->q_bad++;
            if (++u->q_slow > V34UP_BAD_SYMS) { u->q_slow = u->q_bad = 0; return V34UP_SLOW; }
        } else {
            u->q_bad = 0;
            if (u->q_slow > 0) u->q_slow--;
        }
    }
    /* loss of the upstream signal */
    if (low) {
        if (u->since_hole) u->hole_len = 0;     /* (a new hole) */
        u->hole_len++; u->since_hole = 0;
    }
    else if (u->since_hole < V34UP_NO_HOLE) u->since_hole++;
    if (deaf) {
        ;       /* neither: the time without signal stands still */
    } else if (silent) {
        if (++u->quiet > (int32_t)(V34UP_LOSS_MS / 100 * (int32_t)u->par.cfg.symbol_rate / 10)) return V34UP_LOST;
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

/* ---- (0.9.0, #68) the slip watch: see v34up.h ---- */

#define SL_ONE      ((int32_t)1 << 24)  /* a sample, in the receiver's clock (Q24) */
#define SL_HOLD_MAX 8192                /* the longest wait after trials that changed nothing */
#define SL_REPAIRED 256                 /* symbols after a repair before a trial again (rx.mse,
                                           a mean of 64, still holds the trial's first symbols) */
#define SL_LATE     4                   /* symbols a trial chosen waits to be on the receiver's */
typedef char v34slip_keeps_check[(V34UP_SL_KEEPS & (V34UP_SL_KEEPS - 1)) == 0 ? 1 : -1];

void v34slip_init(v34slip_t *s, int mode)
{
    s->samples = 0; s->base = 0; s->favg = 0;
    s->keep_n = s->keep_i = s->keeps = 0;
    s->hold = 0; s->hold_next = V34UP_SL_HOLD;
    s->repairs = 0; s->state = V34UP_SL_CALM; s->pick = 0; s->fixed = 0;
    s->mode = (uint8_t)mode; s->flags = 0;
}

/* the receiver as it is, every V34UP_SL_EVERY calm symbols (right after a
 * symbol: qamrx_clock), as V.34's echo search keeps it (sup34.c keep) */
static void sl_keep(v34slip_t *s, const qamrx_t *r)
{
    s->favg = s->favg ? s->favg + r->freq - s->favg / 4096 : (int64_t)r->freq * 4096;
    if (++s->keep_n < V34UP_SL_EVERY) return;
    s->keep_n = 0; s->keep_i = (s->keep_i + 1) & (V34UP_SL_KEEPS - 1);
    if (s->keeps < V34UP_SL_KEEPS) s->keeps++;
    s->keep_at[s->keep_i].clock = qamrx_clock(r, s->samples); s->keep_at[s->keep_i].nsym = r->nsym;
    qamrx_keep(r, s->favg, s->keep_at[s->keep_i].clock, &s->keep[s->keep_i & 1]);
}

/* The error's step: the trials begin, right after the receiver's symbol.
 * Each from the receiver put back as it was at the keep before the last
 * (the last may be of after the slip), its loops where they would be by
 * now at timing's rate over the keeps (qamrx_put_back); from the receiver
 * as it is when there is no such keep. Then their instants a sample
 * earlier and a sample later */
static void sl_begin(v34slip_t *s, const qamrx_t *r)
{
    int k;
    s->tr[0] = *r; s->tr[1] = *r;
    if (s->keeps >= 3) {
        const qamrx_keep_t *kp = &s->keep[(s->keep_i - 1) & 1];
        int i0 = (s->keep_i + 1 - s->keeps) & (V34UP_SL_KEEPS - 1);
        int32_t t = (int32_t)(kp->clock - s->keep_at[i0].clock);
        int32_t n = kp->nsym - s->keep_at[i0].nsym;
        int32_t age = (int32_t)(((uint32_t)r->nsym - (uint32_t)kp->nsym) & 0x7fffffffu);
        if (n > 0 && age <= V34UP_SL_OLD) {
            uint32_t clock = qamrx_clock(r, s->samples);
            for (k = 0; k < 2; k++) qamrx_put_back(&s->tr[k], kp, (int64_t)t * 4096 / n, clock);
        }
    }
    s->tr[0].tnext -= SL_ONE; s->tr[1].tnext += SL_ONE;
    for (k = 0; k < 3; k++) { s->e[k] = 0; s->n[k] = 0; }
    s->state = V34UP_SL_TRIAL;
}

/* |e|^2 of the symbol just decided by r, into e[k] once the flush is past */
static void sl_count(v34slip_t *s, const qamrx_t *r, int k)
{
    int32_t n = ++s->n[k];
    int64_t e2;
    if (n <= V34UP_SL_FLUSH || n > V34UP_SL_FLUSH + V34UP_SL_WIN) return;
    /* (each held under 2^40: the window's sum, and four times it, fit) */
    e2 = (int64_t)r->er * r->er + (int64_t)r->ei * r->ei;
    s->e[k] += e2 < ((int64_t)1 << 40) ? e2 : (int64_t)1 << 40;
}

/* the error (rx.mse's units, Q16 of the 4-point training power) above
 * which the receiver is not in step: data mode, the rate's limit; the
 * sequences, V34UP_SL_SEQ_MSE */
static int32_t sl_limit(const v34slip_t *s, const v34up_t *u)
{
    return s->mode == V34UP_SL_DATA ? u->mse_limit : V34UP_SL_SEQ_MSE;
}

/* All three have counted the window: a trial whose error is under a
 * quarter of the receiver's and under the limit (rx.mse's units are |e|^2
 * / 2^9: |d|^2 is the 4-point power 2^25 in both modes) takes the
 * receiver's place, the better of the two; otherwise no trial again for
 * hold_next symbols, doubled */
static void sl_judge(v34slip_t *s, const v34up_t *u)
{
    int b = s->e[1] <= s->e[2] ? 1 : 2;
    if (s->n[0] < V34UP_SL_FLUSH + V34UP_SL_WIN || s->n[1] < V34UP_SL_FLUSH + V34UP_SL_WIN
        || s->n[2] < V34UP_SL_FLUSH + V34UP_SL_WIN) return;
    if (s->e[b] * 4 <= s->e[0] && (s->e[b] >> 9) <= (int64_t)sl_limit(s, u) * V34UP_SL_WIN) {
        s->state = V34UP_SL_ADOPT; s->pick = (int8_t)(b - 1); s->n[0] = 0;
        return;
    }
    s->state = V34UP_SL_CALM;
    s->hold = s->hold_next;
    s->hold_next = s->hold_next >= SL_HOLD_MAX / 2 ? SL_HOLD_MAX : 2 * s->hold_next;
}

/* the trial chosen takes the receiver's place, on the symbol both have
 * just decided (the decoder's next is the next of both). The click
 * blanker's level is the receiver's own (the trials are given its
 * samples). The keeps start again: their clock is a sample away */
static void sl_adopt(v34slip_t *s, v34up_t *u)
{
    int32_t bpw = u->rx.bpw;
    u->rx = s->tr[s->pick];
    u->rx.bpw = bpw;
    s->state = V34UP_SL_CALM;
    s->hold = SL_REPAIRED; s->hold_next = V34UP_SL_HOLD;
    s->keeps = s->keep_n = 0;
    s->repairs++; s->fixed = 1;
}

/* A trial's symbol: decided on its own, as the receiver decides (data
 * mode: the nearest point, the decoder's tentative decision without
 * precoding, v34slip_data; the sequences: the quadrant's point,
 * v34up_dec4), the loops held through the flush (its equaliser line half
 * of the old instants), then adapted as the receiver's are */
static void sl_trial_sym(v34slip_t *s, const v34up_t *u, int k)
{
    qamrx_t *t = &s->tr[k];
    int32_t dr, di;
    int flush = s->n[k + 1] < V34UP_SL_FLUSH;
    if (s->mode == V34UP_SL_DATA) {
        uint32_t g = (uint32_t)u->gain;
        v34_pt_t in;
        in.re = clip16((int32_t)div_s64_u32((int64_t)t->zr * 512, g));
        in.im = clip16((int32_t)div_s64_u32((int64_t)t->zi * 512, g));
        if (u->par.cfg.nonlinear) in = v34_nl_encode(&u->par, v34_slice(&u->par, v34_nl_decode(&u->par, in)));
        else in = v34_slice(&u->par, in);
        v34up_scale_out(u, in, &dr, &di);
        qamrx_update(t, dr, di, flush ? QRX_DENSE | QRX_GLIDE
                                      : QRX_EQ | QRX_CARRIER | QRX_TIMING | QRX_DENSE | QRX_GLIDE, 13);
        if (flush) qamrx_coast(t);
    } else {
        dr = t->zr < 0 ? -QRX_REF : QRX_REF; di = t->zi < 0 ? -QRX_REF : QRX_REF;
        qamrx_update(t, dr, di, flush ? 0 : (int)s->flags, 12);
        if (flush) qamrx_coast(t);
    }
    sl_count(s, t, k + 1);
    if (s->state == V34UP_SL_TRIAL) sl_judge(s, u);
}

int v34slip_tick(v34slip_t *s, v34up_t *u, int16_t x)
{
    qamrx_t *r = &u->rx;
    int got, k;
    if (s->mode == V34UP_SL_DATA) x = qamrx_blank(r, x);
    s->samples++;
    got = qamrx_tick(r, x);
    if (got) u->zpw += (((int64_t)r->zr * r->zr + (int64_t)r->zi * r->zi) - u->zpw) / 16;
    if (s->state == V34UP_SL_CALM) return got;
    for (k = 0; k < 2; k++) {
        if (!qamrx_tick(&s->tr[k], x)) continue;
        sl_trial_sym(s, u, k);
        /* a trial a sample later is on the receiver's symbol after it */
        if (s->state == V34UP_SL_ADOPT && s->pick == k && !got && s->tr[k].nsym == r->nsym) { sl_adopt(s, u); return 0; }
    }
    return got;
}

/* the watch, right after the receiver's symbol */
static void sl_watch(v34slip_t *s, v34up_t *u)
{
    const qamrx_t *r = &u->rx;
    int32_t thr, lim = sl_limit(s, u);
    switch (s->state) {
    case V34UP_SL_CALM:
        if (s->base == 0) s->base = r->mse > 0 ? r->mse : 1;
        thr = 2 * s->base > lim ? 2 * s->base : lim;
        if (s->hold > 0) s->hold--;
        if (r->mse <= thr) {
            s->base += (r->mse - s->base) / 256;
            if (s->base <= 0) s->base = 1;
            sl_keep(s, r);
        } else if (s->hold == 0) {
            sl_begin(s, r);
        }
        break;
    case V34UP_SL_TRIAL:
        sl_count(s, r, 0);
        sl_judge(s, u);
        /* (a trial that never counts its window: the receiver's own symbols twice it) */
        if (s->state == V34UP_SL_TRIAL && s->n[0] > 2 * (V34UP_SL_FLUSH + V34UP_SL_WIN)) {
            s->state = V34UP_SL_CALM; s->hold = s->hold_next;
        }
        break;
    default:
        break;
    }
    if (s->state == V34UP_SL_ADOPT) {
        /* a trial a sample earlier is on the receiver's symbol by now */
        if (s->tr[s->pick].nsym == r->nsym) sl_adopt(s, u);
        else if (++s->n[0] > SL_LATE) { s->state = V34UP_SL_CALM; s->hold = s->hold_next; }
    }
}

int v34slip_data(v34slip_t *s, v34up_t *u, int watch_dead, int watch_slow)
{
    int ev = data_sym(u, watch_dead, watch_slow, 0);
    if (u->par.precode || !u->rx_ready) s->state = V34UP_SL_CALM;
    else sl_watch(s, u);
    return ev;
}

unsigned v34slip_dec4(v34slip_t *s, v34up_t *u, unsigned upd_flags)
{
    unsigned bits = v34up_dec4(u, upd_flags);
    s->flags = (uint8_t)upd_flags;
    sl_watch(s, u);
    return bits;
}
