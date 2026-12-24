/* See v23.h. The start (who raises a carrier first, held at mark before
 * it is believed) and the half-duplex turnaround (quiet waits, preamble,
 * hang, fade) follow BinModem (by ArcLamp, taken with the author's
 * permission): crates/datapump/src/v23.rs on its GitHub main (not in the
 * local checkout, ext/BinModem) and crates/datapump/src/bell202.rs, whose
 * turnaround constants and comments v23.rs repeats; written here in fixed
 * point. The clamp, the waits sized to the round trip, the detector's
 * line level and the time limits are ours. */
#include "v23.h"
#include "sintab.h"
#include "v23_bpf.h"
#include "v23h_bpf.h"

#define MS(ms) ((int32_t)(ms) * (V23_FS / 1000))

/* the start (v23.h). Circuit 109 OFF to ON during call establishment is
 * 300 to 700 ms (Table 3/V.23): the far carrier at mark this long before
 * the listening end answers it */
#define V23_CARRIER_HELD_MS 450
/* the far end at mark this long more before data may flow */
#define V23_MARK_HELD_MS    200
/* ... and for an answering end that receives the forward channel: longer
 * than a V.25 calling tone's burst of 1300 Hz (0.5 to 0.7 s, V.25 5.2.1) */
#define V23_CT_GUARD_MS     750
/* the received line signal detector: on above -43 dBm, off below -48 dBm,
 * at least 2 dB of hysteresis (8.4); a peak amplitude of 110 is about -46
 * dBm0 (as V.21's, modem/ans_legacy.c), off 3 dB below that. Circuit 109
 * OFF to ON 10 to 20 ms, ON to OFF 5 to 15 ms outside call establishment
 * (Table 3/V.23) */
#define V23_CD_ON_AMP       110
#define V23_CD_OFF_AMP       78
#define V23_CD_ON_MS         10
#define V23_CD_OFF_MS        10
/* ... and a carrier comes up at mark (every one does: the start, a turn's
 * 30 ms preamble, of which the line delay and our filters leave some 15
 * ms): believed once it has held mark this long, which hiss
 * near the threshold does not (after BinModem) */
#define V23_CD_MARK_MS       10
#define V23_JM_GUARD_MS     300
/* asymmetric data mode: the far carrier gone this long ends the call */
#define V23_LOSS_MS         400
/* half duplex: circuit 105 to 106 with no protection against line echoes,
 * 20 to 40 ms (Table 3/V.23 a): mark before the first bit; mark held after
 * the last; the fade (V.23 has no turn-off tone: the far receiver sees the
 * level fall while its discriminator still reads mark) (BinModem's); our
 * receiver held at mark after our carrier is gone, 8.5 i)'s 150 ms (or the
 * round trip and 40 ms: v23.h); the answering end's quiet wait over the
 * calling end's (the clamp) by the round trip and this much */
#define V23_PREAMBLE_MS         30
#define V23_HANG_MS             20
#define V23_FADE_MS             20
#define V23_CLAMP_MS           150
#define V23_DEFER_MS            50
/* half duplex: nothing from the far end this long while we are quiet ends
 * the call; a turn that waits this long for a quiet line ends it too */
#define V23_IDLE_MS          60000
#define V23_TURN_WAIT_MS     10000
/* half duplex: energy over the on threshold this long makes the line busy */
#define V23_BUSY_MS              2
/* half duplex without V.8: characters one carrier brings before the far
 * end counts as heard; and a carrier that brought one in the last this
 * many ms is not dropped for a step down in its level */
#define V23_HEARD_CHARS          2
#define V23_CHAR_HELD_MS       500
#if V23_BPF_N != V23H_BPF_N
#error "the two V.23 receive band-passes share one loop"
#endif

/* ---- the correlator: modem/v21.c's, one bit long, products scaled one
 * bit further down (a 107-sample window of full-scale products fits 32
 * bits, the sum of the four squares 64) ---- */
static uint32_t phase_inc(int f) { return (uint32_t)(((uint64_t)(uint32_t)f << 32) / V23_FS); }

