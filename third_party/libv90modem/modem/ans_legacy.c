/* The answering modem's legacy scheme (modem/ans_scheme.h): V.22bis / V.22
 * and Bell 212A (ANS_V22), V.21 and Bell 103 (ANS_V21), V.32bis / V.32
 * (ANS_V32, and ANS_V32_SIL after a caller's AA), V.23 (ANS_V23). */
#include "ans_scheme.h"
#include "sintab.h"
#include "v21_bpf.h"
#include "bell103_bpf.h"

#define MS(ms) ((int32_t)(ms) * 8)

#define V22_TOTAL_MS     30000   /* give up on V.22bis start-up */
#define V22_LEGACY_MS     8000   /* pre-V.8 caller silent this long: try V.21 */
#ifndef V22_BELL_MS
#define V22_BELL_MS       4000   /* silent this long: the Bell answer tone from then on */
#endif
#define V21_WAIT_MS      20000
/* V.23: the caller has this long to answer our carrier at mark */
#define V23_WAIT_MS      30000
/* V.23 early (ANS_V23_OPT_EARLY): the trial's length before V.21. A V.23
 * terminal answers our mark within 300 to 700 ms (circuit 109 OFF to ON
 * in call establishment, Table 3/V.23), with its own mark that we take
 * after 200 ms of it (modem/v23.h), and a round trip on top: about 1.4 s
 * at worst, the trial twice that. It goes on while a far carrier is
 * being heard */
#define V23_TRY_MS        3000
#define V21_CD_ON_MS       100
#define CD_LOSS_MS         400     /* V.21 and Bell 103 */
#define V22_LOSS_MS        2500    /* V.22, V.22bis: a stall of the bearer is not the end (as V.34's, v34up.c) */
#define V21_CD_AMP         110   /* about -46 dBm0, as in v8ans */
#define BELL103_MARK_BLOCKS 20   /* 200 ms of the caller's 1270 Hz and little else */
#define BELL103_1270 ((uint32_t)(((uint64_t)BELL103_O_MARK << 32) / 8000))
/* A V.21 caller without V.8 answers the answer tone with its mark, 980 Hz
 * on channel No. 1 (V.25 5, V.21 7 a)), and waits for ours. Heard as the
 * Bell 103 mark is: 200 ms in a row of 10 ms blocks with more than half of
 * their power within the tone's 100 Hz bin. Nothing else a caller without
 * V.8 sends in our V.22 wait is that: a V.22 or Bell 212A caller's
 * scrambled ones spread over 900 to 1500 Hz around their 1200 Hz carrier
 * (600 baud), a V.22bis caller's S1 is 900 and 1500 Hz for 100 ms, a
 * Bell 103 caller's mark 1270 Hz; a V.8 caller's CM has no more than ten
 * marks (33 ms) in a row. The band-pass in front passes 980 Hz (-0.1 dB). */
#define V21_MARK_BLOCKS 20
#define V21L_980 ((uint32_t)(((uint64_t)V21L_MARK << 32) / 8000))
#if V21_BPF_N != BELL103_BPF_N
#error "the two receive band-passes share one loop"
#endif

static void bpf_reset(answer_t *a, const int16_t *taps)
{
    for (a->bpos = 0; a->bpos < 128; a->bpos++) a->bpf[a->bpos] = 0;
    a->bpos = 0; a->bpf_taps = taps;
}

void ans_start_v22(answer_t *a)
{
    v22m_init(&a->v22, V22_ANSWERER, !(a->cfg.v8_opts & ANS_V8_OPT_LEGACY) && (a->max_down <= 0 || a->max_down >= 2400) && (a->max_up <= 0 || a->max_up >= 2400), a->cfg.level, a->cfg.getbit, a->cfg.putbit, a->cfg.user);
    bpf_reset(a, bell103_bpf);
    tonedet_init(&a->bell, BELL103_1270);
    if (a->cfg.v23_opts & ANS_V23_OPT_EARLY) tonedet_init(&a->u.backward, 0);
    tonedet_init(&a->v21mark, V21L_980);
    v21mod_init(&a->fmod, BELL103_A_MARK, BELL103_A_SPACE, 8000, 300, ans_msg_amp(a));
    a->via_bell = 0;
    ans_enter(a, ANS_V22); a->t = 0;
    ans_step(a, ANS_MOD_V22BIS);
}

