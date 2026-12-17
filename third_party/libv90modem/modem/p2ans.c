#include <stdio.h>
#include <stdlib.h>
/* V.34 Phase 2, answer modem. See p2ans.h and V.34 11.2.1.2. */
#include <string.h>
#include "p2ans.h"
#include "p2common.h"
#include "sintab.h"

#define TX_FLUSH 60             /* samples from the start of the last bit to its end on the line */
#define TX_DECAY 80             /* the shaped carrier-off ramp */
#define P2N_FLOOR_DB10 360      /* signal-dependent noise assumed: 36 dB below the signal */

/* x2's marker (docs/history/x2-facts.md "Phase 2 marker"): a 7-bit INFO
 * frame, 2 + 35 + 4 bits (RE (D-Modem); the 2 + 12 + 7 + 16 + 4 layout RE
 * (courier-emu), specification 5.1). The lead-in is courier-emu's two ones.
 * Body: bit 0 the carrier, bits 1..3 the first modulation index, 6 for x2
 * from an answering server (RE (courier-emu), 4.2 and 5.2); 4d from a
 * Courier, whose CRC is 24dd. */
#define X2_PAYLOAD (7 + 16)             /* the bits after the sync */
#define X2_INDEX_PCM 6
/* our INFO0a's bits 21-23 when x2 is offered: 4, bit 23 (in x2's reading
 * symmetric x2, spec 3.2; kept: x2-facts "Phase 2 marker"). A build may
 * set 0 (bit 24 alone: make test-x2-courier X2_INFO0A=24, Task 20's run);
 * never a library */
#ifndef P2N_X2_SR_DIFF
#define P2N_X2_SR_DIFF 4
#endif
#define X2_WINDOW MS(160 + 800)         /* from the start of our L1 to the start of the frame */
/* from the start of a frame (its lead-in) at our input to its DPSK_EV_FRAME:
 * 2 + 4 + 8 + 23 bits at 600 bit/s, and the receiver's own delay (5 ms,
 * test_p2ans) */
#define X2_FRAME_SPAN ((2 + 4 + 8 + X2_PAYLOAD) * 40 / 3 + 40)

/* K56flex's INFO1 frequency offset (k56-facts.md "Phase 2"): INFO1c's from a
 * client that takes K56flex up (mu-law, its codec check passed), and ours in
 * INFO1a: 1 | law << 2 | x << 3 with mu-law and x = 0 */
#define K56_INFO1_FLAG 0x001
/* the same on an A-law line (spec K7; k56-facts.md "Phase 2"): INFO1c
 * 0x009 (bit 3, its law A), INFO1a 0x005 (bit 2: A-law), as the real A-law
 * server's and Gough Lui's client's */
#define K56_INFO1C_ALAW 0x009
#define K56_INFO1A_ALAW 0x005

int p2ans_x2_info_frame(uint8_t marker7, uint8_t *bits)
{
    static const uint8_t sync[8] = { 0, 1, 1, 1, 0, 0, 1, 0 };
    uint16_t crc;
    int n = 0, k;
    bits[n++] = 1; bits[n++] = 1;
    for (k = 0; k < 4; k++) bits[n++] = 1;
    for (k = 0; k < 8; k++) bits[n++] = sync[k];
    for (k = 0; k < 7; k++) bits[n++] = (uint8_t)((marker7 >> k) & 1);
    crc = info_crc(bits + n - 7, 7);
    for (k = 0; k < 16; k++) bits[n++] = (uint8_t)((crc >> k) & 1);
    for (k = 0; k < 4; k++) bits[n++] = 1;
    return n;
}

int p2ans_k56_nudge(int off)
{
    if (((unsigned)off & 3) != 1) return off;   /* (two's complement bits, as INFO1a carries them) */
    return off > 0 ? off - 1 : off + 1;
}

int v34_symbol_rate(int idx) { return idx >= 0 && idx <= 5 ? p2_sr[idx] : 0; }

void v34_carrier(int idx, int hi, int *num, int *den)
{
    if (idx < 0 || idx > 5) idx = 0;
    *num = p2_car[idx][hi ? 1 : 0][0]; *den = p2_car[idx][hi ? 1 : 0][1];
}

/* Lab tracing only.  The state-machine probes used to append to a fixed
 * /tmp path, which a shipped engine must never do: they now open the file
 * named by RW_DSP_PROBE_LOG, and return NULL when that variable is absent.
 * Every call site already tests the handle, so with the variable unset a
 * probe costs nothing. */
static FILE *rw_probe_open(void)
{
    const char *path = getenv("RW_DSP_PROBE_LOG");
    return path ? fopen(path, "a") : NULL;
}

#define NPROBE(tag) do { FILE *pf = rw_probe_open(); \
    if (pf) { fprintf(pf, "W10 " tag " now=%d t=%d tb=%d rtd=%d tries=%d\n", \
        (int)p->now, (int)p->t, (int)p->tone_b_at, (int)p->rtd, (int)p->info1a_tries); fclose(pf); } } while (0)

