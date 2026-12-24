/* V.32bis answering modem: start-up (6.2), data, retrain (7.2). The calling
 * modem is v32_call.c; v32_init / v32_init_call choose.
 *
 *   AC  ->  CA  ->  AC  -> 16 T silence -> S, S-bar, TRN -> R1 ...     (we send)
 *   AA      ->  CC   -> (silent)                              S ..     (the caller)
 *
 * The AC/CA and AA/CC phase reversals time the round trip (MT), which places
 * the far echo canceller. A reversal the caller does not answer is sent
 * again, twice at most (v32_priv.h). Our first S, S-bar, TRN run with the caller silent:
 * the echo cancellers train on that TRN. R1 follows until the caller's S is
 * heard; then we are silent while the receiver trains on the caller's S,
 * S-bar, TRN and reads R2. A second S, S-bar, TRN (now in double talk)
 * trains the caller's receiver, R3 names the rate, both ends send E and
 * scrambled ones (B1), then data. In a retrain the caller may ask for it
 * again (AA) at any step, and a step of it that fails begins another.
 */
#include "v32_priv.h"

#define TRN2_LEN   1280
#define BIS_TRN1_MIN 2560        /* receiver training before a V.32bis rate choice */

/* mean-square error, 4096 per signal-space unit squared, below which a rate
 * is taken (see README: decisions 2.8 standard deviations from a boundary).
 * V.32terbo's two (5, 6), which no Recommendation gives, from test_call's
 * noise rows and the in-call fall-back (docs/v32terbo-spec.md, section 8):
 * errors in data begin near an error of 430 at 16800 and 210 to 250 at
 * 19200 (SNR 25 and 27.5 dB with mu-law, 23 and 26 dB linear). At R3 the
 * error is about 0.8 of data's, so 250 and 125 take 16800 down to about
 * 27 dB and 19200 to about 30.5 dB (mu-law), 1.2 to 1.4 dB short of where
 * each is given up, as at 14400 (the formula above would give 214, 107) */
const int32_t v32_rate_mse[V32_NRATES] = { 0x7fffffff, 4177, 2088, 1044, 522, 250, 125 };
/* ... and where a rate in use is given up: set by trial a little short of
 * where each rate's errors begin in test_call's noise runs (about 21, 18,
 * 15, 12 and 10 dB of SNR); V.32terbo's at the onset of errors on a linear
 * line (the decision-directed error of 512 points stops growing past about
 * 350, so 19200's cannot wait for mu-law's 250) */
const int32_t v32_retrain_mse[V32_NRATES] = { 12000, 7500, 4200, 2400, 850, 430, 210 };

void v32_go(v32_t *m, v32_state s)
{
    m->seg_len[m->state] = m->seg;
    m->state = s; m->seg = 0; m->t_state = 0;
}

void v32_fail(v32_t *m, int error)
{
    m->failed_state = (uint8_t)m->state;
    v32_go(m, V32S_FAILED);
    m->error = error;
    m->connected = 0; m->retraining = 0; m->tx_ready = m->rx_ready = 0;
    v32tx_set_mode(&m->tx, V32_TX_SILENCE);
    m->ec_mu = -1;
}

/* A step that failed (its limit, an E naming no rate): in a first start-up
 * the end of the call; in the retrain of a call that has had data another
 * retrain, RT_AGAIN in a row at most */
void v32_step_failed(v32_t *m, int error)
{
    if (!m->retraining || !m->connected || m->rt_again >= RT_AGAIN) { v32_fail(m, error); return; }
    m->rt_again++;
    v32_restart(m, V32_WHY_OURS);
}

/* In a retrain, the far end asks for one: its tone as long as in data mode
 * (7.1, 7.2), where it has no place. Not while our S and TRN train the echo
 * canceller: our own echo, the canceller left half trained, can look like
 * the tone then, and what is asked there goes on past it.
 * The caller's AA has gone by R1. In AC2 the tone is its CC, which may end
 * late: it has begun again there when the tone has turned over once more,
 * to AA, and gone on (with no such turn, AC2's limit begins the next
 * retrain). The caller's S is no AA, however long (NT and 256 T): on a
 * line that takes the band's edges nearly all of it that arrives is at
 * 1800 Hz too, and what tells the two apart is that S has lines at 600 and
 * 3000 Hz at all (ln_run). The answerer's AC goes on for a round trip (NT)
 * after our CC has stopped: in C_LISTEN nothing counts until that has gone
 * by, with 100 ms to spare and by NT_LONGEST (a reversal that was none, or
 * the answer to an AA-CC before this one, measures NT short). Then it counts
 * when it began after that, or has turned over since our CC stopped and gone
 * on. One that never stopped nor turned may only be late too: it counts
 * after T_REVERSAL, and only once (rt_late), so that an answerer that is
 * always that late is waited out in the next retrain */
