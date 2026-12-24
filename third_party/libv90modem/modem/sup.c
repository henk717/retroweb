/* The link supervisor's measurements. See sup.h. */
#include <string.h>
#include "sup.h"
#include "probe.h"
#include "callev.h"
#include "sup92.h"

static int16_t db16(int v) { return (int16_t)(v < -32767 ? -32767 : v > 32767 ? 32767 : v); }
/* probe_log2q8_32 of a positive power, halved to fit 32 bits (shift: how
 * often, so that its ratios to others keep their dB); 0 or below: as 1 */
static int32_t lg32(int64_t v, int *shift)
{
    int k = 0;
    if (v < 1) v = 1;
    while (v > 0x7FFFFFFF) { v >>= 1; k++; }
    if (shift) *shift = k;
    return probe_log2q8_32((uint32_t)v);
}
/* v34up_rate_n's rule in 32 bits: the same result (floor((x / 10) / 2400)
 * is x / 24000, C's truncation included) */
static int rate_n32(int snr_db10, int sym_rate)
{
    return sym_rate * ((snr_db10 - V34UP_SNR0_DB10) * 10 / 30) / 24000;
}
static uint16_t ms16(int64_t ms) { return (uint16_t)(ms < 0 ? 0 : ms >= SUP_NONE_MS ? SUP_NONE_MS - 1 : ms); }

void sup_raw_clear(sup_meas_t *m)
{
    m->ms = 0; m->phase = m->rungs = 0; m->evid = 0;
    m->snr_db10 = m->avg_db10 = m->margin_db10 = m->fit_bps100 = SUP_NA;
    m->step_db10 = m->best_db10 = m->level_db10 = SUP_NA;
    m->below_best_s = m->run = 0;
    m->since_hole_ms = m->hole_ms = SUP_NONE_MS;
    m->echo_move = 0; m->tx_bps = m->rx_bps = 0;
}

void sup_init(sup_t *s)
{
    memset(s, 0, sizeof *s);
    sup_raw_clear(&s->m);
    s->gap_age = s->slip_age = SUP_AGE_NONE;
}

#define LG_65536 (16 << 8)                      /* probe_log2q8_32(65536) */
#define LG_REF2  (25 << 8)                      /* ... of 2 QRX_REF^2 */
typedef char sup_check_ref[2 * QRX_REF * QRX_REF == 1 << 25 ? 1 : -1];

void sup_from_v34up(sup_meas_t *m, const v34up_t *u, int sym_rate)
{
    int32_t lmean = lg32(v34up_mse_mean(u), NULL), lz;
    int avg = probe_db10_q8(LG_65536 - lmean), n, k;
    m->snr_db10 = db16(probe_db10_q8(LG_65536 - lg32(u->rx.mse, NULL)));
    m->avg_db10 = db16(avg);
    if (u->mse_limit > 0) m->margin_db10 = db16(probe_db10_q8(lg32(u->mse_limit, NULL) - lmean));
    n = sym_rate > 0 ? rate_n32(avg - SUP_MARGIN_DB10, sym_rate) : 0;
    m->fit_bps100 = (int16_t)(n > 0 ? n * 24 : 0);
    lz = lg32(u->zpw, &k);
    m->level_db10 = db16(probe_db10_q8(lz + (k << 8) - LG_REF2));
    m->run = (uint16_t)(u->run > 0xFFFF ? 0xFFFF : u->run < 0 ? 0 : u->run);
    /* a hole now (sup_tick runs since_hole_ms on from it): the only
     * division by the symbol rate, once a hole */
    if (sym_rate > 0 && (int64_t)u->since_hole * 100 < sym_rate) {
        m->since_hole_ms = 0;
        m->hole_ms = ms16((int64_t)u->hole_len * 1000 / sym_rate);
    }
    if (u->mse_limit > 0 && (int64_t)u->rx.mse > 16 * (int64_t)u->mse_limit) m->evid |= SUP_EV_COLLAPSE;
    if (u->rx.mse > V34UP_DEAD_MSE) m->evid |= SUP_EV_DEAD;
    if (u->zpw < (int64_t)QRX_REF * QRX_REF / 8) m->evid |= SUP_EV_LOST;
    if (u->rx_ready && v34_rx_frames_suspect(&u->vrx)) m->evid |= SUP_EV_FRAMES;
}