void v23dem_init(v23dem_t *d, int f_mark, int f_space, int baud)
{
    int i;
    d->pmark = d->pspace = 0;
    d->dmark = phase_inc(f_mark);
    d->dspace = phase_inc(f_space);
    /* a fifth longer than a bit (1200 baud: 8 samples, 600: 16; 75: the
     * most there is, 107, one bit): at 1200 baud the space tone sits
     * nearer the mark correlator's null, and fewer chars are lost to noise
     * (measured: about 3 dB less noise needed than with one bit) */
    d->win = (V23_FS * 6 / 5 + baud / 2) / baud;
    if (d->win > V23_MAXWIN) d->win = V23_MAXWIN;
    for (i = 0; i < V23_MAXWIN; i++) d->mi[i] = d->mq[i] = d->si[i] = d->sq[i] = 0;
    d->smi = d->smq = d->ssi = d->ssq = 0;
    d->wpos = 0;
    d->energy = 0; d->mark = 0;
}

int v23dem_tick(v23dem_t *d, int16_t xin)
{
    int32_t x = xin, w = d->wpos;
    int32_t pmi = (x * tab_cos(d->pmark)) >> 7, pmq = (x * tab_sin(d->pmark)) >> 7;
    int32_t psi = (x * tab_cos(d->pspace)) >> 7, psq = (x * tab_sin(d->pspace)) >> 7;
    int64_t mp, sp;
    d->smi += pmi - d->mi[w]; d->mi[w] = pmi;
    d->smq += pmq - d->mq[w]; d->mq[w] = pmq;
    d->ssi += psi - d->si[w]; d->si[w] = psi;
    d->ssq += psq - d->sq[w]; d->sq[w] = psq;
    if (++d->wpos >= d->win) d->wpos = 0;
    d->pmark += d->dmark; d->pspace += d->dspace;
    mp = (int64_t)d->smi * d->smi + (int64_t)d->smq * d->smq;
    sp = (int64_t)d->ssi * d->ssi + (int64_t)d->ssq * d->ssq;
    d->energy = mp + sp; d->mark = mp;
    return mp > sp;
}

int64_t v23dem_energy_of(const v23dem_t *d, int amp)
{
    /* the window's sum of amp * cos^2, scaled as the tick: win * amp * 32767 / 2 / 128 */
    int64_t s = ((int64_t)d->win * amp * 32767) >> 8;
    return s * s;
}

/* ---- one end ---- */
static int receives_fwd(const v23_t *v) { return v->cfg.plan != V23_SEND_FWD; }

void v23_init(v23_t *v, const v23_cfg *cfg)
{
    int i, fb, sends_fwd;
    int32_t rt = cfg->rt > 0 ? cfg->rt : 0;
    v->cfg = *cfg;
    fb = cfg->mode1 ? 600 : 1200;
    sends_fwd = cfg->plan != V23_SEND_BWD;
    if (sends_fwd) v21mod_init(&v->mod, V23H_MARK, cfg->mode1 ? V23H1_SPACE : V23H_SPACE, V23_FS, fb, (int16_t)cfg->amp);
    else v21mod_init(&v->mod, V23L_MARK, V23L_SPACE, V23_FS, 75, (int16_t)cfg->amp);
    if (receives_fwd(v)) {
        v23dem_init(&v->dem, V23H_MARK, cfg->mode1 ? V23H1_SPACE : V23H_SPACE, fb);
        arx_init(&v->uart, V23_FS, fb);
        v->taps = v23h_bpf;
    } else {
        v23dem_init(&v->dem, V23L_MARK, V23L_SPACE, 75);
        arx_init(&v->uart, V23_FS, 75);
        v->taps = v23_bpf;
    }
    for (i = 0; i < 128; i++) v->bpf[i] = 0;
    v->bpos = 0;
    v->th_on = v23dem_energy_of(&v->dem, V23_CD_ON_AMP);
    v->th_off = v23dem_energy_of(&v->dem, V23_CD_OFF_AMP);
    v->floor = 0; v->loudest = 0;
    v->cd_on = v->cd_off = v->cd_drop = 0; v->carrier = 0; v->mark_run = 0; v->lv = 7;
    v->since_char = MS(60000); v->chars = 0;
    v->held = 0; v->t = 0; v->end = V23_END_NONE;
    v->fbit = 1; v->rts = 0;
    /* the clamp and the quiet waits (v23.h) */
    v->clamp = MS(V23_CLAMP_MS) > rt + MS(40) ? MS(V23_CLAMP_MS) : rt + MS(40);
    v->quiet_wait = cfg->answering ? v->clamp + rt + MS(V23_DEFER_MS) : v->clamp;
    v->turn = V23T_QUIET; v->turn_t = 0; v->quiet = 0; v->since_own = v->clamp;
    v->idle = 0; v->turn_wait = 0; v->loss = 0;
    v->tx_bps = sends_fwd ? fb : 75;
    v->rx_bps = receives_fwd(v) ? fb : 75;
    v->connected = 0;
    if (cfg->plan == V23_HALF) { v->state = V23S_DATA; v->connected = cfg->v8 != 0; }
    else v->state = cfg->start == V23_START_LISTEN ? V23S_LISTEN : V23S_MARK;
}

