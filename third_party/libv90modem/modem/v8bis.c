/* K56flex's V.8bis exchange as the initiating station. See v8bis.h. */
#include <string.h>
#include "v8bis.h"
#include "sintab.h"

#define MS(ms) ((int32_t)(ms) * 8)
#define DPH(f) ((uint32_t)(((uint64_t)(f) << 32) / 8000))
#define COS(ph) ((int32_t)sintab[(((ph) >> 22) + SIN_N / 4) & SIN_MASK])
#define SIN(ph) ((int32_t)sintab[((ph) >> 22) & SIN_MASK])

/* CRe, 14.6 dB below our messages in RMS (the real server's: k56-facts.md
 * "V.8bis signals"): a message of peak amp has RMS amp / sqrt 2; the dual
 * tone, each tone of peak a, has RMS a; one tone of peak b has b / sqrt 2.
 * a = amp * 10^(-14.6 / 20) / sqrt 2, b = amp * 10^(-14.6 / 20), in Q15. */
#define CRE_DUAL_Q15 4315
#define CRE_TONE_Q15 6102
#define CRE_F1 1375
#define CRE_F2 2002
#define CRE_F3 400      /* CRe's second segment (MRe's is 650 Hz) */

/* the CRd detector's blocks: not silent (RMS above 50, about -50 dBm0) */
#define CRD_MIN_PW  ((int64_t)V8B_CRD_BLOCK * 2500)
#define CRD_MISS    4       /* windows of another signal between the pair and its 1900 Hz */
static const uint32_t crd_dph[3] = { DPH(1529), DPH(2225), DPH(1900) };

/* the receiver's squelch: as v8ans', about -46 dBm0 */
#define SQUELCH_AMP 110

/* NAK(1): type 1000, revision 1 (V.8bis Tables 3 and 4) */
#define NAK1 0x18
#define NAK3 0x1a       /* revision 1, NAK(3) */

void v8bis_crd_init(v8bis_crd_t *d) { memset(d, 0, sizeof *d); d->n[1] = -V8B_CRD_HOP; }

/* share of the power pw of n samples at the tone of correlation m, F = 2 m /
 * (n pw) (1 for a pure tone): F > num / den */
static int share(int64_t m, int64_t pw, int n, int num, int den) { return m * 2 * den > pw * n * num; }

static int pair_in(int64_t pw, const int64_t *m, int n, int lenient)
{
    if (pw <= (int64_t)n * 2500) return 0;
    if (lenient) return share(m[0], pw, n, 1, 10) && share(m[1], pw, n, 1, 10);
    return share(m[0], pw, n, 1, 4) && share(m[1], pw, n, 1, 4) && share(m[0] + m[1], pw, n, 7, 10);
}

static void corr(const v8bis_crd_t *d, int w, int64_t *m)
{
    int k;
    for (k = 0; k < 3; k++) m[k] = (int64_t)d->re[w][k] * d->re[w][k] + (int64_t)d->im[w][k] * d->im[w][k];
}

/* a whole window w: where the detector goes; V8B_CRD_* */
static int crd_window(v8bis_crd_t *d, int w)
{
    int64_t m[3];
    int pair, f1900, quiet, r = V8B_CRD_NONE;
    corr(d, w, m);
    pair = pair_in(d->pw[w], m, V8B_CRD_BLOCK, 0);
    quiet = d->pw[w] <= CRD_MIN_PW;
    f1900 = !quiet && share(m[2], d->pw[w], V8B_CRD_BLOCK, 1, 2);
    d->pair_now = pair;
    switch (d->phase) {
    case 0:
        d->run = pair ? d->run + 1 : 0;
        d->run1900 = f1900 ? d->run1900 + 1 : 0;
        if (d->run >= V8B_CRD_SPAN) { d->phase = 1; d->miss = 0; r = V8B_CRD_TONE; }
        else if (d->run1900 >= V8B_CRD_1900_SPAN) { d->phase = 2; r = V8B_CRD_TONE; }
        break;
    case 1:
        /* the pair, or (muted by a gateway) silence, until its 1900 Hz */
        if (pair || quiet) { if (pair) d->miss = 0; }
        else if (f1900) d->phase = 2;
        else if (++d->miss > CRD_MISS) { d->phase = 0; d->run = d->run1900 = 0; }
        break;
    default:
        if (!f1900) { d->phase = 0; d->run = d->run1900 = 0; r = V8B_CRD_END; }
        break;
    }
    return r;
}

