/* V.32bis answering modem: start-up (6.2), data, retrain (7.2). The calling
 * modem is v32_call.c; v32_init / v32_init_call choose.
 *
 *   AC  ->  CA  ->  AC  -> 16 T silence -> S, S-bar, TRN -> R1 ...     (we send)
 *   AA      ->  CC   -> (silent)                              S ..     (the caller)
 *
 * The AC/CA and AA/CC phase reversals time the round trip (MT), which places
 * the far echo canceller. Our first S, S-bar, TRN run with the caller silent:
 * the echo cancellers train on that TRN. R1 follows until the caller's S is
 * heard; then we are silent while the receiver trains on the caller's S,
 * S-bar, TRN and reads R2. A second S, S-bar, TRN (now in double talk)
 * trains the caller's receiver, R3 names the rate, both ends send E and
 * scrambled ones (B1), then data.
 */
#include "v32_priv.h"

#define TRN2_LEN   1280
#define T_NO_TONE  MS(20000)     /* AC with no AA in reply */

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
    v32_go(m, V32S_FAILED);
    m->error = error;
    m->connected = 0; m->retraining = 0; m->tx_ready = m->rx_ready = 0;
    v32tx_set_mode(&m->tx, V32_TX_SILENCE);
    m->ec_mu = -1;
}

static void start(v32_t *m)
{
    m->state = V32S_AC1; m->seg = 0; m->t_state = 0;
    v32tx_set_mode(&m->tx, V32_TX_AC);
    v32rx_set_mode(&m->rx, V32_RX_TONE);
    m->rx.tone_run = 0; m->rx.pure_run = 0; m->rx.rev_count = 0;
    m->ec_mu = -1;
    m->ca_len = 0; m->drop_run = 0;
    m->rx_e_seen = 0; m->tx_ready = m->rx_ready = 0;
    m->tone_data_run = 0; m->lost_run = 0; m->carrier = 0;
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
    m->ec_best = 0; m->ec_block = 0; m->ec_stall = 0; m->erle_db10 = 0; m->trn1_min = TRN1_MIN;
    m->r2_rates = 0; m->rate = -1; m->v32_only = 0;
    m->connected = 0; m->bitrate = 0; m->retrains = 0; m->retraining = 0; m->rt_why = V32_WHY_FAR;
    m->call = call;
    m->t_rev1 = m->t_cc = m->t_rev2 = 0; m->nt = 0; m->snt_len = 0; m->pw_data = 0;
    m->r1_word = m->r2_word = m->r3_word = 0;
    v32rn_init(m);
    for (i = 0; i < V32S_NSTATES; i++) m->seg_len[i] = 0;
    if (call) v32c_start(m); else start(m);
}

void v32_init(v32_t *m, const v32_cfg *cfg) { init(m, cfg, 0); }
void v32_init_call(v32_t *m, const v32_cfg *cfg) { init(m, cfg, 1); }