/* a request to send in the hang resumes the turn (v23_tick) */
void v23_rts(v23_t *v, int on) { v->rts = on != 0; }

int v23_turn(const v23_t *v)
{
    if (v->turn != V23T_QUIET) return 1;
    return v->carrier && v->since_own >= v->clamp ? 2 : 0;
}

/* the receive band-pass: keeps our own channel's echo out (asymmetric),
 * and the band outside the channel received */
static int16_t bandpass(v23_t *v, int16_t x)
{
    int32_t acc = 0;
    int k;
    v->bpf[v->bpos] = x;
    for (k = 0; k < V23_BPF_N; k++) acc += (int32_t)v->bpf[(v->bpos - k) & 127] * v->taps[k] >> 4;
    v->bpos = (v->bpos + 1) & 127;
    acc >>= 11;
    return (int16_t)(acc > 32767 ? 32767 : acc < -32768 ? -32768 : acc);
}

static void enter(v23_t *v, int state) { v->state = state; v->t = 0; v->held = 0; }

/* the start, the far carrier held at mark (V23S_LISTEN, V23S_MARK) */
static void start_tick(v23_t *v, int level)
{
    /* an answering end that receives the forward channel needs more than a
     * V.25 calling tone's burst of 1300 Hz (0.5 to 0.7 s) */
    int32_t mark_held = v->cfg.answering && receives_fwd(v) ? MS(V23_CT_GUARD_MS) : MS(V23_MARK_HELD_MS);
    /* at mark (three quarters of the energy and more in the mark
     * correlator: a tone between the two, as V.21's 1650 Hz is, does not
     * count) it counts; at space (the answer tone, 2100 Hz, is mode 2's
     * space) it counts down eight times as fast; gone, from nothing */
    if (!v->carrier) v->held = 0;
    else if (level && v->dem.mark >= v->dem.energy - (v->dem.energy >> 2)) { if (v->held < MS(60000)) v->held++; }
    else v->held = v->held > 8 ? v->held - 8 : 0;
    if (v->state == V23S_LISTEN && v->held >= MS(V23_CARRIER_HELD_MS)) { enter(v, V23S_MARK); return; }
    if (v->state == V23S_MARK && v->held >= mark_held) {
        enter(v, V23S_DATA);
        v->connected = 1;
        arx_init(&v->uart, V23_FS, v->rx_bps);
        return;
    }
}

/* the carrier detector (v23.h) on the line level and the correlators'
 * energy e */