#define GONE_ON (V32_RT_TONE * 5 / 3)        /* V32_RT_TONE in samples: 5 / 3 a half symbol */
static int asked_again(v32_t *m)
{
    int32_t over;
    if (!m->call) {
        if (m->rx.ln_run >= 16) m->rx.pure_run = 0;
        if (m->rx.pure_run <= V32_RT_TONE) return 0;
        if (m->state == V32S_AC2)
            return (int32_t)(m->rx.rev_t - m->t_ac2) > 0 && (int32_t)(m->nsamp - m->rx.rev_t) > GONE_ON;
        return m->state >= V32S_R1 && m->state <= V32S_B1;
    }
    if (m->rx.ac_pure <= V32_RT_TONE) return 0;
    if (m->state != V32S_C_LISTEN) return m->state >= V32S_C_R2 && m->state <= V32S_C_B1;
    over = (int32_t)m->t_state - NT_LONGEST(m) - (int32_t)MS(100);
    if (over <= 0) return 0;
    if (over > m->rx.ac_pure * 5 / 3) return 1;
    if ((int32_t)(m->rx.ac_rev_t - V32_AC_LAT - m->t_rev2) > 0) return (int32_t)(m->nsamp - m->rx.ac_rev_t) > GONE_ON;
    if (over <= (int32_t)T_REVERSAL || m->rt_late) return 0;
    m->rt_late = 1;
    return 1;
}

static void start(v32_t *m)
{
    m->state = V32S_AC1; m->seg = 0; m->t_state = 0;
    v32tx_set_mode(&m->tx, V32_TX_AC);
    v32rx_set_mode(&m->rx, V32_RX_TONE);
    m->rx.tone_run = 0; m->rx.pure_run = 0; m->rx.rev_count = 0;
    m->ec_mu = -1;
    m->ca_len = 0; m->rerev = 0; m->drop_run = 0;
    m->rx_e_seen = 0; m->tx_ready = m->rx_ready = 0;
    m->lost_run = 0; m->carrier = 0;
}

static void init(v32_t *m, const v32_cfg *cfg, int call)
{
    int i;
    m->cfg = *cfg;
    m->cfg.rates &= V32_RALL | V32_RTERBO;
    if (!m->cfg.rates) m->cfg.rates = V32_RALL;
    v32tx_init(&m->tx, !call, cfg->level, cfg->getbit, cfg->user);
    v32ec_init(&m->ec);
    v32ec_set_near_delay(&m->ec, cfg->echo_delay);
    v32rx_init(&m->rx, !call, cfg->putbit, cfg->user);
    m->rx.e_rates = (uint8_t)m->cfg.rates;
    m->error = V32_ERR_NONE;
    m->nsamp = 0;
    m->t_ca = m->t_ac2 = 0; m->mt = 0;
    m->tone_ref = 0;
    m->ec_best = 0; m->ec_block = 0; m->erle_db10 = 0; m->trn1_min = TRN1_MIN;
    m->r2_rates = 0; m->rate = -1; m->v32_only = 0; m->plain = 0; m->force_uncoded = 0;
    m->rt_again = m->rt_asked = m->rt_late = 0; m->rt_time = 0;
    m->connected = 0; m->bitrate = 0; m->retrains = 0; m->retraining = 0; m->rt_why = V32_WHY_FAR;
    m->call = call;
    m->t_rev1 = m->t_cc = m->t_rev2 = 0; m->nt = m->nt_max = 0; m->snt_len = 0; m->pw_data = 0;
    m->r1_word = m->r2_word = m->r3_word = 0;
    v32rn_init(m);
    for (i = 0; i < V32S_NSTATES; i++) m->seg_len[i] = 0;
    if (call) v32c_start(m); else start(m);
}

void v32_init(v32_t *m, const v32_cfg *cfg) { init(m, cfg, 0); }
void v32_init_call(v32_t *m, const v32_cfg *cfg) { init(m, cfg, 1); }