static void go(p2ans_t *p, p2ans_state s) {  p->state = s; p->t = 0; }

/* ---- spec K5: is a Tone B reversal followed by silence? ---- */

#define REV_DPH 0x26666666u     /* 1200 / 8000 of a turn */

static void rev_reset(p2ans_t *p)
{
    int32_t tb_from = p->pr.rev.tb_from;
    memset(&p->pr.rev, 0, sizeof p->pr.rev);
    p->pr.rev.tb_from = tb_from;
}

/* into INFO0 other than by a repeated INFO0c (the probing analyser may have
 * been in pr): no wait for Tone B afresh */
static void rev_clear(p2ans_t *p)
{
    memset(&p->pr.rev, 0, sizeof p->pr.rev);
    p->pr.rev.tb_from = INT32_MIN / 2;
}

/* one sample into the 1200 Hz block; its power when it completes, else -1 */
static int64_t rev_block(p2ans_t *p, int16_t x)
{
    p2n_rev_t *r = &p->pr.rev;
    int64_t pw;
    if (r->n < 0) { r->n++; r->ph += REV_DPH; return -1; }     /* (a block to begin later) */
    r->re += ((int32_t)x * sintab[((r->ph >> 22) + SIN_N / 4) & SIN_MASK]) >> 15;
    r->im += ((int32_t)x * sintab[(r->ph >> 22) & SIN_MASK]) >> 15;
    r->ph += REV_DPH;
    if (++r->n < P2N_REV_BLK) return -1;
    pw = (int64_t)r->re * r->re + (int64_t)r->im * r->im;
    r->re = r->im = r->n = 0;
    return pw;
}

static void fail(p2ans_t *p, int why)
{
    
    p->error = why; dpsktx_off(&p->tx); p->probing = 0; go(p, P2N_FAILED);
}

static void send_info0a(p2ans_t *p, int ack)
{
    info0_t i;
    uint8_t bits[INFO_MAX_BITS];
    int n;
    memset(&i, 0, sizeof i);
    /* Table 14: no 2743 / 2800; 3429, and our transmitter may send it,
     * when the mask has it (bits 14 and 19, 0.8.0 F19); both carriers at
     * 3000 and 3200; the transmitter can reduce its power; one symbol rate
     * for both directions; up to 1664 points; internal transmit clock */
    i.lo3000 = i.hi3000 = i.lo3200 = i.hi3200 = 1;
    i.sr3429 = i.allow3429 = (uint8_t)((p->cfg.sr_mask & P2N_SR_3429) != 0);
    i.pwr_reduce = 1;
    i.max_sr_diff = 0;
    i.c1664 = 1;
    /* x2: bit 23 (max_sr_diff = 4 of bits 21..23) and bit 24 (cme); the
     * Courier takes either for an x2 server (x2-facts.md "Phase 2 marker":
     * our disassembly of IDSDL302.ROM; 4, not the I-modem's 6, as V.34 allows
     * 0..5 there) */
    if (p->cfg.x2) { i.max_sr_diff = P2N_X2_SR_DIFF; i.cme = 1; }
    /* A-law x2 (spec X4): bit 21 too, the I-modem's A-law capability bit
     * (max_sr_diff 5 in V.34's reading) */
    if (p->cfg.x2 == 2) i.max_sr_diff |= 1;
    i.ack = (uint8_t)ack;
    n = info0a_build(&i, bits);
    dpsktx_send(&p->tx, bits, n);
    p->tone_since = -1;
    p->n_info0a++;
}

static void common_init(p2ans_t *p, const p2ans_cfg *cfg)
{
    memset(p, 0, sizeof *p);
    p->cfg = *cfg;
    if (!p->cfg.sr_mask) p->cfg.sr_mask = P2N_SR_DEFAULT;
    /* x2 offered: 3429 as without it (0.8.2; 0.8.0 F19 left it out). Our
     * INFO0a goes before we can know whether the caller is an x2 client
     * (its CM offers V.34 and no PCM, as any V.34 caller's does), so it
     * says 3429 for the caller that turns out to be a V.34 modem. The
     * Courier's x2 server test reads bits 23 and 24 of it, and the
     * I-modem's own INFO0a has 14 and 19 set (x2-facts.md "Phase 2
     * marker"); an x2 client sends its marker, not INFO1c, so the choice
     * in decide() is a V.34 caller's alone and x2's 3200 baud upstream
     * (the marker's index 4) is untouched. The opt-out's mask
     * (V90M_OPT_V34_NO_3429) leaves INFO0a as before, bits 14 and 19 0. */
    p->state = P2N_INFO0; p->error = P2N_OK;
    dpsktx_init(&p->tx, DPSK_FC_A, cfg->level, 1);
    dpskrx_init(&p->rx, DPSK_FC_B);
    dpskrx_expect(&p->rx, INFO_PAYLOAD(INFO0A_BITS));   /* INFO0c: Table 14, 49 bits */
    probetx_init(&p->ptx, cfg->level);
    rev_clear(p);                   /* (pr: the analyser is set up again before L1) */
    p->tone_since = -1;
    p->x2_marker = -1; p->x2_until = -1;
    p->x2_hunt = cfg->x2;
}