int v8bis_crd_tick(v8bis_crd_t *d, int16_t x)
{
    int k, w, r = V8B_CRD_NONE;
    for (w = 0; w < 2; w++) {
        if (d->n[w] < 0) continue;          /* (the second window, its first 5 ms) */
        for (k = 0; k < 3; k++) {
            d->re[w][k] += (x * COS(d->ph[k])) >> 15;
            d->im[w][k] += (x * SIN(d->ph[k])) >> 15;
        }
        d->pw[w] += (int32_t)x * x;
    }
    for (k = 0; k < 3; k++) d->ph[k] += crd_dph[k];
    for (w = 0; w < 2; w++) {
        if (++d->n[w] < V8B_CRD_BLOCK) continue;
        k = crd_window(d, w);
        if (k != V8B_CRD_NONE) r = k;
        d->n[w] = 0; d->pw[w] = 0;
        for (k = 0; k < 3; k++) d->re[w][k] = d->im[w][k] = 0;
    }
    return r;
}

/* At CRd's deadline: has it begun? A run of windows with its pair or its
 * 1900 Hz, or the further window under way (at least 2 ms of it) mostly
 * the two tones. */
static int crd_begun(const v8bis_crd_t *d)
{
    int64_t m[3];
    int w = d->n[0] >= d->n[1] ? 0 : 1;
    if (d->phase > 0 || d->run > 0 || d->run1900 > 0) return 1;
    if (d->n[w] < 16) return 0;
    corr(d, w, m);
    return pair_in(d->pw[w], m, d->n[w], 1);
}

void v8bis_init(v8bis_t *b, int16_t amp, int ns_form, int vers, int accept_v1)
{
    memset(b, 0, sizeof *b);
    b->state = V8B_SIL;
    b->amp = amp;
    b->a_dual = (int16_t)((amp * CRE_DUAL_Q15) >> 15);
    b->a_tone = (int16_t)((amp * CRE_TONE_Q15) >> 15);
    b->ns_form = ns_form;
    b->vers = v8bis_cl_versions(ns_form, vers);    /* as sent: NS7's 0x61 is version 1 alone */
    b->accept_v1 = accept_v1 != 0;
    b->ms_ver = -1;
    b->result = V8B_RES_NONE;
}

int v8bis_result(const v8bis_t *b) { return b->result; }

static void go(v8bis_t *b, v8b_state s) { b->state = s; b->t = 0; }

/* a message on V.21 channel 1, from its first bit */
static void send(v8bis_t *b, const uint8_t *o, int n)
{
    b->nbits = v8bis_frame(o, n, b->bits);
    b->pos = 0;
    v21mod_init(&b->mod, V21L_MARK, V21L_SPACE, 8000, 300, b->amp);
}

/* one sample of the message under way; 1 when its last bit is out */
static int send_tick(v8bis_t *b, int16_t *tx)
{
    int done;
    *tx = v21mod_tick(&b->mod, b->bits[b->pos], &done);
    return done && ++b->pos >= b->nbits;
}

static void listen_ms(v8bis_t *b)
{
    v21demod_init(&b->dem, V21H_MARK, V21H_SPACE, 8000, 300);
    b->squelch = v21demod_energy_of(&b->dem, SQUELCH_AMP);
    b->level = 1; b->clk = 0;
    v8bis_rx_init(&b->rx);
}

/* the MS receiver: line level, bit clock from the level's edges (each one
 * puts the decision half a bit later, where the demodulator's window lies
 * inside the bit), the frame receiver. Returns v8bis_rx_bit's result. */
static int listen_tick(v8bis_t *b, int16_t rx)
{
    int level = v21demod_tick(&b->dem, rx);
    if (b->dem.energy < b->squelch) level = 1;
    if (level != b->level) { b->level = level; b->clk = 4000; }
    b->clk += 300;
    if (b->clk < 8000) return 0;
    b->clk -= 8000;
    return v8bis_rx_bit(&b->rx, level, b->msg);
}

/* V.92 9.2.4.2: a QC2a on channel 2 during CRe or the wait for CRd ends
 * CRe and the exchange (V8B_RES_QC2A); 1 when it did. Any other frame or
 * bit there is no concern of these states: the receiver goes on */
static int qc2a_heard(v8bis_t *b, int16_t rx)
{
    int r = listen_tick(b, rx);
    if (r <= 0 || !v8bis_qc2a_parse(b->msg, r, &b->qc_wxyz, &b->qc_lapm)) return 0;
    b->result = V8B_RES_QC2A;
    go(b, V8B_DONE);
    return 1;
}