void v32_set_v32(v32_t *m)
{
    m->force_uncoded = 0;
    m->plain = 1; m->v32_only = 1;
    m->cfg.rates &= V32_R4800 | V32_R9600;
    if (!m->cfg.rates) m->cfg.rates = V32_R4800;
    m->rx.e_rates = (uint8_t)m->cfg.rates;
}

uint16_t v32_word_for(const v32_t *m, unsigned rates)
{
    if (!m->v32_only) return v32_rate_word(rates);
    return v32_rate_word_v32(rates) & (m->tx.uncoded ? ~V32_RW_B8 : 0xffffu);
}

void v32_set_uncoded(v32_t *m)
{
    v32_set_v32(m);
    m->cfg.rates = m->rx.e_rates = V32_R9600;
    m->force_uncoded = m->rx.uncoded = m->tx.uncoded = 1;
}

/* The answerer's R1 advertises the highest capability. The caller may
 * decline trellis in R2. Keep the rate index (2) independent of coding. */
void v32_coding(v32_t *m, uint16_t word)
{
    int nr = m->force_uncoded || ((word & (1u << 9)) && !(word & V32_RW_B8));
    m->rx.uncoded = m->tx.uncoded = (uint8_t)nr;
}

void v32_restart(v32_t *m, int why)
{
    /* (a renegotiation's, failed or not, and a retrain's begun again: the
     * rate before it) */
    if (!m->rn && !m->rn_failed && !m->retraining) m->rn_from = m->rate;
    /* a renegotiation of ours that ends in a retrain, for whatever reason
     * (unanswered, never completed, met by the far end's retrain), is a
     * failure: 8 Note 3, and the policy is told (V32_PEV_RN_FAILED) */
    if (m->rn && m->rn_init) { m->rn_failed = 1; m->reneg_deaf = 1; }   /* (cleared only when data moves again) */
    v32rx_drop(&m->rx);
    if (!m->retraining) m->rt_time = 0;
    m->retrains++; m->retraining = 1; m->rn = 0; m->rt_why = why;
    m->seg_len[m->state] = m->seg;
    if (m->call) v32c_start(m); else start(m);
}

int v32_retrain(v32_t *m)
{
    if (m->state != V32S_DATA) return -1;
    v32_restart(m, V32_WHY_OURS);
    return 0;
}

/* 10 log10(a / b) in tenths of a dB, for the record */
int32_t v32_db10(int64_t a, int64_t b)
{
    int32_t d = 0;
    if (b < 1) b = 1;
    if (a < 1) return 0;
    while (b * 10 <= a && d < 900) { b *= 10; d += 100; }
    while (b * 161 / 128 <= a && d < 990) { b = b * 161 / 128; d += 10; }
    return d;
}

int v32_pick_rate(const v32_t *m, unsigned common)
{
    int k, rate = -1, low = -1;
    for (k = 0; k < V32_NRATES; k++)
        if (common & (1u << k)) {
            if (low < 0) low = k;
            if (m->rx.mse <= v32_rate_mse[k]) rate = k;
        }
    return rate >= 0 ? rate : low;
}