/* the marker receiver stops: the hunt is INFO0c's again, as without x2 */
static void x2_stop(p2ans_t *p)
{
    if (p->x2_until < 0) return;
    p->x2_until = -1;
    dpskrx_expect(&p->rx, INFO_PAYLOAD(INFO0A_BITS));
}

/* While our L1 / L2 run (and the tones after them), the x2 client's marker:
 * a frame that checks out (fill 1111 before the sync), 6 in bits 1..3, within the window. Returns 1
 * when it is there. */
static int x2_marker(p2ans_t *p, int ev)
{
    int k, m = 0;
    if (p->x2_until < 0) return 0;
    /* a frame that began by the deadline may end after it */
    if (p->now > p->x2_until + X2_FRAME_SPAN) { x2_stop(p); return 0; }
    if (!(ev & DPSK_EV_FRAME) || p->now - X2_FRAME_SPAN > p->x2_until) return 0;
    for (k = 0; k < 7; k++) m |= p->rx.frame[k] << k;
    if (((m >> 1) & 7) != X2_INDEX_PCM) return 0;
    if (p->rx.fill != 0xf) return 0;        /* the frame's fill, 1111 (p2ans_x2_info_frame) */
    p->x2_marker = m;
    p->x2_until = -1;
    dpsktx_off(&p->tx); p->probing = 0;
    go(p, P2N_X2);
    return 1;
}

void p2ans_init(p2ans_t *p, const p2ans_cfg *cfg)
{
    common_init(p, cfg);
    send_info0a(p, 0);
}

void p2ans_init_retrain(p2ans_t *p, const p2ans_cfg *cfg, const info0_t *info0c)
{
    common_init(p, cfg);
    p->x2_hunt = 0;                 /* the marker comes in the first Phase 2 only */
    p->info0c = *info0c;
    p->got0c = 1;
    dpsktx_on(&p->tx);
}

/* a retrain we begin ourselves (11.5.2.1): silence, then as the retrain entry */
static void self_retrain(p2ans_t *p, int why)
{
    x2_stop(p);
    p->x2_hunt = 0;                 /* the marker comes in the first Phase 2 only */
    if (p->retrains >= P2N_MAX_RETRAINS) { fail(p, why); return; }
    p->retrains++;
    p->t_x = 0;                     /* a new exchange */
    dpsktx_off(&p->tx);
    p->probing = 0;
    go(p, P2N_RT_SILENCE);
}

/* back to 11.2.1.2.3: Tone A, and the reversal once Tone B is there */
static void restart_tones(p2ans_t *p)
{
    p->restarts++;
    p->t_x = 0;                     /* counted: the exchange begins again */
    p->probing = 0;
    dpsktx_on(&p->tx);
    /* (L2 unanswered comes 760 ms after our L1 began, before the marker's
     * time is up: the INFO0c hunt comes back when it is, x2_stop) */
    if (p->x2_until < 0) dpskrx_expect(&p->rx, INFO_PAYLOAD(INFO0A_BITS));
    p->tone_since = -1;
    rev_clear(p);
    go(p, P2N_INFO0);
}

/* What a linear equaliser makes of the band lo..hi Hz, from the per-tone
 * SNRs: 1 / mean(1 / (1 + SNR)), in 0.1 dB. A tone half a spacing outside
 * the band still counts: it is the nearest witness of the band edge. The
 * probing tones stand 150 Hz apart and the analyser's noise band is 50 Hz,
 * so a signal that fills s Hz with the same power has 21 * 50 / s of the
 * per-tone SNR. */
static int band_snr(const p2ans_t *p, int fc, int s)
{
    int m, n = 0, corr;
    int64_t sum = 0;
    for (m = 1; m <= PROBE_NBIN; m++) {
        if (!probe_has_tone(m) || 150 * m < fc - s / 2 - 75 || 150 * m > fc + s / 2 + 75) continue;
        sum += ((int64_t)1 << 40) / (1 + db10_lin(p->snr[m]));
        n++;
    }
    if (!n || sum < 1) return 0;
    corr = probe_db10(1050, s);
    return probe_db10((int64_t)n << 40, sum) + corr;
}

/* INFO1c is in: choose, and build INFO1a (Table 16). Returns 0, or -1 when
 * no symbol rate is left. */