/* 300 bit/s FSK: V.21 (we send the high channel) or, bell = 1, Bell 103
 * (we send 2225 / 2025 Hz and listen on 1270 / 1070 Hz) */
static void start_fsk(answer_t *a, int bell)
{
    /* peak amplitude of a sine with the configured RMS */
    v21mod_init(&a->fmod, bell ? BELL103_A_MARK : V21H_MARK, bell ? BELL103_A_SPACE : V21H_SPACE, 8000, 300, ans_msg_amp(a));
    v21demod_init(&a->fdem, bell ? BELL103_O_MARK : V21L_MARK, bell ? BELL103_O_SPACE : V21L_SPACE, 8000, 300);
    arx_init(&a->uart, 8000, 300);
    a->cd_thresh = v21demod_energy_of(&a->fdem, V21_CD_AMP);
    a->fbit = 1; a->cd_run = 0; a->fsk_mod = bell ? ANS_MOD_BELL103 : ANS_MOD_V21;
    bpf_reset(a, bell ? bell103_bpf : v21_bpf);
    tonedet_init(&a->bell, BELL103_1270);
    if (a->cfg.v23_opts & ANS_V23_OPT_EARLY) tonedet_init(&a->u.backward, 0);
    ans_enter(a, ANS_V21); a->t = 0;
    a->v23_try = 0;
    ans_step(a, bell ? ANS_MOD_BELL103 : ANS_MOD_V21);
}

void ans_start_v21(answer_t *a) { start_fsk(a, 0); }

/* V.23 (modem/v23, in u.v23): half from V.8's V.23 half-duplex mode, or
 * from ANS_V23_OPT_HALF without V.8. By default we send the forward
 * channel (a videotex service) and receive the backward one; with
 * ANS_V23_OPT_REV the other way round. Our carrier comes up at mark at
 * once (after our answer tone, or JM and the caller's CJ), and the caller
 * has V23_WAIT_MS to answer it at mark. */
void ans_start_v23(answer_t *a, int half, int listen_first)
{
    v23_cfg c;
    c.plan = half ? V23_HALF : (a->cfg.v23_opts & ANS_V23_OPT_REV) ? V23_SEND_BWD : V23_SEND_FWD;
    c.start = V23_START_MARK;
    c.answering = 1;
    c.mode1 = (a->cfg.v23_opts & ANS_V23_OPT_600) != 0;
    c.v8 = a->used_v8;
    c.listen_first = listen_first;
    c.amp = ans_msg_amp(a);
    c.wait = MS(V23_WAIT_MS);
    /* the line's round trip, where the host gave one (echo_delay) */
    c.rt = a->echo_delay > 0 ? a->echo_delay : 0;
    c.getbit = a->cfg.getbit; c.putbit = a->cfg.putbit; c.user = a->cfg.user;
    v23_init(&a->u.v23, &c);
    a->fsk_mod = ANS_MOD_V23;
    ans_enter(a, ANS_V23); a->t = 0;
    a->v23_try = 0;
    ans_step(a, ANS_MOD_V23);
}

/* V.23 early (V90M_OPT_V23_EARLY, ANS_V23_OPT_EARLY). Without it a V.23
 * terminal, silent until it hears our forward channel's mark (1300 Hz),
 * is answered last: after V.22bis's wait (and Bell 212A's tone in it), and
 * with V.21 offered after V.21's 20 s too, some 33 s past our answer tone.
 * With it, where V.22bis's wait gives way (V22_LEGACY_MS, 8 s: the V.22bis,
 * V.22 and Bell 212A callers have answered by then, or V.21 would not
 * follow), our mark goes out first:
 *   V.21 offered: a trial of V23_TRY_MS, then V.21 as before (and V.23's
 *   last place after it, for a terminal that missed the trial). A V.21
 *   caller that answered the answer tone with its mark (V.25 5, V.21 7 a))
 *   was heard in V.22bis's wait; one that waits for our channel 2 mark
 *   loses nothing but those 3 s. Its mark, 980 Hz, and a Bell 103 caller's
 *   1070 / 1270 Hz are far from what the trial listens for (390 / 450 Hz,
 *   the backward channel), so neither is taken for V.23. A V.21 receiver
 *   may take our 1300 Hz for its 1650 Hz mark (ours does: modem/orig.c
 *   tick_legacy) and answer with its own: the trial listens for 980 Hz
 *   as V.22bis's wait does and gives way to V.21 at once. Bell 103's
 *   1270 Hz is not listened for in the trial (our own 1300 Hz in its echo
 *   is too near): a Bell 103 caller has answered 4 s of 2225 Hz before
 *   the trial or is heard in V.21's wait after it, as before.
 *   V.21 not offered: V.23 at 8 s in place of 30 s, with its whole wait,
 *   but only without Bell 103 on offer, whose caller is listened for in
 *   V.22bis's wait until 30 s and would not be heard in V.23.
 * Half duplex (our turn only after the caller's) and the other way round
 * (ANS_V23_OPT_REV: we send 390 Hz and listen on the forward channel,
 * which a V.21 or Bell 103 caller's mark could be taken for) keep V.23
 * last. Calls without the option: as before, sample for sample. */
