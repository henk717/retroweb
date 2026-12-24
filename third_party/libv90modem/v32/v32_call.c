/* V.32bis calling modem: start-up (6.1), data, retrain (7.1).
 *
 *   AA -> CC -> (silent) ..................... S for NT, S, S-bar, TRN -> R2 .. E, B1   (we send)
 *   AC -> CA -> AC, 16 T, S, S-bar, TRN, R1 .. (silent) .. S, S-bar, TRN, R3 .. E, B1   (the answerer)
 *
 * The answerer's two phase reversals time the round trip: our AA-CC
 * transition reaches the line 64 T after its first reversal arrived, and its
 * second comes back 64 T after ours reached it, so the counter (NT) holds the
 * round trip and the answerer's 64 T. NT places the far echo canceller, and
 * is how long S is sent ahead of the receiver conditioning signal proper:
 * the answerer stops R1 on our S and waits its own round trip (MT) before
 * training. Our TRN trains the echo canceller with the answerer silent. R2
 * offers what R1, our configuration and our receiver allow; R3 names the
 * rate; E, scrambled ones (B1) until 128 T after the answerer's E, data.
 *
 * Shares the transmitter, receiver and echo canceller with the answering
 * modem (v32.c); the receiver's AC detector (v32_rx.c) is for this side.
 */
#include "v32_priv.h"

/* Our own AA-CC transition comes straight back as near echo before the
 * canceller has trained, and the AC detector sees the step: no reversal is
 * taken until it has gone by (the near window, a pulse, the detector). The
 * answerer's is at least 64 T later. */
#define BLANK      (V32_EC_NEAR + SYM2SAMP(16))

/* 6.1 from its second paragraph, and 7.1: AA, listening for AC */
void v32c_start(v32_t *m)
{
    v32rx_t *r = &m->rx;
    m->state = V32S_C_AA; m->seg = 0; m->t_state = 0;
    v32tx_set_mode(&m->tx, V32_TX_AA);
    v32rx_set_mode(r, V32_RX_TONE);
    r->ac_run = 0; r->ac_pure = 0; r->ac_rev = 0; r->ac_hold = 0; r->ac_co = r->ac_neg = r->ac_since = 0; r->s_run = 0;
    m->ec_mu = -1;
    m->r1_word = m->r2_word = m->r3_word = 0;
    m->rx_e_seen = 0; m->tx_ready = m->rx_ready = 0;
    m->lost_run = 0; m->carrier = 0;
}

/* R2 (6.1): rates of R1 that we have, less those our receiver did not look
 * fit for when it read R1 (its error then, against the thresholds the
 * answerer picks R3 by); none: a cleardown (Table 5, Note 3) */
static uint16_t r2_word(const v32_t *m)
{
    unsigned common = m->cfg.rates & v32_word_rates_far(m->r1_word);
    int top;
    /* (Table 5 Note 1: B4 or B8 clear, a V.32 answerer: 4800, and 9600
     * with the advertised coding; our R2 in V.32's format, v32_word_for) */
    if (!common) return v32_word_for(m, 0);
    top = v32_pick_rate(m, common);
    return v32_word_for(m, common & ((2u << top) - 1));
}