static void detect(v23_t *v, int level, int64_t e, int quiet_here)
{
    int64_t on = v->th_on, off = v->th_off;
    /* 6 dB over the line's own level for on, 3 dB over it for off */
    if (v->floor * 4 > on) on = v->floor * 4;
    if (v->floor * 2 > off) off = v->floor * 2;
    if (e >= on) { if (v->cd_on < MS(60000)) v->cd_on++; v->cd_off = 0; }
    else if (e < off) { if (v->cd_off < MS(60000)) v->cd_off++; v->cd_on = 0; }
    else { v->cd_on = 0; v->cd_off = 0; }
    /* the far carrier's loss (asymmetric data mode): under the off
     * threshold, or 12 dB under the carrier's loudest as last known (noise
     * between the thresholds, or over them, is not the carrier); held
     * between, gone when the energy is back over the on threshold and near
     * that level */
    if (e < off || e * 16 < v->loudest) { if (v->loss < MS(60000)) v->loss++; }
    else if (e >= on) v->loss = 0;
    /* A caller may still hear the end of V.8's JM. During the handoff
     * require at least three quarters of the detected energy at mark
     * for carrier acquisition. A genuine preamble can start at once. */
    if (v->cfg.plan == V23_HALF && v->cfg.v8 && !v->cfg.answering && v->t < MS(V23_JM_GUARD_MS)
        && v->dem.mark < e - (e >> 2)) level = 0;
    if (v->cd_off == 0 && level) { if (v->mark_run < MS(60000)) v->mark_run++; } else v->mark_run = 0;
    if (v->carrier) {
        /* the loudest falls by half in some 1.4 s (a level that drifts is followed) */
        v->loudest = e > v->loudest ? e : v->loudest - (v->loudest >> 14);
        /* (a carrier that brings characters is no hiss: a step down in its
         * level, 8 dB at a mid-call switch, keeps it) */
        if (e * 4 < v->loudest && v->since_char > MS(V23_CHAR_HELD_MS)) { if (v->cd_drop < MS(60000)) v->cd_drop++; }
        else v->cd_drop = 0;
        if (v->cd_off >= MS(V23_CD_OFF_MS) || v->cd_drop >= MS(V23_CD_OFF_MS)) v->carrier = 0;
    } else {
        if (v->cd_on >= MS(V23_CD_ON_MS) && v->mark_run >= MS(V23_CD_MARK_MS)) {
            v->carrier = 1; v->loudest = e; v->cd_drop = 0; v->chars = 0;
        } else if (quiet_here) {
            /* the line's own level while no carrier is believed there:
             * slow to rise (some 512 ms: a far carrier's 20 ms before it is
             * believed moves it little), a little quicker to fall (256 ms) */
            if (e > v->floor) v->floor += (e - v->floor) >> 12;
            else v->floor -= (v->floor - e) >> 11;
        }
    }
}

/* half duplex: our turn (v23.h); 0, or -1 when the turn could not start */
static int turn_tick(v23_t *v)
{
    if (v->turn_t < MS(60000)) v->turn_t++;
    switch (v->turn) {
    case V23T_QUIET:
        if (v->since_own < MS(60000)) v->since_own++;
        /* counted only while there is something to send, and the line has
         * nothing on it over the detector's on threshold for 2 ms */
        v->quiet = v->carrier || v->cd_on >= MS(V23_BUSY_MS) || !v->rts ? 0 : v->quiet + 1;
        /* the wait for a quiet line counts only while no far carrier is
         * believed: the far end's own long turn (a page) is waited out,
         * a line busy with something else that never ends is not */
        if (!v->rts || v->carrier || (v->cfg.listen_first && !v->connected)) v->turn_wait = 0;
        else {
            if (++v->turn_wait > MS(V23_TURN_WAIT_MS)) return -1;
        }
        if (v->rts && (!v->cfg.listen_first || v->connected) && v->quiet >= v->quiet_wait) {
            v->turn = V23T_PREAMBLE; v->turn_t = 0; v->turn_wait = 0;
        }
        break;
    case V23T_PREAMBLE:
        if (v->turn_t >= MS(V23_PREAMBLE_MS)) {
            v->turn_t = 0;
            if (v->rts) {
                /* the first bit starts on this sample */
                v->turn = V23T_SEND; v->mod.baud_acc = 0;
                v->fbit = v->cfg.getbit(v->cfg.user) & 1;
            } else v->turn = V23T_HANG;
        }
        break;
    case V23T_HANG:
        if (v->rts) {
            /* asked again before the carrier went: the turn goes on */
            v->turn = V23T_SEND; v->turn_t = 0; v->mod.baud_acc = 0;
            v->fbit = v->cfg.getbit(v->cfg.user) & 1;
        } else if (v->turn_t >= MS(V23_HANG_MS)) { v->turn = V23T_FADE; v->turn_t = 0; }
        break;
    case V23T_FADE:
        if (v->turn_t >= MS(V23_FADE_MS)) { v->turn = V23T_QUIET; v->turn_t = 0; v->quiet = 0; v->since_own = 0; }
        break;
    default:            /* V23T_SEND: bit by bit, in v23_tick */
        break;
    }
    return 0;
}