void sup_from_v32(sup_meas_t *m, const v32_t *v)
{
    int32_t avg = v->mse_avg > 0 ? v->mse_avg : v->rx.mse;     /* (0: v32's average taken afresh) */
    if (v->rate < 0) return;
    m->snr_db10 = db16(v32_snr_db10(v, v->rx.mse));
    m->avg_db10 = db16(v32_snr_db10(v, avg));
    m->margin_db10 = db16(v32_margin_db10(v, avg));
    if (v32_margin_db10(v, v->rx.mse) <= -120) m->evid |= SUP_EV_COLLAPSE;
}

void sup_from_v90a(sup_meas_t *m, const v90a_t *a)
{
    uint64_t e = 0, d = 0, p = (uint64_t)a->rx.pq;
    int s, ke, kd;
    int32_t le, ld;
    m->snr_db10 = db16(v90a_snr_db10(a));
    for (s = 0; s < 6; s++) { e += v90arx_mse_slot(&a->rx, s); d += a->dsn[s]; }
    if (!d) return;
    /* (its watch: degraded at twice the noise CP was designed for, collapsed
     * at 16 times; halved first, to fit an int64) */
    le = lg32((int64_t)(e >> 1), &ke); ld = lg32((int64_t)(d >> 1), &kd);
    m->margin_db10 = db16(probe_db10_q8(ld + (kd << 8) + (1 << 8) - le - (ke << 8)));
    if (e > 16 * d) m->evid |= SUP_EV_COLLAPSE;
    if (a->mse_ref && (p > 2 * a->mse_ref || 2 * p < a->mse_ref)) m->evid |= SUP_EV_LEVEL;
}

/* (0.9.0, the V.92 stage) in data mode, once data mode has measured the
 * noise: the margin is the noise the rate was designed for over that
 * (sup92.h), each SUP92_NOISE_FLOOR at least; collapsed when the decisions
 * are off their points enough for a drop (on_win's bits 27:31: v92d_t),
 * lost while the carrier watch hears no caller */
void sup_from_v92d(sup_meas_t *m, const v92d_t *p)
{
    uint32_t dn, ref;
    int kd, kr;
    int32_t ld, lr;
    if (p->state != V92D_DATA || !p->rx_ready || !(dn = v92d__dn_noise(p))) return;
    ref = p->dsn.cfg.noise;
    if (dn < SUP92_NOISE_FLOOR) dn = SUP92_NOISE_FLOOR;
    if (ref < SUP92_NOISE_FLOOR) ref = SUP92_NOISE_FLOOR;
    ld = lg32(dn, &kd); lr = lg32(ref, &kr);
    m->margin_db10 = db16(probe_db10_q8(lr + (kr << 8) - ld - (kd << 8)));
    if ((int)(p->on_win >> 27) >= SUP92_ON_BAD) m->evid |= SUP_EV_COLLAPSE;
    if (p->cd_quiet) m->evid |= SUP_EV_LOST;
}

/* ---- stage 2 (#25): the policy, in shadow (sup.h) ----
 * The rungs by their SUP_RUNG_* bit index; a note's action is the index + 1 */
#define RG_COAST   0
#define RG_REPAIR  1
#define RG_RENEG   2
#define RG_DOWN    3
#define RG_RETRAIN 4
#define RG_UP      5
#define RG_GIVE_UP 6
#define RG_NONE    7        /* none the pump has: a decision not to act */
typedef char sup_check_rungs[(SUP_RUNG_COAST == 1u << RG_COAST && SUP_RUNG_REPAIR == 1u << RG_REPAIR
                              && SUP_RUNG_RENEG_SAME == 1u << RG_RENEG && SUP_RUNG_RATE_DOWN == 1u << RG_DOWN
                              && SUP_RUNG_RETRAIN == 1u << RG_RETRAIN && SUP_RUNG_RATE_UP == 1u << RG_UP
                              && SUP_RUNG_GIVE_UP == 1u << RG_GIVE_UP && SUPA_COAST == RG_COAST + 1
                              && SUPA_REPAIR == RG_REPAIR + 1 && SUPA_RENEG_SAME == RG_RENEG + 1
                              && SUPA_RATE_DOWN == RG_DOWN + 1 && SUPA_RETRAIN == RG_RETRAIN + 1
                              && SUPA_RATE_UP == RG_UP + 1 && SUPA_GIVE_UP == RG_GIVE_UP + 1
                              && SUPR_SUP_NOISE - SUPR_SUP_DEAD == SUPC_NOISE - SUPC_DEAD
                              && SUPR_SUP_ROOM - SUPR_SUP_DEAD == SUPC_ROOM - SUPC_DEAD) ? 1 : -1];