static int decide(p2ans_t *p)
{
    int m, k, best = -1, best_score = -1, best_fine = -1, best_hi = 0, best_snr = 0, best_rate = 0;
    int cap = p->info0c.c1664 ? 14 : 12;    /* Table 16 note */
    /* a K56flex client taking it up: INFO1c's offset is its flag (cfg.k56) */
    int k56_up = p->cfg.k56 && p->info1c.freq_off == ((p->cfg.k56 & 3) == 2 ? K56_INFO1C_ALAW : K56_INFO1_FLAG);

    int64_t ptot = 0;

    for (m = 1; m <= PROBE_NBIN; m++) {
        p->snr[m] = probe_has_tone(m) ? proberx_snr(&p->pr.prx, m) : 0;
        p->rx_level[m] = proberx_level(&p->pr.prx, m);
        if (probe_has_tone(m)) ptot += (int64_t)p->rx_level[m] * p->rx_level[m];
    }
    /* What the analyser cannot see: noise that follows the signal (the
     * quantisation of a G.711 codec, the residue of our own receiver)
     * repeats with the periodic probing signal and counts as tone. Taken as
     * P2N_FLOOR_DB10 below the whole received signal, spread evenly over
     * 4 kHz; in the analyser's 50 Hz that is 80 times less. On a line that
     * tilts, the weak tones are then as poor as they will be in data mode. */
    for (m = 1; m <= PROBE_NBIN; m++) {
        int lim;
        if (!probe_has_tone(m) || ptot <= 0) continue;
        lim = probe_db10((int64_t)p->rx_level[m] * p->rx_level[m] * 80, ptot) + P2N_FLOOR_DB10;
        if (lim < 0) lim = 0;
        if (p->snr[m] > lim) p->snr[m] = lim;
    }
    for (k = 5; k >= 0; k--) {
        int c, hi_ok[2], snr = -1, hi = 0, rate, top, fine, score;
        if (!((p->cfg.sr_mask >> k) & 1) || (k != 0 && k != 3 && k != 4 && k != 5)) continue;
        /* a client taking K56flex up (INFO1c's flag): its upstream is 3200
         * baud and nothing else (k56-facts.md "Phase 2"), so 3429 is not
         * chosen over it, whatever the probing says (0.8.0 F19) */
        if (k == 5 && k56_up) continue;
        /* a K56flex retrain (P2N_K56_KEEP) whose INFO1c asks for K56flex
         * again: 3200 baud or nothing. There is no way back to V.34 from
         * there, and the first training ran at 3200 on this line; a probing
         * measured through a slip of a packet bearer's stream (an SNR of
         * 10 dB for 37) took 2400 and so ended the call */
        if ((p->cfg.k56 & P2N_K56_KEEP) && k != 4 && k56_up) continue;
        if (p->info1c.sr[k].max_rate == 0) continue;        /* "the symbol rate cannot be used" */
        /* which carriers the caller can transmit (INFO0c bits 15:18; both at
         * 2400). 3429 (one symbol rate both ways): the caller supports it
         * and may send it (bits 14 and 19), on its one carrier (Table 2) */
        hi_ok[0] = k == 3 ? p->info0c.lo3000 : k == 4 ? p->info0c.lo3200
                 : k == 5 ? p->info0c.sr3429 && p->info0c.allow3429 : 1;
        hi_ok[1] = k == 3 ? p->info0c.hi3000 : k == 4 ? p->info0c.hi3200 : k == 5 ? 0 : 1;
        if (!hi_ok[0] && !hi_ok[1]) continue;
        for (c = 0; c < 2; c++) {
            int v;
            if (!hi_ok[c]) continue;
            v = band_snr(p, p2_sr[k] * p2_car[k][c][0] / p2_car[k][c][1], p2_sr[k]);
            /* the high carrier must be better by 1 dB to be chosen */
            if (snr < 0 || v > snr + 10) { snr = v; hi = c; }
        }
        /* 9 dB for the first bit, 3 dB for each further bit per symbol */
        fine = (int)((int64_t)(snr - 90) * p2_sr[k] * 16 / (30 * 2400));
        rate = fine >> 4;
        top = p2_top[k] < cap ? p2_top[k] : cap;
        if (p->cfg.max_rate && top > p->cfg.max_rate / 2400) top = p->cfg.max_rate / 2400;
        if (rate > top) rate = top;
        if (rate < 1) rate = 1;
        /* throughput of the two directions together; on a tie the symbol
         * rate with more in hand (what the rate would be without the caps),
         * then the higher symbol rate */
        score = rate + p->info1c.sr[k].max_rate;
        if (score > best_score || (score == best_score && fine > best_fine)) {
            best_score = score; best_fine = fine;
            best = k; best_hi = hi; best_snr = snr; best_rate = rate;
        }
    }
    if (best < 0) return -1;

    p->sym_idx = best; p->sym_rate = p2_sr[best];
    p->rx_hi_carrier = best_hi; p->rx_snr_db10 = best_snr;
    p->tx_hi_carrier = p->info1c.sr[best].hi_carrier;
    p->tx_preemph = p->info1c.sr[best].preemph > 10 ? 0 : p->info1c.sr[best].preemph;
    p->tx_pwr_red = p->info1c.min_pwr_red;
    p->md_len = p->info1c.md_len;

    memset(&p->info1a, 0, sizeof p->info1a);
    p->info1a.v90 = 0;
    p->info1a.min_pwr_red = 0; p->info1a.add_pwr_red = 0;
    p->info1a.md_len = 0;                           /* we send no MD */
    p->info1a.hi_carrier = (uint8_t)best_hi;
    p->info1a.preemph = 0;
    p->info1a.max_rate = (uint8_t)best_rate;
    p->info1a.up_sr = (uint8_t)best;                /* bits 34:36: answer -> call */
    p->info1a.down_sr = (uint8_t)best;              /* bits 37:39: call -> answer */
    p->info1a.freq_off = (int16_t)proberx_freq_off(&p->pr.prx);
    if (p->cfg.k56) {
        /* K56flex agreed (k56 design, decision 6): the flag when INFO1c says
         * the client takes it up and its upstream is to be 3200 baud, the
         * only rate it is seen at; else plain V.34, the offset kept off the
         * flag's pattern */
        if (p->info1c.freq_off == ((p->cfg.k56 & 3) == 2 ? K56_INFO1C_ALAW : K56_INFO1_FLAG) && best == 4) {
            p->info1a.freq_off = (p->cfg.k56 & 3) == 2 ? K56_INFO1A_ALAW : K56_INFO1_FLAG;
            p->k56 = 1;
        } else {
            p->info1a.freq_off = (int16_t)p2ans_k56_nudge(p->info1a.freq_off);
        }
    }
    return 0;
}