static int v23_early(const answer_t *a)
{
    return (a->cfg.v23_opts & ANS_V23_OPT_EARLY) && (a->cfg.modes & V8_MOD_V23)
           && !(a->cfg.v23_opts & (ANS_V23_OPT_HALF | ANS_V23_OPT_REV));
}

static void start_v23_try(answer_t *a)
{
    ans_start_v23(a, 0, 1);
    a->v23_try = 1;
    tonedet_init(&a->v21mark, V21L_980);
}
/* V.8 selected V.32 (item 3 covers V.32bis), or a caller without V.8 sent
 * AA: AC goes out now; the 75 ms of silence are behind us either way.
 * V.32bis has one rate for both directions: the lower ceiling counts. */
void ans_start_v32(answer_t *a)
{
    static const int rate[V32_NRATES] = { 4800, 7200, 9600, 12000, 14400, 16800, 19200 };
    v32_cfg c;
    int cap = a->max_down, i, top = (a->cfg.v8_opts & ANS_V8_OPT_V32TERBO) ? V32_NRATES : V32_NRATES_BIS;   /* V.32terbo's rates only when offered */
    if (a->max_up > 0 && (cap <= 0 || a->max_up < cap)) cap = a->max_up;
    c.level = a->cfg.level;
    c.rates = V32_R4800;
    for (i = 1; i < top; i++) if (cap <= 0 || rate[i] <= cap) c.rates |= 1u << i;
    c.getbit = a->cfg.getbit; c.putbit = a->cfg.putbit; c.user = a->cfg.user;
    c.echo_delay = a->echo_delay < 0 ? 0 : a->echo_delay;
    c.no_auto_retrain = 0;
    v32_init(&a->u.v32, &c);
    if (a->cfg.v8_opts & ANS_V8_OPT_LEGACY) v32_set_v32(&a->u.v32);
    if (a->cfg.v8_opts & ANS_V8_OPT_V32_NR) v32_set_uncoded(&a->u.v32);
    if (a->cfg.v8_opts & ANS_V8_OPT_V32_SLIP) v32_set_slip_repair(&a->u.v32, 1);
    ans_enter(a, ANS_V32); a->t = 0;
}

/* Keep the echo of our own channel (1650 / 1850 Hz, or 2025 / 2225 Hz in
 * Bell 103) out of the receiver: its correlators alone reject it by less
 * than 20 dB, which an ordinary hybrid (and nobody calling) turned into a
 * carrier indication. */
static int16_t v21_bandpass(answer_t *a, int16_t x)
{
    int32_t acc = 0;
    int k;
    a->bpf[a->bpos] = x;
    for (k = 0; k < V21_BPF_N; k++) acc += (int32_t)a->bpf[(a->bpos - k) & 127] * a->bpf_taps[k] >> 4;
    a->bpos = (a->bpos + 1) & 127;
    acc >>= 11;
    return (int16_t)(acc > 32767 ? 32767 : acc < -32768 ? -32768 : acc);
}

/* Some terminals send their 75 bit/s mark first. Two 100 ms windows
 * resolve 390 Hz from a 400 Hz progress tone (a whole turn apart), unlike
 * the 10 ms detector for the 300 bit/s callers. Require over one third of
 * the input power at mark in each, allowing an echo as loud as the mark.
 * No new storage: the other engines are idle during the legacy wait. */