/* once per transmit symbol, before the symbol is generated: what to send */
void v32c_tx_control(v32_t *m)
{
    v32tx_t *t = &m->tx;
    switch (m->state) {
    case V32S_C_AA64:
        /* 6.1: the AA-CC transition at the line terminals 64 +- 2 T after
         * the reversal arrived there: the first CC symbol's pulse centre
         * within half a symbol of it (I/O buffering, echo_delay in all, made
         * the reversal earlier at the line and makes CC later) */
        if ((int32_t)(m->nsamp + V32_TX_DELAY + m->cfg.echo_delay - m->t_rev1) >= SYM2SAMP(64) - 2) {
            v32_go(m, V32S_C_CC);
            v32tx_set_mode(t, V32_TX_CC);
            m->t_cc = m->nsamp + V32_TX_DELAY;
            m->rx.ac_rev = 0;
        }
        break;
    case V32S_C_SNT:
        /* S for NT, then S for 256 T: one run of ABAB */
        if ((int32_t)m->seg >= m->snt_len) v32_go(m, V32S_C_S);
        break;
    case V32S_C_S:
        if (m->seg >= 256) { v32_go(m, V32S_C_SBAR); v32tx_set_mode(t, V32_TX_SBAR); }
        break;
    case V32S_C_SBAR:
        if (m->seg >= 16) {
            v32_go(m, V32S_C_TRN); v32tx_set_mode(t, V32_TX_TRN);
            m->ec_mu = 0;                       /* the answerer is silent: full step */
            m->ec_block = 0; m->ec_best = 0;
        }
        break;
    case V32S_C_TRN:
        /* 6.1: TRN may be extended for the echo canceller: as the
         * answerer's TRN1 (v32.c), full step, then smaller ones, then on
         * while the residual echo still falls (by 1 dB or more in 256 T:
         * with no echo at all nothing falls) */
        if (m->seg + 512 == m->trn1_min) m->ec_mu = 1;
        if (m->seg + 256 == m->trn1_min) m->ec_mu = 2;
        if (m->seg >= m->trn1_min && ((m->seg - m->trn1_min) & 255) == 0) {
            int64_t out = m->ec.pw_out;
            int done = m->seg + 256 > TRN1_MAX || m->ec.pw_in > out * 10000;      /* (no further step past 8192) */
            if (!done && m->ec_block && out * 5 >= m->ec_best * 4) done = 1;
            m->ec_best = out; m->ec_block++;
            if (done) {
                m->erle_db10 = v32_db10(m->ec.pw_in, m->ec.pw_out);
                m->ec_mu = -1;
                v32_go(m, V32S_C_R2);
                m->r2_word = r2_word(m);
                t->rword = m->r2_word;
                v32tx_set_mode(t, V32_TX_RATE);
                m->rx.s_run = 0;
            }
        }
        break;
    case V32S_C_R2:
        /* 6.1, 5.3.2: on R3, complete the current sequence, then E naming
         * R3's rate */
        if (m->r3_word && t->rbit == 0) {
            v32_go(m, V32S_C_E);
            t->rword = (uint16_t)(v32_word_for(m, 1u << m->rate) | V32_RW_E);
        }
        break;
    case V32S_C_E:
        if (m->seg >= 8) {
            v32_go(m, V32S_C_B1);
            t->rate = m->rate;
            v32tx_set_mode(t, V32_TX_ONES);     /* (encoder delay elements from zero: v32_tx.c) */
        }
        break;
    case V32S_C_B1:
        /* 6.1: circuit 106 follows 105 once 104 is unclamped, 128 T after
         * the answerer's E */
        if (m->rx.mode == V32_RX_DATA && m->rx.clamp == 0) {
            v32_go(m, V32S_DATA);
            if (m->nt > m->nt_max) m->nt_max = m->nt;
            v32tx_set_mode(t, V32_TX_DATA);
            m->tx_ready = 1;
        }
        break;
    default:
        v32rn_tx(m);            /* a renegotiation's states (anything else: nothing) */
        break;
    }
    m->seg++;
}

