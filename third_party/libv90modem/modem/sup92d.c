/* The link supervisor's rules for the V.92 digital modem's PCM upstream
 * (0.9.0, the V.92 supervisor stage; the rate-up, #31). See sup92.h. */
#include "sup92.h"

typedef char sup92_check[SUPR_V92_MILD == SUPR_V92_OFF + SUP92_C_MILD
                         && SUPR_V92_FRAMES == SUPR_V92_OFF + SUP92_C_FRAMES
                         && SUP92_TRIES < SUP92_GARBLED_S
                         && (SUP92_GRACE_S << 7) >= SUP92_GRACE_MAX_S && SUP92_GRACE_MAX_S < 0x8000 ? 1 : -1];

/* ---- the rate-up's clock and memory (cfg.rate_up) ---- */
static uint16_t sec_now(const v92d_t *p) { return (uint16_t)(p->now >> 13); }
static unsigned age(const v92d_t *p, uint16_t at) { return (uint16_t)(sec_now(p) - at); }
static unsigned grace_s(const v92d_t *p, int c)
{
    unsigned g = (unsigned)SUP92_GRACE_S << p->up_dbl[c];
    return g > SUP92_GRACE_MAX_S ? SUP92_GRACE_MAX_S : g;
}
/* one doubling more of cause c's grace, as far as SUP92_GRACE_MAX_S */
static void longer(v92d_t *p, int c)
{
    if (grace_s(p, c) < SUP92_GRACE_MAX_S) p->up_dbl[c]++;
}
/* a drop for cause c: what the rate-up remembers of it */
static void up_dropped(v92d_t *p, int c)
{
    /* a raise this soon before: it did not hold, and this cause waits longer */
    if ((p->up_fl & SUP92_F_JUDGE) && age(p, p->up_raise_at) < SUP92_JUDGE_S) longer(p, c);
    p->up_fl = 0;
    if (p->up_rate > p->up_from) p->up_from = (uint16_t)p->up_rate;
    p->up_cause = (uint8_t)c;
    p->up_at = sec_now(p);
}

/* the upstream does not hold its rate: one step down, or a retrain from
 * the lowest */
void sup92d_watch(v92d_t *p, int c)
{
    int lowest = p->up_rate - SUP92_STEP < SUP92_RATE_MIN;
    supnote(&p->note, SUPR_V92_OFF + c, lowest ? SUPA_RETRAIN : SUPA_RATE_DOWN, CEV_OF(WHY_RX_ERRORS),
            lowest ? 0 : p->up_rate - SUP92_STEP);
    if (p->cfg.rate_up) up_dropped(p, c);
    p->rate_drops++;
    if (lowest) { v92d__retrain(p, WHY_RX_ERRORS); p->up_floor = 1; }
    else v92d__rate_down(p);
}

void sup92d_lost(v92d_t *p)
{
    supnote(&p->note, SUPR_LOST, SUPA_GIVE_UP, CEV_OF(WHY_RX_LOST), 0);
    v92d__fail(p, V92D_ERR_CARRIER);
}

/* (#31) room again for the rate of before our drops? */
static void up_check(v92d_t *p)
{
    uint32_t dn, ref;
    /* a raise that has held its time: its cause waits less again */
    if ((p->up_fl & SUP92_F_JUDGE) && age(p, p->up_raise_at) >= SUP92_JUDGE_S) {
        p->up_fl = (uint8_t)(p->up_fl & ~SUP92_F_JUDGE);
        if (p->up_dbl[p->up_cause]) p->up_dbl[p->up_cause]--;
    }
    if (!p->up_from) return;
    /* back where it was (a renegotiation of the caller's designed it so) */
    if (p->up_rate >= p->up_from) { p->up_from = 0; return; }
    /* the room, held since up_at (our last move, or the last check without it) */
    dn = v92d__dn_noise(p);
    ref = p->noise > SUP92_NOISE_FLOOR ? p->noise : SUP92_NOISE_FLOOR;
    if (!dn || (uint64_t)dn * SUP92_ROOM_DEN > (uint64_t)ref * SUP92_ROOM_NUM) { p->up_at = sec_now(p); return; }
    if (age(p, p->up_at) < grace_s(p, p->up_cause)) return;
    p->up_was = (uint16_t)p->up_rate;
    p->up_fl = SUP92_F_RAISING;
    supnote(&p->note, SUPR_UP_STEP, SUPA_RATE_UP, CEV_RATE_UP, p->up_from);
    v92d__raise(p);
}

/* is the line still good enough for the rate, and (#31) good again for
 * a higher one? (#150) With the bits garbled q seconds in a row, the
 * first SUP92_TRIES each a move of the decoder to try where the slip
 * watch can make one (before the frames watch: a lower rate mends no
 * slip; at 28000 bit/s and under a slip's damage brings that watch's
 * drop in under 2 s), then a retrain at SUP92_GARBLED_S */
void sup92d_second(v92d_t *p)
{
    uint32_t nb = p->bad_hold ? p->bad_kept : p->dec.bad_frames - p->bad_seen;
    int q = v92d__garbled(p);
    p->bad_seen = p->dec.bad_frames;
    p->bad_kept = 0;                /* (a silence under way keeps none of this second's) */
    p->q_bad = (int8_t)(nb >= SUP92_BAD_FRAMES ? p->q_bad + 1 : 0);
    if (q > 0 && q <= SUP92_TRIES && v92d__try_frame(p)) return;
    if (p->q_bad >= SUP92_BAD_SECONDS) sup92d_watch(p, SUP92_C_FRAMES);
    else if (q >= SUP92_GARBLED_S) {
        supnote(&p->note, SUPR_V92_GARBLED, SUPA_RETRAIN, CEV_FRAMES, 0);
        v92d__retrain(p, WHY_RX_FRAMES);
    } else if (!q && p->cfg.rate_up) up_check(p);
}

void sup92d_data_again(v92d_t *p)
{
    if (!(p->up_fl & SUP92_F_RAISING)) return;
    p->up_fl = 0;
    p->up_at = sec_now(p);
    if (p->up_rate <= p->up_was) {
        /* the design, on the line it has measured, gives no more */
        supnote(&p->note, SUPR_UP_REFUSED, SUPA_NONE, CEV_RATE_UP, 0);
        longer(p, p->up_cause);
        p->up_from = 0;
        return;
    }
    p->up_fl = SUP92_F_JUDGE;
    p->up_raise_at = sec_now(p);
    /* short of the rate dropped from by a drop's step or more: once more
     * after a longer wait (a renegotiation's design comes out a step either
     * side of the start-up's on the same line), until one is turned down.
     * Short by less, as far as it goes: a renegotiation costs 2 to 5 s of
     * data, which 1333 bit/s more takes minutes to pay back, and over a
     * packet bearer one that meets a jitter spike can stall for longer
     * (bearer A/B, audiocodes) */
    if (p->up_rate + SUP92_STEP <= p->up_from) longer(p, p->up_cause);
    else p->up_from = 0;
}