#define MS8(ms) ((uint32_t)(ms) * 8u)  /* ms in samples */

/* each trouble cause (SUPC_DEAD .. SUPC_NOISE): its first rung, the
 * v90m_cause its records carry, and how its retrains are judged. A cause
 * the evidence does not name starts at coast, and a step (whose cause, echo
 * or noise, the echo search would tell) at a renegotiation at the same
 * rates: never at a rate drop, because a slip read as a bad line is what
 * 0.8.0 had to fix (#23). The pump's missing rungs are passed over upward */
#define CF_HELD  1u         /* its retrains held off (SUP_HOLD_*): the rung under instead */
#define CF_FINAL 2u         /* a retrain for it that did not hold: give up at once */
static const struct { uint8_t first, cev, flags; } cause_tab[SUPC_ROOM - 1] = {
    { RG_RETRAIN, CEV_OF(WHY_RX_LOST),   CF_FINAL },    /* DEAD */
    { RG_RETRAIN, CEV_OF(WHY_RX_LOST),   CF_FINAL },    /* LOST */
    { RG_REPAIR,  CEV_FRAMES,            CF_HELD },     /* SLIP: in place (stage 3), else afresh */
    { RG_COAST,   CEV_OF(WHY_RX_LOST),   CF_HELD },     /* HOLE: ride it out */
    { RG_RENEG,   CEV_OF(WHY_RX_ERRORS), CF_HELD },     /* STEP */
    { RG_RETRAIN, CEV_OF(WHY_RX_ERRORS), CF_HELD },     /* LONG (b0118df: retrain) */
    { RG_COAST,   CEV_OF(WHY_RX_ERRORS), CF_HELD },     /* UNKNOWN */
    { RG_DOWN,    CEV_OF(WHY_RX_ERRORS), CF_HELD },     /* NOISE */
};

/* the trouble the line shows now, by the first cause in order; SUPC_NONE
 * none. The rate failing: the margin under 0, or a collapse. (The echo
 * search's and the transmit slip's evidence are not read: sup.h's deferred
 * hook, #25) */
static int sup_cause(const sup_meas_t *m)
{
    unsigned e = m->evid;
    int failing = (m->margin_db10 != SUP_NA && m->margin_db10 < 0) || (e & SUP_EV_COLLAPSE);
    if (e & SUP_EV_DEAD) return SUPC_DEAD;
    if (e & SUP_EV_LOST) return SUPC_LOST;
    if ((e & SUP_EV_FRAMES) || (failing && (e & SUP_EV_HOST_SLIP))) return SUPC_SLIP;
    if (!failing) return SUPC_NONE;
    if (e & (SUP_EV_HOLE | SUP_EV_HOST_GAP)) return SUPC_HOLE;
    if (e & SUP_EV_STEP) return SUPC_STEP;
    if (m->below_best_s >= SUP_LONG_S) return SUPC_LONG;
    if (e & SUP_EV_COLLAPSE) return SUPC_UNKNOWN;
    return SUPC_NOISE;
}

/* the first rung at or above r on the trouble ladder (rate up is not on
 * it) that the pump has; RG_NONE none */
static int rung_from(int r, unsigned rungs)
{
    for (; r <= RG_GIVE_UP; r++) if (r != RG_UP && (rungs >> r & 1u)) return r;
    return RG_NONE;
}
/* a retrain held off: the highest rung under it the pump has, down to the
 * cause's first; RG_NONE none */
static int rung_under_retrain(int first, unsigned rungs)
{
    int r;
    for (r = RG_DOWN; r >= first; r--) if (rungs >> r & 1u) return r;
    return RG_NONE;
}
static uint16_t add16(uint16_t a, uint32_t n) { return (uint16_t)(a + n >= 0xFFFFu ? 0xFFFFu : a + n); }
/* SUP_HOLD_MIN_S (or SUP_UP_HOLD_S) doubled dbl times, s */
static uint16_t hold_s(unsigned base, unsigned dbl) { return (uint16_t)(base << dbl); }
typedef char sup_check_hold[SUP_HOLD_MAX_S <= 0x7FFFu && SUP_UP_HOLD_S << SUP_HOLD_DOUBLINGS <= 0x7FFFu
                            && SUP_FORGET_S > SUP_REPEAT_S && SUP_FORGET_S > SUP_HOLD_MAX_S
                            && SUP_FORGET_S > (SUP_UP_HOLD_S << SUP_HOLD_DOUBLINGS)
                            && MS8(SUP_SETTLE_MS) < 0xFFFFu && MS8(SUP_CLEAR_MS) < 0xFFFFu ? 1 : -1];