int16_t p2ans_tick(p2ans_t *p, int16_t x)
{
    int ev = dpskrx_tick(&p->rx, x);
    int32_t out;
    int live = p->state != P2N_DONE && p->state != P2N_FAILED && p->state != P2N_X2 && p->state != P2N_K56;

    /* the exchange as a whole (spec D5): a repeated INFO0c takes
     * WAIT_BREV1 back to INFO0, whose own limit starts again */
    if (live && p->t_x >= MS(P2N_EXCHANGE_MS)) fail(p, P2N_ERR_TIME);

    /* x2: from our L1 until the caller's L1 / L2 are analysed (or Tone A
     * again after an unanswered L2). The frames the receiver finds meanwhile
     * are the marker's length: nothing for the V.34 states to look at. */
    if (p->x2_until >= 0) {
        if (p->state == P2N_L1 || p->state == P2N_L2 || p->state == P2N_TONE50 || p->state == P2N_REV_TAIL
            || p->state == P2N_WAIT_BREV2 || p->state == P2N_PROBE_RX || p->state == P2N_INFO0) {
            if (x2_marker(p, ev)) ev = 0;
            ev &= ~DPSK_EV_FRAME;
        } else {
            x2_stop(p);
        }
    }

    switch (p->state) {
    case P2N_INFO0:
        if (ev & DPSK_EV_FRAME) {
            int again = p->got0c;
            info0a_parse(p->rx.frame, &p->info0c);
            p->got0c = 1;
            /* a repeated INFO0c without the acknowledge bit: the caller has not got ours */
            p->resend = (again && !p->info0c.ack);
            if (again) p->pr.rev.tb_from = p->now;     /* Tone B afresh (11.2.2.2.1; K5) */
        }
        if (!dpsktx_busy(&p->tx)) {
            if (p->tone_since < 0) p->tone_since = p->now;
            /* The caller's Tone B comes in ~71 ms fragments between its
               INFO0c resends; an INFO1c burst is ~46 ms. 60 ms separates a
               real Tone B from a data burst at the wrong phase. */
            if ((p->got0c && p->rx.steady >= MS(60) && p->now - p->tone_since >= MS(500) + TX_FLUSH
                       && p->now - p->pr.rev.tb_from >= TONE_SEEN) || p->rx.steady >= MS(250)) {
                /* 11.2.1.2.3: Tone B is there (after a repeated INFO0c,
                 * heard afresh since it ended: 11.2.2.2.1, spec K5), Tone A
                 * has run for 50 ms */
                dpsktx_reverse(&p->tx);
                p->a_rev_line = p->now + DPSK_TX_DELAY;
                rev_reset(p);
                go(p, P2N_WAIT_BREV1);
            } else if (p->resend || (!p->got0c && p->rx.steady >= MS(50))) {
                send_info0a(p, p->got0c);           /* 11.2.2.2.1 */
                p->resend = 0;
            }
        }
        if ((p->t & 8191) == 0) { FILE *pf = rw_probe_open(); if (pf) { fprintf(pf, "t=%d g0c=%d steady=%d ts=%d tb=%d busy=%d\n", (int)p->t, p->got0c, (int)p->rx.steady, (int)p->tone_since, (int)p->pr.rev.tb_from, dpsktx_busy(&p->tx)); fclose(pf); } }
        if (p->t > MS(400000)) fail(p, p->got0c ? P2N_ERR_REV : P2N_ERR_INFO0);
        break;

    case P2N_REV_CHECK:
    case P2N_WAIT_BREV1: {
        p2n_rev_t *r = &p->pr.rev;
        int64_t pw = rev_block(p, x);
        if (pw >= 0) {
            if (p->state == P2N_WAIT_BREV1) {
                r->blk[r->bi] = pw; r->blk_end[r->bi] = p->now;
                r->bi = (r->bi + 1) % P2N_REV_NBLK;
            } else if (p->now >= r->chk_from + P2N_REV_BLK - 1) {
                r->chk += pw; r->chk_n++;
            }
        }
        if (ev & DPSK_EV_FRAME) {                   /* a repeated INFO0c */
            info0a_parse(p->rx.frame, &p->info0c);
            p->resend = !p->info0c.ack;
            p->tone_since = p->now;
            r->tb_from = p->now;                    /* Tone B afresh (11.2.2.2.1; K5) */
            go(p, P2N_INFO0);
        } else if (p->state == P2N_REV_CHECK) {
            /* the window's last block ends the sample before our reversal:
             * the caller's line silent (below 1 / P2N_REV_RATIO of Tone B),
             * it was its reversal, ours goes out at act_at as without the
             * check; else not a reversal (a repeated INFO0c's burst: spec
             * K5), Tone A goes on and the frame is awaited */
            if (p->now == p->act_at - 1) {
                if (r->chk_n && r->chk * P2N_REV_RATIO > r->tb_pow * r->chk_n) {
                    go(p, P2N_WAIT_BREV1);
                    rev_reset(p);
                } else {
                    go(p, P2N_REPLY);
                }
            }
        } else if (ev & DPSK_EV_REVERSAL) {
            /* 11.2.1.2.4, .5: the round trip, and our reversal 40 ms after
             * the caller's was at the line terminals */
            int32_t line = p->now - DPSK_RX_REV_DELAY, w, k;
            p->rtd = line - p->a_rev_line - TURN - p->cfg.io_delay;
            if (p->rtd < 0) p->rtd = 0;
            /* A burst-glutted packet path reports multi-second echo delays;
             * the dance timers only need the real line time (0.2-1 s). A
             * 7.3 s estimate made the INFO1c fallback a 27 s wait and the
             * caller's window closed first (dial 87 probe). */
            if (p->rtd > MS(2000)) p->rtd = MS(2000);
            p->act_at = line + TURN - DPSK_TX_DELAY - p->cfg.io_delay;
            /* spec K5 (V.34 11.2.1.1.3): the caller holds Tone B 10 ms
             * after its reversal, then is silent. Its power from 12 ms
             * after the reversal to our own (40 ms after it: decided
             * before, so our timing does not move; the spec measures 40 ms
             * after) against Tone B's in the last block before it. A
             * window under one block (5 ms: a large io_delay) or no block
             * of Tone B: taken at once, as before the check */
            r->rev_line = line;
            r->tb_pow = 0;
            for (k = 0; k < P2N_REV_NBLK; k++)
                if (r->blk[k] && r->blk_end[k] < line - 8 && (!r->tb_pow || r->blk_end[k] > r->chk_from)) {
                    r->tb_pow = r->blk[k]; r->chk_from = r->blk_end[k];
                }
            w = (p->act_at - 1) - (line + MS(12)) + 1;
            if (w < P2N_REV_BLK || !r->tb_pow || p->act_at - 1 <= p->now) {
                go(p, P2N_REPLY);
            } else {
                /* whole blocks ending at act_at - 1, at most two */
                int nb = w / P2N_REV_BLK > 2 ? 2 : w / P2N_REV_BLK;
                r->chk_from = p->act_at - nb * P2N_REV_BLK;
                r->chk = 0; r->chk_n = 0;
                r->re = r->im = 0;
                r->n = -(int32_t)(r->chk_from - p->now - 1);    /* the block starts at chk_from */
                go(p, P2N_REV_CHECK);
            }
        } else if (p->t > MS(10000)) {
            if (p->restarts >= 400) fail(p, P2N_ERR_REV);
            else restart_tones(p);                  /* 11.2.2.2.2 */
        }
        break;
    }

    case P2N_REPLY:
        if (REV_DUE(p)) {
            dpsktx_reverse(&p->tx);
            p->act_at = p->now;
        }
        if (p->now == p->act_at + TAIL && p->t > 0) dpsktx_off(&p->tx);
        if (p->now == p->act_at + TAIL + DPSK_TX_DELAY && p->t > 0) {
            probetx_init(&p->ptx, p->cfg.level);
            proberx_init(&p->pr.prx);
            p->tone_blocks = 0;
            p->probing = 1;
            if (p->x2_hunt) {
                /* the marker begins 170 to 260 ms after the start of our L1;
                 * accepted until 800 ms after its end (x2-facts.md) */
                p->x2_until = p->now + X2_WINDOW;
                dpskrx_expect(&p->rx, X2_PAYLOAD);
            }
            go(p, P2N_L1);
        }
        break;

    case P2N_L1:
        (void)tone_under_probe(&p->pr.prx, &p->tone_blocks, x, 8);
        /* one sample longer than P2D_L1's: kept (p2common.h) */
        if (p->t >= MS(160)) { p->probing = 2; p->tone_blocks = 0; go(p, P2N_L2); }
        break;

    case P2N_L2:
        if (tone_under_probe(&p->pr.prx, &p->tone_blocks, x, 8)) {            /* 11.2.1.2.6 */
            p->probing = 0;
            p->tone_b_at = p->now;
            dpsktx_on(&p->tx);
            go(p, P2N_TONE50);
        } else if (p->t > MS(8000) + p->rtd) {
            if (p->restarts >= 400) fail(p, P2N_ERR_REV);
            else restart_tones(p);                  /* 11.2.2.2.3 */
        }
        break;

    case P2N_TONE50:
        if (p->t == MS(50) + DPSK_TX_DELAY) { dpsktx_reverse(&p->tx); go(p, P2N_REV_TAIL); }
        break;

    case P2N_REV_TAIL:
        if (p->t == TAIL) { dpsktx_off(&p->tx); go(p, P2N_WAIT_BREV2); }
        break;

    case P2N_WAIT_BREV2:
        if (ev & DPSK_EV_REVERSAL) {
            /* 11.2.1.2.7, .8: Tone B runs 10 ms on, then L1 for 160 ms, then L2 */
            p->probe_from = p->now - DPSK_RX_REV_DELAY + TAIL + MS(160) + MS(10);
            proberx_init(&p->pr.prx);
            go(p, P2N_PROBE_RX);
        } else if (p->now - p->tone_b_at > MS(12000) + 2 * p->rtd) {
            /* 11.2.2.2.4 says retrain, but over a packet bearer the caller's
               109-bit INFO1c often never survives while our short INFO0a
               does. Answer from our own probing plus a default proposal set:
               the caller validates the result against the INFO1c it sent
               itself, and INFO1a goes on the direction that works. */
            uint8_t bits[INFO_MAX_BITS];
            int k, n;
            for (k = 0; k < 6; k++) {
                p->info1c.sr[k].max_rate = p2_top[k];
                p->info1c.sr[k].hi_carrier = 1;
                p->info1c.sr[k].preemph = 0;
            }
            p->info1c.min_pwr_red = 0;
            p->info1c.md_len = 0;
            p->info1c.freq_off = 0;
            /* the probe-signature INFO0c detection sets got0c but can leave
               the parsed capability fields empty: assume the caller's default
               menu (its real INFO0c would say exactly this) */
            if (!p->info0c.lo3000 && !p->info0c.sr3429) {
                p->info0c.lo3000 = p->info0c.hi3000 = 1;
                p->info0c.lo3200 = p->info0c.hi3200 = 1;
                p->info0c.sr3429 = p->info0c.allow3429 = 1;
                p->info0c.c1664 = 1;
            }
            if (decide(p) != 0) {
                /* last resort: a plain 3429 answer; the caller validates it
                   against the proposals it sent itself */
                memset(&p->info1a, 0, sizeof p->info1a);
                p->info1a.max_rate = 12;
                p->info1a.up_sr = p->info1a.down_sr = 5;
                p->sym_idx = 5; p->sym_rate = p2_sr[5];
            }
            n = info1a_build(&p->info1a, bits);
            dpsktx_send(&p->tx, bits, n);
            p->info1a_tries = 6; p->info1a_synth = 1;
            go(p, P2N_INFO1A);
        }
        break;

    case P2N_PROBE_RX:
        if (p->now >= p->probe_from) {
            proberx_tick(&p->pr.prx, x);
            if (p->pr.prx.nblk >= PROBE_BLOCKS) {
                p->x2_until = -1;
                dpskrx_expect(&p->rx, INFO_PAYLOAD(INFO1D_BITS));   /* INFO1c: Table 15, 109 bits */
                dpsktx_on(&p->tx);
                go(p, P2N_WAIT_INFO1C);
            }
        }
        break;

    case P2N_WAIT_INFO1C:
        if (ev & DPSK_EV_FRAME) {                   /* 11.2.1.2.9 */
            uint8_t bits[INFO_MAX_BITS];
            int n;
            info1d_parse(p->rx.frame, &p->info1c);
            if (decide(p) != 0) { fail(p, P2N_ERR_NO_RATE); break; }
            n = info1a_build(&p->info1a, bits);
            dpsktx_send(&p->tx, bits, n);
            p->info1a_tries = 1; p->info1a_bursts = 0; p->info1a_synth = 0;
            go(p, P2N_INFO1A);
        }
        if ((p->t & 8191) == 0) { FILE *pf = rw_probe_open(); if (pf) { fprintf(pf, "W9 t=%d now=%d tb=%d rtd=%d diff=%d th=%d\n", (int)p->t, (int)p->now, (int)p->tone_b_at, (int)p->rtd, (int)(p->now - p->tone_b_at), (int)(MS(12000) + 2*p->rtd)); fclose(pf); } }
        if (0) { /* probe-only */ }
        else if (p->now - p->tone_b_at > MS(12000) + 2 * p->rtd) {
            /* The caller's long INFO1c often never survives a packet bearer.
            /* Timer centred on the caller's INFO1c resend window (its dance
               +9..+13.5 s vs our tone_b_at +2.2 s, skews by the call setup).
               Answer from our probing plus defaults: the caller validates the
               result against the INFO1c it sent itself. */
            uint8_t bits[INFO_MAX_BITS];
            int k, n;
            for (k = 0; k < 6; k++) {
                p->info1c.sr[k].max_rate = p2_top[k];
                p->info1c.sr[k].hi_carrier = 1;
                p->info1c.sr[k].preemph = 0;
            }
            p->info1c.min_pwr_red = 0; p->info1c.md_len = 0; p->info1c.freq_off = 0;
            if (!p->info0c.lo3000 && !p->info0c.sr3429) {
                p->info0c.lo3000 = p->info0c.hi3000 = 1;
                p->info0c.lo3200 = p->info0c.hi3200 = 1;
                p->info0c.sr3429 = p->info0c.allow3429 = 1;
                p->info0c.c1664 = 1;
            }
            if (decide(p) != 0) {
                memset(&p->info1a, 0, sizeof p->info1a);
                p->info1a.max_rate = 12;
                p->info1a.up_sr = p->info1a.down_sr = 5;
                p->sym_idx = 5; p->sym_rate = p2_sr[5];
            }
            n = info1a_build(&p->info1a, bits);
            NPROBE("burst");
            dpsktx_send(&p->tx, bits, n);
            p->info1a_tries = 6; p->info1a_synth = 1;
            go(p, P2N_INFO1A);
        }
        break;

    case P2N_INFO1A:
        if (dpsktx_busy(&p->tx)) p->t = 0;
        else if (p->info1a_lead && p->t >= MS(120)) {
            /* carrier has been up 120 ms: the frame now goes out on a tone
               lead, which is what lets the far end's framer lock onto it */
            uint8_t rb[INFO_MAX_BITS];
            int rn;
            p->info1a_lead = 0;
            p->info1a_tries--;
            NPROBE("copy");
            rn = info1a_build(&p->info1a, rb);
            dpsktx_send(&p->tx, rb, rn);
            p->t = 0;
        }
        else if (p->t == TX_FLUSH && !p->info1a_lead) dpsktx_off(&p->tx);
        else if (p->info1a_synth && p->info1a_tries > 1
                 && p->t >= TX_FLUSH + TX_DECAY + MS(450)) {
            /* A damaged bearer gives the caller a marginal 70-bit frame to
               catch; answer again, briefly, so it lands inside one of the
               caller's INFO1a listen windows.  Only the synthesized fallback
               repeats - a decoded INFO1c is answered once, exactly as the
               caller's Phase-3 turnaround expects. */
            p->info1a_lead = 1;
            dpsktx_on(&p->tx);
            p->t = 0;
        }
        else if (p->t >= TX_FLUSH + TX_DECAY && p->info1a_tries <= 1 && !p->info1a_lead) {
            if (p->info1a_synth && p->info1a_bursts < 3) {
                /* The caller only listens in short windows and we cannot see
                   them, so answer again a little later rather than committing
                   to a Phase-3 handover it may have missed entirely.  Going
                   back to WAIT_INFO1C also keeps a real INFO1c welcome. */
                p->info1a_bursts++;
                /* The fallback needs now-tone_b_at > MS(12000)+2*rtd, so shift
                   it almost the whole way: the next burst lands ~2*rtd (a few
                   hundred ms) later, i.e. inside the caller's next window. */
                p->tone_b_at = p->now - MS(11500);
                dpskrx_expect(&p->rx, INFO_PAYLOAD(INFO1D_BITS));
                go(p, P2N_WAIT_INFO1C);
            } else {
                p->info1a_bursts = 0; p->info1a_synth = 0;
                go(p, p->k56 ? P2N_K56 : P2N_DONE);   /* budget spent: hand over */
            }
        }
        break;

    case P2N_RT_SILENCE:
        if (p->t >= MS(70)) {
            dpsktx_on(&p->tx);
            dpskrx_expect(&p->rx, INFO_PAYLOAD(INFO0A_BITS));
            p->tone_since = -1;
            p->restarts = 0;
            rev_clear(p);
            go(p, P2N_INFO0);
        }
        break;

    case P2N_DONE:
    case P2N_FAILED:
    case P2N_X2:
    case P2N_K56:
        break;
    }

    out = dpsktx_tick(&p->tx);
    if (p->probing) out += probetx_tick(&p->ptx, p->probing == 1);
    if (out > 32767) out = 32767;
    if (out < -32768) out = -32768;
    p->now++; p->t++;
    if (live) p->t_x++;
    return (int16_t)out;
}