/* once per transmit symbol, before the symbol is generated: what to send */
static void tx_control(v32_t *m)
{
    v32tx_t *t = &m->tx;
    switch (m->state) {
    case V32S_AC1:
        /* 6.2: AC for an even number of symbols >= 128 (AC1_MIN), and the
         * caller's 1800 Hz tone seen for 64 symbol periods: reverse, start
         * the timer */
        if (m->seg >= AC1_MIN && !(m->seg & 1) && m->rx.tone_run >= 128) {
            v32_go(m, V32S_CA);
            v32tx_set_mode(t, V32_TX_CA);
            m->t_ca = m->nsamp + V32_TX_DELAY;
            m->rx.rev_count = 0;
            m->tone_ref = m->rx.tone_q;
            m->ca_len = 0;
        }
        break;
    case V32S_CA:
        if (m->ca_len && (int)m->seg >= m->ca_len) {
            /* CA ended on an A: one more A begins AC (after one repeat, AC
             * ended on a C: one more C begins CA; a reversal either way) */
            v32_go(m, V32S_AC2);
            v32tx_set_mode(t, t->mode == V32_TX_CA ? V32_TX_AC : V32_TX_CA);
            m->t_ac2 = m->nsamp + V32_TX_DELAY;
            m->drop_run = 0;
        } else if (!m->ca_len && m->seg >= REREV_T && m->rerev < REREV_MAX &&
                   !(m->seg & 1) && m->rx.tone_run >= 128) {
            /* No reversal in reply REREV_T (an even count) after ours: the
             * caller missed it. Reverse again; the round trip is timed from
             * this one, and CA counted from it (T_REVERSAL still from the
             * first: t_state goes on). A reply to the one before would have
             * to come a round trip of nearly 1.5 s late to be taken for it.
             * If AA went away, qualify it again as in AC1 before repeating. */
            v32tx_set_mode(t, t->mode == V32_TX_CA ? V32_TX_AC : V32_TX_CA);
            m->t_ca = m->nsamp + V32_TX_DELAY;
            m->tone_ref = m->rx.tone_q;
            m->seg = 0;
            m->rerev++;
        }
        break;
    case V32S_SILENCE:
        if (m->seg >= 16) { v32_go(m, V32S_S1); v32tx_set_mode(t, V32_TX_S); }
        break;
    case V32S_S1:
        if (m->seg >= 256) { v32_go(m, V32S_SBAR1); v32tx_set_mode(t, V32_TX_SBAR); }
        break;
    case V32S_SBAR1:
        if (m->seg >= 16) {
            v32_go(m, V32S_TRN1); v32tx_set_mode(t, V32_TX_TRN);
            m->ec_mu = 0;                       /* the caller is silent: full step */
            m->ec_block = 0; m->ec_best = 0;
        }
        break;
    case V32S_TRN1:
        /* The echo canceller trains here. Full step for 768 symbols, then
         * smaller ones to settle; past the minimum length TRN goes on only
         * while the residual echo is still falling. */
        if (m->seg + 512 == m->trn1_min) m->ec_mu = 1;
        if (m->seg + 256 == m->trn1_min) m->ec_mu = 2;
        if (m->seg >= m->trn1_min && ((m->seg - m->trn1_min) & 255) == 0) {
            int64_t out = m->ec.pw_out;
            int done = m->seg >= TRN1_MAX || m->ec.pw_in > out * 10000;      /* 40 dB: enough */
            if (!done && m->ec_block && out * 5 > m->ec_best * 4) done = 1;  /* less than 1 dB gained */
            m->ec_best = out; m->ec_block++;
            /* A USR 56K FAX EXT can answer a short TRN with only 4800
             * in R2, then retrain repeatedly (#134). Give the caller time
             * to train even if our echo has settled. Keep the step sizes
             * and 256-symbol checks relative to the measured round trip. */
            if (!m->plain && !(m->cfg.rates & V32_RTERBO) &&
                (m->cfg.rates & V32_R4800) && m->cfg.rates != V32_R4800 &&
                m->seg < BIS_TRN1_MIN) done = 0;
            if (done) {
                m->erle_db10 = v32_db10(m->ec.pw_in, m->ec.pw_out);
                m->ec_mu = -1;
                v32_go(m, V32S_R1);
                t->rword = m->plain ? v32_word_for(m, m->cfg.rates) : v32_rate_word(m->cfg.rates);   /* (ours: V.32bis's unless we are V.32) */
                v32tx_set_mode(t, V32_TX_RATE);
                m->rx.s_run = 0;
            }
        }
        break;
    case V32S_S2:
        if (m->seg >= 256) { v32_go(m, V32S_SBAR2); v32tx_set_mode(t, V32_TX_SBAR); }
        break;
    case V32S_SBAR2:
        if (m->seg >= 16) { v32_go(m, V32S_TRN2); v32tx_set_mode(t, V32_TX_TRN); }
        break;
    case V32S_TRN2:
        if (m->seg >= TRN2_LEN) {
            /* R3: one rate, within R2, that this receiver can take: its error
             * now includes what is left of our own echo */
            unsigned common = m->cfg.rates & m->r2_rates;   /* (a V.32 caller's: 4800, 9600) */
            m->rate = common ? v32_pick_rate(m, common) : -1;
            t->rword = v32_word_for(m, m->rate >= 0 ? 1u << m->rate : 0);
            v32tx_set_mode(t, V32_TX_RATE);
            v32_go(m, m->rate >= 0 ? V32S_R3 : V32S_CLEAR);
        }
        break;
    case V32S_R3:
        /* 6.2: on the caller's E, finish the current sequence, then our E */
        if (m->rx_e_seen && t->rbit == 0 && m->seg >= 16) {
            v32_go(m, V32S_E);
            t->rword = (uint16_t)(v32_word_for(m, 1u << m->rate) | V32_RW_E);
        }
        break;
    case V32S_E:
        if (m->seg >= 8) {
            v32_go(m, V32S_B1);
            t->rate = m->rate;
            v32tx_set_mode(t, V32_TX_ONES);
        }
        break;
    case V32S_B1:
        if (m->seg >= 128) {
            v32_go(m, V32S_DATA);
            v32tx_set_mode(t, V32_TX_DATA);
            m->tx_ready = 1;
        }
        break;
    case V32S_CLEAR:
        /* Note 6: a cleardown R3 is repeated for at least 64 symbols */
        if (m->seg >= 64 && t->rbit == 0) v32_fail(m, V32_ERR_NO_RATE);
        break;
    default:
        v32rn_tx(m);            /* a renegotiation's states (anything else: nothing) */
        break;
    }
    m->seg++;
}