/* a decision for trouble cause c; again: within the episode c was last
 * decided in (SUP_SETTLE_MS on, data mode unbroken) */
static void sup_decide(sup_t *s, int c, int again)
{
    sup_pol_t *p = &s->pol;
    sup_mem_t *k = &p->c[c - 1];
    const sup_meas_t *m = &s->m;
    int first = cause_tab[c - 1].first, flags = cause_tab[c - 1].flags, want, r, to = 0;
    unsigned since = (uint16_t)(p->sec - k->at);
    /* a rate raise shortly before: it did not hold */
    if ((p->up_flags & (SUP_M_SEEN | SUP_M_RT)) == SUP_M_SEEN && (uint16_t)(p->sec - p->up_at) < SUP_JUDGE_S) {
        p->up_flags |= SUP_M_RT;
        if (p->up_dbl < SUP_HOLD_DOUBLINGS) p->up_dbl++;
    }
    if ((k->flags & SUP_M_SEEN) && (again || since < SUP_JUDGE_S)) {
        /* the last for this cause did not hold: a rung up. A retrain that
         * did not hold doubles its hold-off, and one that fails with the
         * hold-off at 16 min already gives up */
        int spent = k->dbl >= SUP_HOLD_DOUBLINGS;
        if ((k->flags & SUP_M_RT) && k->rt_at == k->at && k->rung == RG_RETRAIN && !spent) k->dbl++;
        if (k->rung < RG_RETRAIN) want = k->rung + 1;
        else want = (flags & CF_FINAL) || spent ? RG_GIVE_UP : RG_RETRAIN;
    } else if ((k->flags & SUP_M_SEEN) && since < SUP_REPEAT_S) want = k->rung;
    else { want = first; k->dbl = 0; }
    r = rung_from(want, m->rungs);
    if (r == RG_RETRAIN && (flags & CF_HELD) && (k->flags & SUP_M_RT)
        && (uint16_t)(p->sec - k->rt_at) < hold_s(SUP_HOLD_MIN_S, k->dbl)) r = rung_under_retrain(first, m->rungs);
    k->flags |= SUP_M_SEEN; k->at = p->sec;
    k->rung = (uint8_t)(r == RG_NONE ? want : r);   /* (none taken: the climb goes on from the one wanted) */
    if (r == RG_RETRAIN) { k->flags |= SUP_M_RT; k->rt_at = p->sec; }
    if (r == RG_NONE || r == RG_GIVE_UP) p->ep_stop = 1;
    if (r == RG_DOWN && m->fit_bps100 > 0 && (int32_t)m->fit_bps100 * 100 < m->rx_bps) to = m->fit_bps100 * 100;
    supnote(&s->note, SUPR_SUP_DEAD + c - 1, r == RG_NONE ? SUPA_NONE : r + 1, cause_tab[c - 1].cev, to);
}

/* no trouble: room for a higher rate (the mean's fit over the rate in
 * force, which is under the call's highest; the margin kept) SUP_UP_S on,
 * past the last raise's hold-off: rate up, to the fit or the call's highest */
static void sup_room(sup_t *s, uint32_t n)
{
    sup_pol_t *p = &s->pol;
    const sup_meas_t *m = &s->m;
    int32_t fit = m->fit_bps100 == SUP_NA ? 0 : (int32_t)m->fit_bps100 * 100, top = (int32_t)p->top100 * 100;
    if (!(m->rungs & SUP_RUNG_RATE_UP) || m->margin_db10 == SUP_NA || m->margin_db10 < 0
        || fit <= m->rx_bps || m->rx_bps >= top) { p->room_ms = 0; return; }
    if (p->room_ms < SUP_UP_S * 1000u) p->room_ms = add16(p->room_ms, n / 8);
    if (p->room_ms < SUP_UP_S * 1000u
        || ((p->up_flags & SUP_M_SEEN) && (uint16_t)(p->sec - p->up_at) < hold_s(SUP_UP_HOLD_S, p->up_dbl))) return;
    if ((p->up_flags & (SUP_M_SEEN | SUP_M_RT)) == SUP_M_SEEN) p->up_dbl = 0;     /* the last raise held */
    p->up_flags = SUP_M_SEEN; p->up_at = p->sec; p->room_ms = 0;
    supnote(&s->note, SUPR_SUP_ROOM, SUPA_RATE_UP, CEV_RATE_UP, fit < top ? fit : top);
}