v8b_state v8bis_tick(v8bis_t *b, int16_t rx, int16_t *tx)
{
    int r;
    uint8_t o[V8B_MAXOCT];
    *tx = 0;
    b->t++;
    switch (b->state) {
    case V8B_SIL:
        if (b->t >= MS(V8B_SIL_MS)) { listen_ms(b); go(b, V8B_CRE); }
        break;
    case V8B_CRE:
        if (qc2a_heard(b, rx)) break;
        if (b->t <= MS(V8B_CRE_DUAL_MS)) {
            *tx = (int16_t)(((SIN(b->ph1) + SIN(b->ph2)) * b->a_dual) >> 15);
            b->ph1 += DPH(CRE_F1); b->ph2 += DPH(CRE_F2);
            if (b->t == MS(V8B_CRE_DUAL_MS)) b->ph1 = 0;
        } else {
            *tx = (int16_t)((SIN(b->ph1) * b->a_tone) >> 15);
            b->ph1 += DPH(CRE_F3);
        }
        if (b->t >= MS(V8B_CRE_DUAL_MS + V8B_CRE_TONE_MS)) { v8bis_crd_init(&b->crd); go(b, V8B_WAIT_CRD); }
        break;
    case V8B_WAIT_CRD:
        if (qc2a_heard(b, rx)) break;
        r = v8bis_crd_tick(&b->crd, rx);
        if (r == V8B_CRD_TONE) { go(b, V8B_CRD); break; }
        /* the deadline is for its pair to begin; begun, it is followed until
         * it is held or gone */
        if ((b->t == MS(V8B_CRD_DEADLINE_MS) && !crd_begun(&b->crd))
            || (b->t > MS(V8B_CRD_DEADLINE_MS) && (b->crd.n[0] == 0 || b->crd.n[1] == 0)
                && b->crd.run == 0 && b->crd.run1900 == 0)) {
            b->result = V8B_RES_NO_CRD;
            go(b, V8B_DONE);
        }
        break;
    case V8B_CRD:
        r = v8bis_crd_tick(&b->crd, rx);
        if (r == V8B_CRD_END) {
            /* it ended a block ago: the gap counts from there */
            go(b, V8B_GAP_CL); b->t = V8B_CRD_BLOCK;
        } else if (b->crd.phase == 0 || b->t >= MS(V8B_CRD_MAX_MS)) {
            b->result = V8B_RES_NO_CRD;
            go(b, V8B_DONE);
        }
        break;
    case V8B_GAP_CL:
        if (b->t >= MS(V8B_CL_GAP_MS)) {
            send(b, o, v8bis_cl_octets(b->ns_form, b->vers, o));
            b->cl_sent = 1;
            go(b, V8B_CL);
        }
        break;
    case V8B_CL:
        if (send_tick(b, tx)) { listen_ms(b); go(b, V8B_WAIT_MS); }
        break;
    case V8B_WAIT_MS:
        r = listen_tick(b, rx);
        if (r > 0 && (b->msg[0] & 15) == V8B_MSG_MS && v8bis_ms_is_k56(b->msg, r)) {
            b->ms_ver = v8bis_ms_version(b->msg, r);
            /* version 1 alone, offered among others: declined (9.5) unless
             * accept_v1; any other choice, ACK(1) (ruling C6) */
            if ((b->vers & V8B_VERS_1) && b->vers != V8B_VERS_1 && !b->accept_v1
                && v8bis_version_of(b->ms_ver) == 1)
                b->result = V8B_RES_DECLINED;
            else
                b->result = V8B_RES_AGREED;
            go(b, V8B_GAP_ACK);
        } else if (r > 0 && (b->ms_v8 = v8bis_ms_v8(b->msg, r)) != 0) {
            /* data, the modulation left to V.8 (V.8bis 9.7, 9.9.1): ACK(1)
             * when it asks for it, then V.8 as after an agreed MS */
            b->result = V8B_RES_V8;
            go(b, b->ms_v8 == 2 ? V8B_GAP_ACK : V8B_DONE);
        } else if (r < 0) {
            b->result = V8B_RES_NO_MS;             /* NAK(1) to an invalid frame (7.2.9, 9.8) */
            go(b, V8B_GAP_ACK);
        } else if (r > 0 || b->t >= MS(V8B_MS_WAIT_MS)) {
            b->result = V8B_RES_NO_MS;             /* another message, or none */
            go(b, V8B_DONE);
        }
        break;
    case V8B_GAP_ACK:
        if (b->t >= MS(V8B_ACK_GAP_MS)) {
            if (b->result == V8B_RES_AGREED || b->result == V8B_RES_V8) r = v8bis_ack1_octets(o);
            else { o[0] = b->result == V8B_RES_DECLINED ? NAK3 : NAK1; r = 1; }
            send(b, o, r);
            go(b, V8B_ACK);
        }
        break;
    case V8B_ACK:
        if (send_tick(b, tx)) go(b, V8B_DONE);
        break;
    case V8B_DONE:
        break;
    }
    return b->state;
}