static int backward_mark(answer_t *a, int16_t x)
{
    tonedet_t *t = &a->u.backward;
    uint32_t i;
    int64_t m;
    if (a->used_v8 || !v23_early(a)) return 0;
    i = t->ph >> 22;
    t->ph += (uint32_t)(((uint64_t)V23L_MARK << 32) / 8000);
    t->re += (x * sintab[(i + SIN_N / 4) & SIN_MASK]) >> 15;
    t->im += (x * sintab[i]) >> 15;
    t->pw += (int32_t)x * x;
    if (++t->n < MS(100)) return 0;
    m = (int64_t)t->re * t->re + (int64_t)t->im * t->im;
    if (t->pw > MS(100) * V21_CD_AMP * V21_CD_AMP / 2 && m * 6 > MS(100) * t->pw)
        t->blocks++;
    else t->blocks = 0;
    t->re = t->im = t->n = 0; t->pw = 0;
    if (t->blocks < 2) return 0;
    if (a->cfg.modes & V8_MOD_V21) start_v23_try(a);
    else ans_start_v23(a, 0, 1);
    return 1;
}

static int16_t tick_v21(answer_t *a, int16_t rx)
{
    int level, c, done, i;
    int16_t out;

    int16_t x = v21_bandpass(a, rx);
    if (!a->connected && a->fsk_mod == ANS_MOD_V21 && backward_mark(a, rx)) return 0;

    /* waiting for a caller without V.8 in V.21: one that sends 1270 Hz is a
     * Bell 103 modem (a V.21 caller's mark is 980 Hz). Decided in 60 ms,
     * before the V.21 receiver's 100 ms take the tone for its carrier. */
    if (!a->connected && !a->used_v8 && a->fsk_mod == ANS_MOD_V21 && (a->cfg.modes & ANS_MODE_BELL103)
        && tonedet_tick(&a->bell, x)) { start_fsk(a, 1); return 0; }
    level = v21demod_tick(&a->fdem, x);
    if (a->fdem.energy < a->cd_thresh) {
        level = 1;
        if (a->cd_run > 0) a->cd_run = 0;
        if (a->connected && --a->cd_run < -MS(CD_LOSS_MS)) { ans_fail(a, ANS_END_LOST); return 0; }
    } else {
        if (a->cd_run < 0) a->cd_run = 0;
        if (a->cd_run < MS(V21_CD_ON_MS)) a->cd_run++;
        else if (!a->connected) { a->connected = 1; a->modulation = a->fsk_mod; a->bitrate = 300; }
    }
    c = arx_tick(&a->uart, level);
    if (c >= 0 && a->connected) {            /* hand the character on as start-stop bits */
        a->cfg.putbit(a->cfg.user, 0);
        for (i = 0; i < 8; i++) a->cfg.putbit(a->cfg.user, (c >> i) & 1);
        a->cfg.putbit(a->cfg.user, 1);
    }
    out = v21mod_tick(&a->fmod, a->fbit, &done);
    if (done) a->fbit = a->connected ? (a->cfg.getbit(a->cfg.user) & 1) : 1;
    /* V.23 offered too, to a caller without V.8: once V.21's whole wait has
     * gone by with no V.21 caller, V.23 (a terminal that is silent until it
     * hears our forward channel); half duplex listens first */
    if (!a->connected && a->t > MS(V21_WAIT_MS) && !a->used_v8 && a->fsk_mod == ANS_MOD_V21
        && (a->cfg.modes & ANS_V23_MODES)) {
        ans_start_v23(a, (a->cfg.v23_opts & ANS_V23_OPT_HALF) != 0, 1);
        return out;
    }
    if (!a->connected && a->t > MS(V21_WAIT_MS)) ans_fail(a, ANS_END_FAILED);
    return out;
}

int answer_bell_tone(const answer_t *a)
{
    return !a->connected && !a->used_v8 && (a->cfg.modes & ANS_MODE_BELL212A)
           && a->v22.state == V22S_WAIT
           && ((a->cfg.v8_opts & ANS_V8_OPT_LEGACY) || a->step == ANS_MOD_BELL212A
               || (a->t > MS(V22_BELL_MS) && !a->v22.rx.carrier));
}

int answer_v21_mark(const answer_t *a) { return a->v21mark.blocks >= V21_MARK_BLOCKS; }