/* the policy's clock, every phase; memory older than SUP_FORGET_S is
 * forgotten each 2^14 s, so that the 16-bit clock never reads it as new */
static void sup_clock(sup_pol_t *p, uint32_t n)
{
    int i;
    for (n += p->sec_n; n >= 8000u; n -= 8000u) {
        if (!(++p->sec & 0x3FFFu)) {
            for (i = 0; i < SUPC_ROOM - 1; i++)
                if ((uint16_t)(p->sec - p->c[i].at) >= SUP_FORGET_S && (uint16_t)(p->sec - p->c[i].rt_at) >= SUP_FORGET_S)
                    p->c[i].flags = 0;
            if ((uint16_t)(p->sec - p->up_at) >= SUP_FORGET_S) { p->up_flags = 0; p->up_dbl = 0; }
        }
    }
    p->sec_n = (uint16_t)n;
}

/* each tick, after the measurements. Trouble is judged once it has lasted
 * SUP_PERSIST_MS (an episode: until SUP_CLEAR_MS without it, or data mode
 * stopping), and again each SUP_SETTLE_MS it stays */
static void sup_policy(sup_t *s, uint32_t n)
{
    sup_pol_t *p = &s->pol;
    const sup_meas_t *m = &s->m;
    int c;
    sup_clock(p, n);
    if (!m->rungs) return;              /* (K56flex, V.22bis: nothing the policy could pick) */
    if (m->phase != SUP_PH_DATA) {
        /* the pump stopped data (its own decision or the far end's):
         * trouble not yet judged is judged as it stood */
        if (p->ep != SUPC_NONE && p->ep_dec == SUPC_NONE && !p->ep_stop) sup_decide(s, p->ep, 0);
        p->ep = p->ep_dec = p->ep_stop = 0;
        p->ok_n = p->in_n = p->room_ms = 0;
        return;
    }
    if (m->rx_bps > (int32_t)p->top100 * 100) p->top100 = (uint16_t)(m->rx_bps / 100);
    if (p->in_n < MS8(SUP_GRACE_MS)) { p->in_n = add16(p->in_n, n); return; }
    c = sup_cause(m);
    if (p->ep != SUPC_NONE) p->ep_n = add16(p->ep_n, n);
    if (c != SUPC_NONE) {
        p->ok_n = p->room_ms = 0;
        if (p->ep == SUPC_NONE) { p->ep = (uint8_t)c; p->ep_n = 0; }
        else if (c < p->ep) p->ep = (uint8_t)c;
        if (p->ep_stop || p->ep_n < MS8(p->ep_dec != SUPC_NONE ? SUP_SETTLE_MS : SUP_PERSIST_MS)) return;
        sup_decide(s, p->ep, p->ep == p->ep_dec);
        p->ep_dec = p->ep; p->ep = (uint8_t)c; p->ep_n = 0;
        return;
    }
    if (p->ep != SUPC_NONE) {
        if ((p->ok_n = add16(p->ok_n, n)) < MS8(SUP_CLEAR_MS)) return;
        p->ep = p->ep_dec = p->ep_stop = 0;
        p->ok_n = 0;
    }
    sup_room(s, n);
}

static uint32_t age_on(uint32_t age, uint32_t n) { return age >= SUP_AGE_NONE - 1 - n ? SUP_AGE_NONE - 1 : age + n; }