/* ---- the responding station (0.8.0 C5: the K56flex client). See v8bis.h.
 * Nothing above is used but the message helpers of v8bismsg ---- */

#define CRD_F1 1529
#define CRD_F2 2225
#define CRD_F3 1900
static const uint32_t cre_dph[4] = { DPH(1375), DPH(2002), DPH(400), DPH(650) };
#define CRE_MIN_PW ((int64_t)V8B_CRD_BLOCK * 2500)      /* a window not silent (RMS above 50) */

static void cre_init(v8bis_cre_t *d) { memset(d, 0, sizeof *d); d->n[1] = -V8B_CRD_HOP; }

/* 1 when the share of the power pw of n samples at the tone of squared
 * correlation m is above num / den (F = 2 m / (n pw)) */
static int r_share(int64_t m, int64_t pw, int n, int num, int den) { return m * 2 * den > pw * n * num; }

/* a whole window: 1 when the initiating signal has just ended */
static int cre_window(v8bis_cre_t *d, int w)
{
    int64_t m[4];
    int k, pair, seg2, quiet;
    for (k = 0; k < 4; k++) m[k] = (int64_t)d->re[w][k] * d->re[w][k] + (int64_t)d->im[w][k] * d->im[w][k];
    quiet = d->pw[w] <= CRE_MIN_PW;
    pair = !quiet && r_share(m[0], d->pw[w], V8B_CRD_BLOCK, 1, 4) && r_share(m[1], d->pw[w], V8B_CRD_BLOCK, 1, 4)
           && r_share(m[0] + m[1], d->pw[w], V8B_CRD_BLOCK, 7, 10);
    seg2 = !quiet && (r_share(m[2], d->pw[w], V8B_CRD_BLOCK, 1, 2) || r_share(m[3], d->pw[w], V8B_CRD_BLOCK, 1, 2));
    switch (d->phase) {
    case 0:
        d->run = pair ? d->run + 1 : 0;
        if (d->run >= V8R_CRE_SPAN) { d->phase = 1; d->quiet = 0; }
        break;
    case 1:
        /* the pair, then its second segment; the windows across the step
         * between them hold both and are neither (V8R_CRE_MISS of them) */
        if (pair) { d->quiet = 0; d->miss = 0; }
        else if (seg2) { d->phase = 2; d->mre = m[3] > m[2]; }
        else if (quiet) { if (++d->quiet * V8B_CRD_HOP >= MS(V8R_SEG2_MS)) return 1; }
        else if (++d->miss > V8R_CRE_MISS) { d->phase = 0; d->run = 0; }      /* something else */
        break;
    default:
        if (!seg2) return 1;
        break;
    }
    return 0;
}

static int cre_tick(v8bis_cre_t *d, int16_t x)
{
    int k, w, r = 0;
    for (w = 0; w < 2; w++) {
        if (d->n[w] < 0) continue;
        for (k = 0; k < 4; k++) {
            d->re[w][k] += (x * COS(d->ph[k])) >> 15;
            d->im[w][k] += (x * SIN(d->ph[k])) >> 15;
        }
        d->pw[w] += (int32_t)x * x;
    }
    for (k = 0; k < 4; k++) d->ph[k] += cre_dph[k];
    for (w = 0; w < 2; w++) {
        if (++d->n[w] < V8B_CRD_BLOCK) continue;
        if (cre_window(d, w)) r = 1;
        d->n[w] = 0; d->pw[w] = 0;
        for (k = 0; k < 4; k++) d->re[w][k] = d->im[w][k] = 0;
    }
    return r;
}

void v8bisr_init(v8bisr_t *r, int16_t amp, int vers, int alaw)
{
    memset(r, 0, sizeof *r);
    r->amp = amp;
    r->vers = vers & V8B_VER_MASK;
    r->alaw = alaw != 0;
    r->cl_vers = -1;
    cre_init(&r->cre);
    r->state = V8R_LISTEN;
}

static void r_go(v8bisr_t *r, v8r_state s) { r->state = s; r->t = 0; }