/* every sample, after the receiver has run: what was heard */
/* data mode, a sample without line signal: 1 when that was the call's end.
 * After CLAMP_MS circuit 104 is clamped: what the slicer makes of silence is
 * not data (a host without error control would get 2.5 s of it) */
int v32_silent(v32_t *m)
{
    if (++m->lost_run > (int32_t)MS(CD_LOSS_MS)) { v32_fail(m, V32_ERR_CARRIER); return 1; }
    if (m->lost_run > (int32_t)MS(CLAMP_MS)) m->rx.clamp = CLAMP_BACK;
    return 0;
}

static void rx_control(v32_t *m)
{
    v32rx_t *r = &m->rx;
    switch (m->state) {
    case V32S_AC1:
        if (NO_TONE(m)) v32_fail(m, V32_ERR_NO_TONE);
        break;
    case V32S_CA:
        if (m->t_state > T_REVERSAL) { v32_step_failed(m, V32_ERR_NO_TONE); break; }
        if (!m->ca_len && r->rev_count) {
            int32_t mt = (int32_t)(r->rev_t - RX_REV_LAT - m->t_ca);
            int n;
            /* An early AA-CC step can be followed by silence and fresh AA.
             * Ignore reversals below the tone-drop threshold too: a weak
             * residue in the gap can still trip the phase detector. */
            if (mt < TURN_MIN || r->tone_q * 4 < m->tone_ref) {
                r->rev_count = 0;
                break;
            }
            /* The caller's reversal: it left 64 T after ours (the latest,
             * t_ca) arrived there. Ours back (CA to AC) must leave 64 +- 2 T
             * after this one came in, and CA must be an even number of
             * symbols. */
            m->mt = mt;
            /* (with I/O buffering between us and the line, the reversal
             * was there earlier and ours gets there later: echo_delay in all) */
            n = ((m->mt - m->cfg.echo_delay + SYM2SAMP(64)) * 3 + 10) / 20 * 2;      /* nearest even symbol count */
            if (n < (int)m->seg + 2) n = (int)((m->seg + 3) & ~1u);
            m->ca_len = n;
        }
        break;
    case V32S_AC2:
        /* the caller stops when our second reversal reaches it: its tone drops */
        if (r->rev_hold == 0 && r->tone_q * 4 < m->tone_ref) m->drop_run++; else m->drop_run = 0;
        if (m->drop_run >= SYM2SAMP(4)) {
            /* far echo: back after the round trip, MT less the caller's 64 T.
             * The canceller's reference leads the line signal by V32_TXD
             * symbols and the model spans the pulse: start 28 samples early */
            int32_t rt = m->mt - SYM2SAMP(64);
            v32ec_set_bulk(&m->ec, rt - 28);
            /* and the far echo of TRN is back only a round trip into it:
             * the canceller needs its 1280 symbols from then on */
            m->trn1_min = TRN1_MIN + (rt > 0 ? (uint32_t)rt * 3 / 10 : 0);
            if (m->trn1_min > TRN1_MAX - 512) m->trn1_min = TRN1_MAX - 512;
            v32_go(m, V32S_SILENCE);
            v32tx_set_mode(&m->tx, V32_TX_SILENCE);
        } else if (m->t_state > T_REVERSAL) v32_step_failed(m, V32_ERR_NO_TONE);
        break;
    case V32S_R1:
        /* 6.2: on the caller's S, cease transmitting */
        if (m->t_state > MS(30) && r->s_run >= 40) {
            v32_go(m, V32S_WAIT);
            v32tx_set_mode(&m->tx, V32_TX_SILENCE);
        } else if (m->t_state > T_TRAIN) v32_step_failed(m, V32_ERR_TRAIN);
        break;
    case V32S_WAIT:
        /* ... wait MT (our own far echo dies away), then train on S if it is
         * still there, or when it comes back */
        if ((int32_t)m->t_state >= m->mt + V32_TX_DELAY && r->s_run >= 40) {
            v32_go(m, V32S_RXTRAIN);
            v32rx_set_mode(r, V32_RX_S);
        } else if (m->t_state > T_TRAIN) v32_step_failed(m, V32_ERR_TRAIN);
        break;
    case V32S_RXTRAIN:
        if (r->mode == V32_RX_DD4 && r->rate_seen >= 2) {
            /* R2 */
            v32_coding(m, r->rate_word);
            m->r2_rates = v32_word_rates_far(r->rate_word) & m->cfg.rates;   /* (B13, B14: terbo, only when ours) */
            if (m->force_uncoded && (r->rate_word & V32_RW_B8)) m->r2_rates = 0;
            m->v32_only = m->plain || !v32_word_bis(r->rate_word);        /* B4, B8: V.32's R2 */
            v32_go(m, V32S_S2);
            v32tx_set_mode(&m->tx, V32_TX_S);
        } else if (m->t_state > T_TRAIN) v32_step_failed(m, V32_ERR_TRAIN);
        break;
    case V32S_S2: case V32S_SBAR2: case V32S_TRN2: case V32S_R3:
        if (r->e_word && !m->rx_e_seen) {
            m->rx_e_seen = 1;
            if (r->mode != V32_RX_DATA) { v32_step_failed(m, V32_ERR_NO_RATE); break; }     /* E naming no rate */
        }
        if (m->state == V32S_R3 && m->t_state > T_TRAIN) v32_step_failed(m, V32_ERR_TRAIN);
        break;
    case V32S_DATA:
        /* 7.2: an 1800 Hz tone for more than 128 symbol intervals is the
         * caller asking for a retrain */
        if (r->pure_run > V32_RT_TONE) { v32_restart(m, V32_WHY_FAR); break; }
        if (!m->connected || m->retraining) break;
        /* our renegotiation's part done: the far E and its 24 T to come */
        if (m->rn) { v32rn_rx(m); break; }
        /* 8.2: the caller's preamble, AA 56 T and CC 8 T (a retrain's AA has
         * no reversal before 128 T) */
        if (v32rn_heard(m)) break;
        /* line signal gone (below about -48 dBm0; the Recommendation sets
         * no level, 3.2 only ties circuit 109 to the sequences) for
         * CD_LOSS: the call is over */
        m->carrier = r->pw_raw * 3 > CD_OFF;
        if (m->carrier) m->lost_run = 0;
        else if (v32_silent(m)) break;
        /* the rate, a retrain or the end, for the line: the policy (v32_rn.c) */
        v32rn_watch(m);
        break;
    case V32S_RN_HEARD: case V32S_RN_PRE1: case V32S_RN_PRE2: case V32S_RN_R4:
    case V32S_RN_R5: case V32S_RN_E: case V32S_RN_B1:
        v32rn_rx(m);
        break;
    default:
        break;
    }
    v32rn_tail(m);
}

int16_t v32_tick(v32_t *m, int16_t rx)
{
    int16_t tx;
    int32_t e;
    if (m->state == V32S_FAILED) return 0;
    m->nsamp++; m->t_state++;
    if (v32tx_symbol_due(&m->tx)) { if (m->call) v32c_tx_control(m); else tx_control(m); }
    tx = v32tx_tick(&m->tx);
    e = v32ec_tick(&m->ec, m->tx.ref, rx, m->ec_mu);
    if (linegone(&m->gone, rx, m->state == V32S_DATA && m->connected && !m->retraining && !m->rn)) e = 0;
    v32rx_tick(&m->rx, e);
    if (m->retraining && ++m->rt_time > T_RETRAINS) v32_fail(m, V32_ERR_TRAIN);
    else if (m->retraining && m->rt_asked < RT_ASKED && asked_again(m)) { m->rt_asked++; v32_restart(m, V32_WHY_FAR); }
    else if (m->call) v32c_rx_control(m); else rx_control(m);
    return tx;
}