void sup_tick(sup_t *s, const sup_meas_t *raw, uint32_t n, unsigned gaps, unsigned slips, int policy)
{
    sup_meas_t *m = &s->m;
    int16_t best = m->best_db10;
    uint16_t hole = m->since_hole_ms, hole_ms = m->hole_ms;
    if (raw->phase == SUP_PH_RETRAIN || raw->phase == SUP_PH_NONE) {
        /* a new start-up: its data mode measured afresh, the call's best kept */
        s->n = 0; s->pos = 0; s->mode_n = s->hist_due = s->below_n = 0; s->level_ref_set = 0;
    }
    s->gap_age = gaps != s->gaps ? 0 : s->gap_age == SUP_AGE_NONE ? SUP_AGE_NONE : age_on(s->gap_age, n);
    s->slip_age = slips != s->slips ? 0 : s->slip_age == SUP_AGE_NONE ? SUP_AGE_NONE : age_on(s->slip_age, n);
    s->gaps = gaps; s->slips = slips;
    if (raw->since_hole_ms != SUP_NONE_MS) { hole = raw->since_hole_ms; hole_ms = raw->hole_ms; }
    else if (hole != SUP_NONE_MS) hole = ms16((int64_t)hole + n / 8);
    *m = *raw;
    m->since_hole_ms = hole; m->hole_ms = hole_ms;
    if (hole < 1000) m->evid |= SUP_EV_HOLE;
    m->best_db10 = best;
    m->step_db10 = 0;
    if (raw->phase == SUP_PH_DATA) {
        s->data_n += n; s->mode_n += n;
        if (m->avg_db10 != SUP_NA) {
            /* (hist[pos]: the oldest kept, a second ago once it is full; a
             * block longer than SUP_HIST_SAMPLES gives as many entries) */
            if (s->n >= SUP_HIST) m->step_db10 = db16(s->hist[s->pos] - m->avg_db10);
            for (s->hist_due += n; s->hist_due >= SUP_HIST_SAMPLES; s->hist_due -= SUP_HIST_SAMPLES) {
                s->hist[s->pos] = m->avg_db10;
                s->pos = (uint8_t)((s->pos + 1) % SUP_HIST);
                if (s->n < SUP_HIST) s->n++;
            }
            if (s->mode_n >= SUP_BEST_MS * 8 && (best == SUP_NA || m->avg_db10 > best)) m->best_db10 = m->avg_db10;
        }
        if (m->level_db10 != SUP_NA) {
            if (!s->level_ref_set && s->mode_n >= SUP_LEVEL_MS * 8) { s->level_ref = m->level_db10; s->level_ref_set = 1; }
            if (s->level_ref_set && (m->level_db10 - s->level_ref >= SUP_LEVEL_DB10
                                     || s->level_ref - m->level_db10 >= SUP_LEVEL_DB10)) m->evid |= SUP_EV_LEVEL;
        }
        /* the long-run watch (Will Sowerbutts's b0118df): under the call's
         * best by SUP_BELOW_DB10, and failing the rate in force */
        if (m->best_db10 != SUP_NA && m->avg_db10 != SUP_NA && m->avg_db10 <= m->best_db10 - SUP_BELOW_DB10
            && m->margin_db10 != SUP_NA && m->margin_db10 < 0) s->below_n = age_on(s->below_n, n);
        else s->below_n = 0;
    }
    if (m->step_db10 >= SUP_STEP_DB10) m->evid |= SUP_EV_STEP;
    if (s->gap_age < 8000) m->evid |= SUP_EV_HOST_GAP;         /* (a second) */
    if (s->slip_age < 8000) m->evid |= SUP_EV_HOST_SLIP;
    m->below_best_s = (uint16_t)(s->below_n / 8000 > 0xFFFF ? 0xFFFF : s->below_n / 8000);
    m->ms = s->data_n / 8;
    if (policy) sup_policy(s, n);
    else {
        sup_pol_t *p = &s->pol;
        sup_clock(p, n);
        p->ep = p->ep_dec = p->ep_stop = 0;
        p->ok_n = p->in_n = p->room_ms = 0;
    }
}

void sup_from_vfc(sup_meas_t *m, const vfc_rx_t *r, int data, int gone_ms)
{
    int avg;
    if (!data) return;
    m->snr_db10 = db16(vfc_rx_data_snr_db10(r));
    if (r->err_m >= 0) {
        avg = vfc_rx_mean_snr_db10(r);
        m->avg_db10 = db16(avg);
        m->margin_db10 = db16(avg - vfc_limit_db10(r->rate->bps));
    }
    if (m->snr_db10 < vfc_dead_db10(r->rate->bps)) m->evid |= SUP_EV_DEAD;
    if (gone_ms > 0) {
        m->evid |= SUP_EV_LOST;
        m->since_hole_ms = 0;
        m->hole_ms = ms16(gone_ms);
    }
}