/* every sample, after the receiver has run: what was heard */
void v32c_rx_control(v32_t *m)
{
    v32rx_t *r = &m->rx;
    switch (m->state) {
    case V32S_C_AA:
        /* 6.1: AC, then a phase reversal in it */
        if (r->ac_rev) {
            m->t_rev1 = r->ac_rev_t - V32_AC_LAT;
            v32_go(m, V32S_C_AA64);
        } else if (NO_TONE(m)) v32_fail(m, V32_ERR_NO_TONE);
        break;
    case V32S_C_CC:
        if (r->ac_rev && ((int32_t)(r->ac_rev_t - m->t_cc) < m->cfg.echo_delay + BLANK ||
                          (int32_t)(r->ac_rev_t - V32_AC_LAT - m->t_cc) < TURN_MIN))
            r->ac_rev = 0;
        if (r->ac_rev) {
            /* the second reversal: stop the counter, cease transmitting */
            int32_t rt;
            m->t_rev2 = r->ac_rev_t - V32_AC_LAT;
            m->nt = (int32_t)(m->t_rev2 - m->t_cc);
            /* far echo: back after the round trip, NT less the answerer's
             * 64 T; placed as the answerer does (v32.c) */
            rt = m->nt - SYM2SAMP(64);
            v32ec_set_bulk(&m->ec, rt - 28);
            m->trn1_min = TRN1_MIN + (rt > 0 ? (uint32_t)rt * 3 / 10 : 0);
            /* our TRN also trains the answerer's receiver, which picks R3 by
             * its error at the end of it: 1280 T left it short of where it
             * settles on a lossy line (R3 at 7200 where 9600 fits, 3 calls
             * in 14 on test_orig_v32's realistic line); 6.1 allows up to
             * 8192 T */
            if (m->trn1_min < C_TRN_MIN) m->trn1_min = C_TRN_MIN;
            if (m->trn1_min > TRN1_MAX - 512) m->trn1_min = TRN1_MAX - 512;
            /* 6.1: S for NT, in symbols, to the nearest even count. In a
             * retrain NT can be measured short (asked_again, v32.c), and S
             * would be over before the answerer, its MT waited out, looks
             * for it (6.2): not less than the longest NT that led to data
             * (one measured too long rarely does). A longer S does no harm:
             * the answerer trains on one that persists, until S-bar */
            m->snt_len = (NT_LONGEST(m) * 3 + 10) / 20 * 2;
            v32_go(m, V32S_C_LISTEN);
            v32tx_set_mode(&m->tx, V32_TX_SILENCE);
            r->s_run = 0;
        } else if (m->t_state > T_REVERSAL) v32_step_failed(m, V32_ERR_NO_TONE);
        break;
    case V32S_C_LISTEN:
        /* 6.1: on the answerer's S, train the receiver; then R1 */
        if (r->mode == V32_RX_TONE) {
            if (r->s_run >= 40) v32rx_set_mode(r, V32_RX_S);
        } else if (r->mode == V32_RX_DD4 && r->rate_seen >= 2) {
            m->r1_word = r->rate_word;
            v32_coding(m, m->r1_word);
            m->v32_only = m->plain || !v32_word_bis(r->rate_word);        /* B4, B8: V.32's R1 */
            v32rx_set_mode(r, V32_RX_TONE);     /* (its error stays as it was on R1: R2 is made of it) */
            r->s_run = 0;
            v32_go(m, V32S_C_SNT);
            v32tx_set_mode(&m->tx, V32_TX_S);
            break;
        }
        if (m->t_state > T_TRAIN) v32_step_failed(m, V32_ERR_TRAIN);
        break;
    case V32S_C_R2:
        /* the answerer's second S, S-bar and TRN train the receiver again,
         * our echo cancelled now; then R3 */
        if (r->mode == V32_RX_TONE) {
            if (r->s_run >= 40) v32rx_set_mode(r, V32_RX_S);
        } else if (r->mode == V32_RX_DD4 && r->rate_seen >= 2 && !m->r3_word) {
            unsigned rates = v32_word_rates_far(r->rate_word) & v32_word_rates(m->r2_word);
            int k;
            if (m->tx.uncoded != !(r->rate_word & V32_RW_B8)) rates &= ~V32_R9600;
            m->r3_word = r->rate_word;
            m->rate = -1;
            for (k = 0; k < V32_NRATES; k++) if (rates & (1u << k)) m->rate = k;
            /* R3 calling for a cleardown (or for nothing R2 had): disconnect */
            if (m->rate < 0) { v32_fail(m, V32_ERR_NO_RATE); break; }
        }
        if (m->t_state > T_TRAIN) v32_step_failed(m, V32_ERR_TRAIN);
        break;
    case V32S_C_E: case V32S_C_B1:
        if (r->e_word && r->mode != V32_RX_DATA) { v32_step_failed(m, V32_ERR_NO_RATE); break; }     /* E naming no rate */
        if (m->state == V32S_C_B1 && m->t_state > T_TRAIN) v32_step_failed(m, V32_ERR_TRAIN);
        break;
    case V32S_DATA:
        /* 7.1: the answerer's AC for more than 128 symbol intervals asks for
         * a retrain */
        if (r->ac_pure > V32_RT_TONE) { v32_restart(m, V32_WHY_FAR); break; }
        if (!m->connected || m->retraining) break;
        /* our renegotiation's part done: the far E and its 24 T to come */
        if (m->rn) { v32rn_rx(m); break; }
        /* 8.2: the answerer's preamble, AC 56 T and CA 8 T (a retrain's
         * AC has no reversal before our AA) */
        if (v32rn_heard(m)) break;
        /* line signal gone for CD_LOSS: the call is over. As v32.c, and
         * also 12 dB below the level data came in at: line noise or what
         * the canceller leaves of our echo (a far echo whose carrier has
         * shifted) can be above the fixed threshold */
        m->carrier = r->pw_raw * 3 > CD_OFF && r->pw_raw * 16 > m->pw_data;
        if (m->carrier) {
            /* down as the line falls, up by e in 1 s at most: a loud burst
             * is not the level data came in at (modem/linegone.h) */
            int64_t d = r->pw_raw - m->pw_data;
            if (m->pw_data == 0) m->pw_data = r->pw_raw;
            else m->pw_data += (d > m->pw_data >> 3 ? m->pw_data >> 3 : d) >> 10;
            m->lost_run = 0;
        }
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