/* listening on V.21 channel 1 (the initiator's), bit clock from the edges */
static void r_listen(v8bisr_t *r)
{
    v21demod_init(&r->dem, V21L_MARK, V21L_SPACE, 8000, 300);
    r->squelch = v21demod_energy_of(&r->dem, SQUELCH_AMP);
    r->level = 1; r->clk = 0;
    v8bis_rx_init(&r->rx);
}

static int r_listen_tick(v8bisr_t *r, int16_t rx)
{
    int level = v21demod_tick(&r->dem, rx);
    if (r->dem.energy < r->squelch) level = 1;
    if (level != r->level) { r->level = level; r->clk = 4000; }
    r->clk += 300;
    if (r->clk < 8000) return 0;
    r->clk -= 8000;
    return v8bis_rx_bit(&r->rx, level, r->msg);
}

v8r_state v8bisr_tick(v8bisr_t *r, int16_t rx, int16_t *tx)
{
    int n, done;
    *tx = 0;
    r->t++;
    switch (r->state) {
    case V8R_LISTEN:
    case V8R_SEG2:
        if (cre_tick(&r->cre, rx)) { r->mre = r->cre.mre; r_go(r, V8R_GAP_CRD); }
        else r->state = r->cre.phase > 0 ? V8R_SEG2 : V8R_LISTEN;
        break;
    case V8R_GAP_CRD:
        if (r->t >= MS(V8R_CRD_GAP_MS)) { r->ph1 = r->ph2 = 0; r_go(r, V8R_CRD); }
        break;
    case V8R_CRD:
        if (r->t <= MS(V8R_CRD_DUAL_MS)) {
            if (r->t > r->crd_mute) *tx = (int16_t)(((SIN(r->ph1) + SIN(r->ph2)) * (r->amp / 2)) >> 15);
            r->ph1 += DPH(CRD_F1); r->ph2 += DPH(CRD_F2);
            if (r->t == MS(V8R_CRD_DUAL_MS)) r->ph1 = 0;
        } else {
            *tx = (int16_t)((SIN(r->ph1) * r->amp) >> 15);
            r->ph1 += DPH(CRD_F3);
        }
        if (r->t >= MS(V8R_CRD_DUAL_MS + V8R_CRD_TONE_MS)) { r_listen(r); r_go(r, V8R_WAIT_CL); }
        break;
    case V8R_WAIT_CL:
        n = r_listen_tick(r, rx);
        if (n > 0 && (r->msg[0] & 15) == V8B_MSG_CL) {
            int common;
            r->cl_vers = v8bis_cl_version(r->msg, n);
            if (r->cl_vers < 0) { r->result = V8R_RES_NO_CL; r_go(r, V8R_DONE); break; }
            /* the highest version both offer; none: no MS ("Versions") */
            common = r->cl_vers & r->vers & V8B_VER_MASK;
            if (!common) { r->result = V8R_RES_NO_COMMON; r_go(r, V8R_DONE); break; }
            r->ms_ver = v8bis_version_of(common);
            r_go(r, V8R_GAP_MS);
        } else if (n != 0 || r->t >= MS(V8R_CL_WAIT_MS)) {
            r->result = V8R_RES_NO_CL;
            r_go(r, V8R_DONE);
        }
        break;
    case V8R_GAP_MS:
        if (r->t >= MS(V8R_MS_GAP_MS)) {
            uint8_t o[V8B_MAXOCT];
            r->nbits = v8bis_frame(o, v8bis_ms_octets(r->ms_ver, r->alaw, o), r->bits);
            r->pos = 0;
            v21mod_init(&r->mod, V21H_MARK, V21H_SPACE, 8000, 300, r->amp);
            r_go(r, V8R_MS);
        }
        break;
    case V8R_MS:
        *tx = v21mod_tick(&r->mod, r->bits[r->pos], &done);
        if (done && ++r->pos >= r->nbits) { r_listen(r); r_go(r, V8R_WAIT_ACK); }
        break;
    case V8R_WAIT_ACK:
        n = r_listen_tick(r, rx);
        if (n == 1 && (r->msg[0] & 15) == V8B_MSG_ACK1) { r->result = V8R_RES_AGREED; r_go(r, V8R_DONE); }
        else if (n == 1 && (r->msg[0] & 15) >= 8 && (r->msg[0] & 15) <= 11) {
            r->nak = r->msg[0]; r->result = V8R_RES_NAK; r_go(r, V8R_DONE);
        } else if (n != 0 || r->t >= MS(V8R_ACK_WAIT_MS)) {
            r->result = V8R_RES_NO_ACK;
            r_go(r, V8R_DONE);
        }
        break;
    case V8R_DONE:
        break;
    }
    return r->state;
}