void v32_restart(v32_t *m, int why)
{
    if (!m->rn && !m->rn_failed) m->rn_from = m->rate;   /* (a renegotiation's, failed or not: the rate before it) */
    /* a renegotiation of ours that ends in a retrain, for whatever reason
     * (unanswered, never completed, met by the far end's retrain), is a
     * failure: 8 Note 3, and the policy is told (V32_PEV_RN_FAILED) */
    if (m->rn && m->rn_init) { m->rn_failed = 1; m->reneg_deaf = 1; }   /* (cleared only when data moves again) */
    v32rx_drop(&m->rx);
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
        /* 6.2: AC for an even number of symbols >= 128, and the caller's
         * 1800 Hz tone seen for 64 symbol periods: reverse, start the timer */
        if (m->seg >= 128 && !(m->seg & 1) && m->rx.tone_run >= 128) {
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
            /* CA ended on an A: one more A begins AC */
            v32_go(m, V32S_AC2);
            v32tx_set_mode(t, V32_TX_AC);
            m->t_ac2 = m->nsamp + V32_TX_DELAY;
            m->drop_run = 0;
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
            m->ec_block = 0; m->ec_best = 0; m->ec_stall = 0;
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
            if (done) {
                m->erle_db10 = v32_db10(m->ec.pw_in, m->ec.pw_out);
                m->ec_mu = -1;
                v32_go(m, V32S_R1);
                t->rword = v32_rate_word(m->cfg.rates);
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
            unsigned common = m->cfg.rates & m->r2_rates;
            if (m->v32_only) common &= V32_R4800;
            m->rate = common ? v32_pick_rate(m, common) : -1;
            t->rword = v32_rate_word(m->rate >= 0 ? 1u << m->rate : 0);
            v32tx_set_mode(t, V32_TX_RATE);
            v32_go(m, m->rate >= 0 ? V32S_R3 : V32S_CLEAR);
        }
        break;
    case V32S_R3:
        /* 6.2: on the caller's E, finish the current sequence, then our E */
        if (m->rx_e_seen && t->rbit == 0 && m->seg >= 16) {
            v32_go(m, V32S_E);
            t->rword = (uint16_t)(v32_rate_word(1u << m->rate) | V32_RW_E);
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
static void rx_control(v32_t *m)
{
    v32rx_t *r = &m->rx;
    switch (m->state) {
    case V32S_AC1:
        if (m->t_state > T_NO_TONE) v32_fail(m, V32_ERR_NO_TONE);
        break;
    case V32S_CA:
        if (!m->ca_len && r->rev_count) {
            /* The caller's reversal: it left 64 T after ours arrived there.
             * Ours back (CA to AC) must leave 64 +- 2 T after this one came
             * in, and CA must be an even number of symbols. */
            int32_t arr = (int32_t)(r->rev_t - RX_REV_LAT);
            int n;
            m->mt = arr - (int32_t)m->t_ca;
            /* (with I/O buffering between us and the line, the reversal
             * was there earlier and ours gets there later: echo_delay in all) */
            n = ((m->mt - m->cfg.echo_delay + SYM2SAMP(64)) * 3 + 10) / 20 * 2;      /* nearest even symbol count */
            if (n < (int)m->seg + 2) n = (int)((m->seg + 3) & ~1u);
            m->ca_len = n;
        }
        if (m->t_state > T_REVERSAL) v32_fail(m, V32_ERR_NO_TONE);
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
        } else if (m->t_state > T_REVERSAL) v32_fail(m, V32_ERR_NO_TONE);
        break;
    case V32S_R1:
        /* 6.2: on the caller's S, cease transmitting */
        if (m->t_state > MS(30) && r->s_run >= 40) {
            v32_go(m, V32S_WAIT);
            v32tx_set_mode(&m->tx, V32_TX_SILENCE);
        } else if (m->t_state > T_TRAIN) v32_fail(m, V32_ERR_TRAIN);
        break;
    case V32S_WAIT:
        /* ... wait MT (our own far echo dies away), then train on S if it is
         * still there, or when it comes back */
        if ((int32_t)m->t_state >= m->mt + V32_TX_DELAY && r->s_run >= 40) {
            v32_go(m, V32S_RXTRAIN);
            v32rx_set_mode(r, V32_RX_S);
        } else if (m->t_state > T_TRAIN) v32_fail(m, V32_ERR_TRAIN);
        break;
    case V32S_RXTRAIN:
        if (r->mode == V32_RX_DD4 && r->rate_seen >= 2) {
            /* R2 */
            m->r2_rates = v32_word_rates(r->rate_word) & m->cfg.rates;   /* (B13, B14: terbo, only when ours) */
            m->v32_only = !(r->rate_word & (1u << 11)) || !(r->rate_word & (1u << 7));   /* B4, B8 */
            v32_go(m, V32S_S2);
            v32tx_set_mode(&m->tx, V32_TX_S);
        } else if (m->t_state > T_TRAIN) v32_fail(m, V32_ERR_TRAIN);
        break;
    case V32S_S2: case V32S_SBAR2: case V32S_TRN2: case V32S_R3:
        if (r->e_word && !m->rx_e_seen) {
            m->rx_e_seen = 1;
            if (r->mode != V32_RX_DATA) { v32_fail(m, V32_ERR_NO_RATE); break; }     /* E naming no rate */
        }
        if (m->state == V32S_R3 && m->t_state > T_TRAIN) v32_fail(m, V32_ERR_TRAIN);
        break;
    case V32S_DATA:
        /* 7.2: an 1800 Hz tone for more than 128 symbol intervals is the
         * caller asking for a retrain */
        if (r->pure_run > 2 * 128 + 16) { v32_restart(m, V32_WHY_FAR); break; }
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
        else if (++m->lost_run > (int32_t)MS(CD_LOSS_MS)) { v32_fail(m, V32_ERR_CARRIER); break; }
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
    v32rx_tick(&m->rx, e);
    if (m->call) v32c_rx_control(m); else rx_control(m);
    return tx;
}