static int16_t tick_v23(answer_t *a, int16_t rx)
{
    v23_t *v = &a->u.v23;
    int16_t out = v23_tick(v, rx);
    if (a->v23_try && !v->connected) {
        /* V.23 early's trial (v23_early): a V.21 caller that took our mark
         * for its own has answered with its 980 Hz; else V23_TRY_MS with
         * no far carrier. V.21 either way */
        (void)tonedet_tick(&a->v21mark, v21_bandpass(a, rx));
        if (a->v21mark.blocks >= V21_MARK_BLOCKS || (a->t > MS(V23_TRY_MS) && !v->carrier)) {
            ans_start_v21(a);
            return out;
        }
    }
    if (v->state == V23S_FAILED) { ans_fail(a, v->end == V23_END_LOST ? ANS_END_LOST : ANS_END_FAILED); return 0; }
    if (v->connected && !a->connected) {
        a->connected = 1; a->modulation = ANS_MOD_V23;
        a->bitrate = v->tx_bps; a->rx_bitrate = v->rx_bps;
    }
    return out;
}

static int16_t tick_v22(answer_t *a, int16_t rx)
{
    int16_t tx;
    if (!a->connected && a->v22.state == V22S_WAIT && backward_mark(a, rx)) return 0;
    /* A Bell 103 caller takes our unscrambled ones (2250 Hz is in them)
     * or the answer tone before them for its carrier and replies with a
     * steady 1270 Hz. Listened for behind the band-pass that keeps our
     * own signal out: its echo may be the louder of the two. A V.22
     * caller's scrambled signal is spread over the band and a V.22bis
     * caller's S1 is 900 and 1500 Hz: neither is one tone at 1270 Hz.
     * A V.21 caller's mark, 980 Hz, is heard the same way behind the
     * same band-pass, and we answer it in V.21 (V.8 8.2.2: no CM, then
     * "other appropriate Recommendation"; V.21 7 a): our mark, 1650 Hz
     * on channel No. 2). Before, it held V.22's carrier detect on and
     * the fall-back to V.21 on silence never came. */
    if (!a->connected && !a->used_v8 && (a->cfg.modes & (ANS_MODE_BELL103 | V8_MOD_V21)) && a->v22.state == V22S_WAIT) {
        int16_t x = v21_bandpass(a, rx);
        if (a->cfg.modes & ANS_MODE_BELL103) {
            (void)tonedet_tick(&a->bell, x);
            if (a->bell.blocks >= BELL103_MARK_BLOCKS) { start_fsk(a, 1); return 0; }
        }
        if (a->cfg.modes & V8_MOD_V21) {
            (void)tonedet_tick(&a->v21mark, x);
            if (a->v21mark.blocks >= V21_MARK_BLOCKS) { ans_start_v21(a); return 0; }
        }
    }
    {
        /* Nobody has answered our unscrambled ones: a Bell 212A (or a
         * Bell 103) caller may be waiting for 2225 Hz and nothing else.
         * It gets that in place of the ones while the V.22bis modem
         * goes on listening; what a 212A caller then sends is what a
         * V.22 caller sends, and the start-up continues from there. */
        int tone = answer_bell_tone(a);
        tx = v22m_tick(&a->v22, rx);
        if (tone) {
            int done;
            if (a->v22.state == V22S_WAIT) {
                tx = v21mod_tick(&a->fmod, 1, &done);
                if (a->step == ANS_MOD_V22BIS) ans_step_at(a, ANS_MOD_BELL212A, a->ev.now);   /* the tone's first sample */
            } else a->via_bell = 1;
        }
    }
    if (!a->connected) {
        if (a->v22.tx_ready && a->v22.rx_ready) {
            a->connected = 1; a->bitrate = a->v22.bitrate;
            a->modulation = a->bitrate == 2400 ? ANS_MOD_V22BIS : a->via_bell ? ANS_MOD_BELL212A : ANS_MOD_V22;
            a->cd_run = 0;
            if (ans_hst_xid(a)) ans_hst_xid_open(a);      /* HST through the XID may follow */
        } else if (!a->used_v8 && (a->cfg.modes & V8_MOD_V21) && a->v22.state == V22S_WAIT
                   && !a->v22.rx.carrier && a->t > MS(V22_LEGACY_MS)) {
            if (v23_early(a)) start_v23_try(a);                /* V.23 early: a trial, then V.21 */
            else ans_start_v21(a);
        } else if (!a->used_v8 && !(a->cfg.modes & V8_MOD_V21) && (a->cfg.modes & ANS_V23_MODES) && a->v22.state == V22S_WAIT
                   && !a->v22.rx.carrier && a->t > MS(v23_early(a) && !(a->cfg.modes & ANS_MODE_BELL103) ? V22_LEGACY_MS : V22_TOTAL_MS)) {
            /* V.23 offered, V.21 not: V.23 where the call would end, once
             * V.22's whole wait has gone by (and Bell 212A's tone in it),
             * or with V.23 early and no Bell 103 where V.21 would begin;
             * half duplex listens first */
            ans_start_v23(a, (a->cfg.v23_opts & ANS_V23_OPT_HALF) != 0, 1);
        } else if (a->t > MS(V22_TOTAL_MS) || a->v22.state == V22S_FAILED) {
            ans_fail(a, ANS_END_FAILED);
        }
    } else {
        /* HST through the XID: our set offered, nothing decided: a carrier
         * lost is the caller switching (its DM lost), not a loss */
        hst_link_t *k = &a->u.hst.link;
        int xid = ans_hst_xid(a), xopen = xid && k->xid_offered && !k->xid_commit && !k->xid_declined;
        if (a->v22.state == V22S_FAILED) ans_fail(a, ANS_END_LOST);   /* a retrain (V.22bis 6.4) that never completed */
        else if (a->v22.rx.carrier) a->cd_run = 0;
        else if (xopen) { if (++a->cd_run >= MS(HST_XID_CD_MS)) k->xid_cd = 1; }
        else if (++a->cd_run > MS(V22_LOSS_MS)) ans_fail(a, ANS_END_LOST);
        if (xid && a->phase == ANS_V22 && k->xid_commit) ans_start_hst_xid(a);
    }
    return tx;
}