static void fail(v23_t *v, int why) { v->end = why; v->state = V23S_FAILED; v->connected = 0; }

int16_t v23_tick(v23_t *v, int16_t rx)
{
    int level, c, i, done, live, half = v->cfg.plan == V23_HALF;
    int16_t out = 0;
    int64_t e;

    if (v->t < MS(60000)) v->t++;
    if (v->state == V23S_FAILED) return 0;

    /* the receiver and its carrier detector; the level a median of three
     * (a lone sample of the wrong level in noise is no start bit) */
    level = v23dem_tick(&v->dem, bandpass(v, rx));
    v->lv = (v->lv << 1 | level) & 7;
    level = (v->lv & 1) + ((v->lv >> 1) & 1) + ((v->lv >> 2) & 1) >= 2;
    e = v->dem.energy;
    /* the line's own level is learnt in half duplex only, quiet and past
     * the clamp (nothing of ours comes back); an asymmetric start hears
     * the answer tone and the far carrier before it is believed */
    detect(v, level, e, half && v->turn == V23T_QUIET && v->since_own >= v->clamp);

    if (v->state != V23S_DATA) {
        start_tick(v, level);
        if (v->state != V23S_DATA && v->t > v->cfg.wait) { fail(v, V23_END_NO_CARRIER); return 0; }
        if (v->state == V23S_MARK || v->state == V23S_DATA) out = v21mod_tick(&v->mod, 1, &done);
        return out;
    }

    if (half) {
        if (turn_tick(v) < 0) { fail(v, V23_END_LOST); return 0; }
        live = v->turn == V23T_QUIET && v->since_own >= v->clamp;
        /* never heard: V23_IDLE_MS from the start of half duplex ends the
         * call, whatever came and went on the line (a calling tone
         * repeated); once heard, a user reading a page may be quiet for as
         * long as he likes */
        if (!v->connected && ++v->idle > MS(V23_IDLE_MS)) { fail(v, V23_END_NO_CARRIER); return 0; }
    } else {
        live = 1;
        /* the far carrier's loss: samples under the off threshold since it
         * was last over the on threshold (a line whose noise sits between
         * the two does not hold the call up) */
        if (v->loss > MS(V23_LOSS_MS)) { fail(v, V23_END_LOST); return 0; }
    }

    /* received characters, handed on as start-stop bits; held at mark
     * under the squelch (and the fading far carrier's last samples) and
     * while clamped */
    c = arx_tick(&v->uart, live && v->carrier && v->cd_off == 0 ? level : 1);
    if (v->since_char < MS(60000)) v->since_char++;
    if (c >= 0) {
        v->since_char = 0;
        /* half duplex without V.8: the far end is heard once one carrier
         * has brought V23_HEARD_CHARS characters (a lone character decoded
         * from noise or speech is not it) */
        if (++v->chars >= V23_HEARD_CHARS) v->connected = 1;
        v->cfg.putbit(v->cfg.user, 0);
        for (i = 0; i < 8; i++) v->cfg.putbit(v->cfg.user, (c >> i) & 1);
        v->cfg.putbit(v->cfg.user, 1);
    }

    if (!half) {
        out = v21mod_tick(&v->mod, v->fbit, &done);
        if (done) v->fbit = v->cfg.getbit(v->cfg.user) & 1;
        return out;
    }
    switch (v->turn) {
    case V23T_QUIET:
        return 0;
    case V23T_SEND:
        out = v21mod_tick(&v->mod, v->fbit, &done);
        if (done) {
            if (v->rts) v->fbit = v->cfg.getbit(v->cfg.user) & 1;
            else { v->turn = V23T_HANG; v->turn_t = 0; v->fbit = 1; }
        }
        return out;
    case V23T_FADE:
        out = v21mod_tick(&v->mod, 1, &done);
        return (int16_t)((int32_t)out * (MS(V23_FADE_MS) - v->turn_t) / MS(V23_FADE_MS));
    default:            /* the preamble, the hang: mark */
        return v21mod_tick(&v->mod, 1, &done);
    }
}