static int16_t tick_v32(answer_t *a, int16_t rx)
{
    int16_t tx = v32_tick(&a->u.v32, rx);
    if (a->u.v32.state == V32S_FAILED) { ans_fail(a, ans_lost_or(a, ANS_END_FAILED)); return 0; }   /* carrier loss included */
    if (a->u.v32.connected) {
        a->connected = 1; a->modulation = ANS_MOD_V32BIS;
        a->bitrate = a->rx_bitrate = a->u.v32.bitrate;    /* may change at a retrain */
    }
    a->retraining = a->u.v32.retraining;
    while (a->retrains < a->u.v32.retrains) { a->retrains++; callev_retrain(&a->ev, a->u.v32.rt_why); }
    a->retrains = a->u.v32.retrains;
    return tx;
}

static int16_t tick(answer_t *a, int16_t rx)
{
    switch (a->phase) {
    case ANS_V22: return tick_v22(a, rx);
    case ANS_V21: return tick_v21(a, rx);
    case ANS_V23: return tick_v23(a, rx);
    case ANS_V32_SIL:
        if (a->t >= MS(75)) ans_start_v32(a);
        return 0;
    default: return tick_v32(a, rx);         /* ANS_V32 */
    }
}

static int retrain(answer_t *a) { return a->phase == ANS_V32 ? v32_retrain(&a->u.v32) : -1; }

/* V.32bis: a rate renegotiation (8) stops the data in data mode: from our
 * transmitter's preamble (106 OFF) or the far one's (104 clamped) until both
 * move again (the others: whenever connected and not retraining) */
static int moving(const answer_t *a) { return a->phase != ANS_V32 || (a->u.v32.tx_ready && a->u.v32.rx_ready); }

static int snr_den(const answer_t *a, int64_t *num, int64_t *den)
{
    if (a->modulation != ANS_MOD_V22 && a->modulation != ANS_MOD_V22BIS) return -1;
    /* 4096 = one unit squared; the points (1 and 3 units on each axis)
     * have a mean power of 10, and the four of 1200 bit/s have just that */
    *num = 10 * 4096; *den = a->v22.rx.mse;
    return 0;
}

static int renegotiate(answer_t *a) { return a->phase == ANS_V32 ? v32_renegotiate(&a->u.v32, V32_NRATES - 1) : -1; }
/* the caller's preamble heard, else ours (v32_t.rn_why) */
static int reneg_cev(const answer_t *a)
{
    if (a->phase != ANS_V32) return CEV_OF(WHY_OURS);
    return a->u.v32.rn_why == V32_WHY_FAR ? CEV_FAR : CEV_OF(a->u.v32.rn_why);
}
const ans_scheme_t ans_legacy = { tick, NULL, retrain, moving, snr_den, NULL, NULL, renegotiate, reneg_cev, 0 };
