#include <stdio.h>
#include <string.h>
#include <stdio.h>
#include <stdlib.h>
#include "v8ans.h"
#include "qc.h"

#define MS(v, ms) ((int32_t)((int64_t)(ms) * (v)->fs / 1000))

/* carrier squelch: below roughly -46 dBm0 the V.21(L) receiver reads idle mark
 * (V.21 carrier detector: ON above -43 dBm, OFF below -48 dBm) */
#define SQUELCH_AMP 110

void v8ans_init(v8ans_t *v, int fs, int16_t amp, const v8_menu_t *local)
{
    v->state = V8A_SILENCE; v->fs = fs; v->t = 0;
    ansam_init(&v->ansam, fs, amp, 1);          /* V.90 9.1.3.1: with phase reversals */
    v21mod_init(&v->mod, V21H_MARK, V21H_SPACE, fs, 300, amp);
    v21demod_init(&v->dem, V21L_MARK, V21L_SPACE, fs, 300);
    v8rx_init(&v->rx, fs);
    /* An x2 caller inverts its carrier after each CM (docs/history/x2-facts.md
     * "Phase 1"); the step reads as a spurious 0xFF character and eats the
     * marks before the next copy.  The same absorber the calling modem sets
     * for an x2 server's JM applies to the CM side (see v8rx.h). */
    v->rx.jm_flip = 1;
    v->squelch = v21demod_energy_of(&v->dem, SQUELCH_AMP);
    v->local = *local;
    v->njm = v->jmpos = 0;
    v->result = V8A_RES_NONE; v->selected = 0;
    v->x2_offer = 0; v->x2 = 0; v->jm_sign = 1; v->cj_wait = 0; v->quiet_run = 0;
    memset(&v->qc, 0, sizeof v->qc);
}

void v8ans_offer_qc(v8ans_t *v, int on)
{
    v->qc.aux = (uint8_t)(on ? v->qc.aux | V8A_QCX_OFFER : v->qc.aux & ~V8A_QCX_OFFER);
}

void v8ans_offer_x2(v8ans_t *v) { v->x2_offer = 1; }
void v8ans_no_v8(v8ans_t *v) { v->qc.opts |= V8A_OPT_NO_V8; ansam_plain(&v->ansam); }
int v8ans_x2(const v8ans_t *v) { return v->x2; }

/* x2 (docs/history/x2-facts.md "Phase 1"): the client's CM offers V.34 and
 * no PCM (RE (D-Modem)), and V.34 is what the JM selects. The JM octets are
 * V.34's; the CM's PSTN access octet comes back with the digital-network
 * bit (the Courier's CM ends 0d, the I-modem's JM 8d: RE (courier-emu)). */
static void x2_jm(v8ans_t *v)
{
    v->x2 = v->x2_offer && v->selected == V8_SEL_V34 && (v->cm.modes & V8_MOD_V34)
            && !v->cm.has_pcm;
    if (!v->x2 || !v->cm.has_access) return;
    v->jm.has_access = 1;
    v->jm.access = (uint8_t)(V8_ACC_DIGITAL | (v->cm.access & V8_ACC_CALL_CELL) | (v->local.access & V8_ACC_ANS_CELL));
}

static void go(v8ans_t *v, v8a_state s) {  v->state = s; v->t = 0; }

void v8ans_restart_ansam(v8ans_t *v)
{
    
    ansam_init(&v->ansam, v->fs, v->ansam.amp, 1);
    if (v->qc.opts & V8A_OPT_NO_V8) ansam_plain(&v->ansam);
    v8rx_init(&v->rx, v->fs);
    v->njm = v->jmpos = 0;
    v->result = V8A_RES_NONE; v->selected = 0;
    v->x2 = 0; v->jm_sign = 1; v->cj_wait = 0; v->quiet_run = 0;
    v->qc.aux = (uint8_t)(v->qc.aux & ~(V8A_QCX_OFFER | V8A_QCX_TRACK));
    v->qc.flags |= V8A_QC_FALLBACK;
    go(v, V8A_ANSAM);
}

int v8ans_send_jm(v8ans_t *v, const uint8_t *oct, int n)
{
    v->njm = v8_frame(V8_SYNC_CM_JM, oct, n, v->jmbits, V8A_MAXBITS);
    v->jmpos = 0; v->cj_wait = 0;
    if (v->njm == 0) {                          /* never an empty JM (F8) */
        v->result = V8A_RES_NO_CM;
        go(v, V8A_POST);
    } else go(v, V8A_JM);
    return v->njm;
}

/* a QC1a heard in V8A_ANSAM (v8rx_tick_qc): 1 when V.8 ends for it */
static int qc1a_heard(v8ans_t *v)
{
    int w, p;
    v->qc.flags |= V8A_QC_HEARD;
    if (qc1a_parse(v->qc.oct, &w, &p) != 0 || w == QC_WXYZ_ONHOLD) {
        v->qc.aux |= V8A_QCX_ONHOLD;            /* no modem-on-hold (qc-facts.md "Readings" 2) */
        return 0;
    }
    if (!(v->qc.aux & V8A_QCX_OFFER)) return 0;
    v->result = V8A_RES_QC;
    go(v, V8A_DONE);
    return 1;
}

v8a_state v8ans_tick(v8ans_t *v, int16_t rx, int16_t *tx)
{
    int level, ev = 0, done, quiet;
    uint8_t oct[V8_MAX_OCTETS];

    *tx = 0;
    if ((v->state == V8A_ANSAM || v->state == V8A_JM) && !(v->qc.opts & V8A_OPT_NO_V8)) {
        level = v21demod_tick(&v->dem, rx);
        if (v->dem.energy < v->squelch) level = 1;
        if (v->state == V8A_ANSAM && !(v->qc.flags & V8A_QC_HEARD)) {
            uint8_t st = (uint8_t)(v->qc.aux & V8A_QCX_TRACK);
            ev = v8rx_tick_qc(&v->rx, level, &st, &v->qc.oct);
            v->qc.aux = (uint8_t)((v->qc.aux & ~V8A_QCX_TRACK) | st);
        } else ev = v8rx_tick(&v->rx, level);
    }

    switch (v->state) {
    case V8A_SILENCE:
        if (++v->t >= MS(v, V8A_SILENCE_MS)) go(v, V8A_ANSAM);
        break;
    case V8A_ANSAM:
        ansam_run(&v->ansam, tx, 1);
        v->t++;
        if ((ev & V8RX_QC1A) && qc1a_heard(v)) break;
        if ((ev & V8RX_MENU) && v8_decode(v->rx.msg, v->rx.nmsg, &v->cm) == 0) {
            int n;
            /* Guard against a false CM: a pre-V.8 caller's V.22bis INFO
             * channel frames like a CM but carries a junk menu (0000/0002),
             * and a crushed copy of our caller's real CM does the same. A
             * genuine data CM from our own engine always offers V.34 or the
             * PCM modes. Anything else: keep sending ANSam and wait for a
             * real copy (or run out and take the legacy V.23 route). */
            if (!(v->cm.modes & (V8_MOD_V34 | V8_MOD_V34HD | V8_MOD_V32 | V8_MOD_V22
                                  | V8_MOD_V23 | V8_MOD_V23HD | V8_MOD_V21))
                && !(v->cm.pcm & V8_PCM_DIGITAL)) {
                
                break;
            }
            v8_build_jm(&v->cm, &v->local, &v->jm);
            v->selected = v8_selected(&v->jm);
            /* Mirror of the caller's JM guard: a noisy copy can frame fine and
               still carry no usable mode. Keep sending ANSam and wait for a
               better CM copy instead of committing to garbage. */
            if (v->selected != 0) {
                x2_jm(v);
                n = v8_encode(&v->jm, oct, V8_MAX_OCTETS);
                (void)v8ans_send_jm(v, oct, n);
            } 
        } else if (v->t >= MS(v, V8A_ANSAM_MS)) {
            v->result = V8A_RES_NO_CM;
            go(v, V8A_POST);
        }
        break;
    case V8A_JM:
        *tx = v21mod_tick(&v->mod, v->jmbits[v->jmpos], &done);
        /* x2: the carrier's sign inverted after each complete JM, a 180
         * degree step; the octets are not changed by it (x2-facts.md
         * "Phase 1": RE (D-Modem), RE (courier-emu); our disassembly of
         * Ie030002, DSP dd62-dd64). The amplitude is far below full scale.
         * Only for V8A_X2_FLIP_MS: the live USR x2 client sent CJ 0.773 s
         * after the JM began (the recorded corpus 0.606-0.641 s); a strict
         * V.8 receiver (a hardware V.34 modem) never decodes it and goes on
         * sending CM, and non-x2 callers that do take it were slow (WebTV
         * 1.47-3.87 s), so the JMs that begin later are plain, of one sign. */
        if (v->jm_sign < 0) *tx = (int16_t)-*tx;
        if (done && ++v->jmpos >= v->njm) {
            v->jmpos = 0;
            if (v->x2) v->jm_sign = v->t < MS(v, V8A_X2_FLIP_MS) ? (int16_t)-v->jm_sign : 1;
        }
        v->t++;
        /* JM stops at once on CJ (8.2.3). Or on CJ cut short. 8.2.3: "In
         * the case that CJ is not correctly received, other criteria may
         * be used to terminate transmission of JM, such as detection of
         * sigC corresponding to the selected modulation mode, or the
         * absence of CM for a suitably long period of time." Two zero
         * octets are a partial CJ, CJ not correctly received: the CM has
         * already ended there (CM has no zero octet: V.8 Table 2, no
         * category tag is 0; 5.2, an extension octet has b4 = 1), so the
         * carrier's absence needs no long wait, and the caller is silent
         * 75 ms before its sigC: we act within about 12 ms. That is, two
         * zero octets and then the carrier under the squelch, before a
         * third octet or within V8A_CJ_CUT_MS of one that was zero up to
         * where the carrier went or lost its stop bit (V8RX_CJ_CUT).
         * `quiet` is a single sample of dem.energy, a sliding sum one baud
         * long: the first dip under the squelch counts (smoothing it more
         * would miss the cut CJ). conexant-hsfi-31200 (Gough Lui's V.34
         * set): CJ 00 00 80, its carrier gone inside the last octet; it
         * then waited in Phase 2 while we sent JM. After a caller that
         * stopped without CJ, echo and noise near the squelch can end JM
         * early this way; harmless, NO_CJ also goes on to Phase 2 */
        quiet = v->dem.energy < v->squelch;
        if (quiet) v->quiet_run++; else v->quiet_run = 0;
        if (ev & V8RX_CJ_CUT) v->cj_wait = (int16_t)MS(v, V8A_CJ_CUT_MS);
        else if (v->cj_wait > 0) v->cj_wait--;
        /* A real CJ stops JM at once. A cut CJ (framer saw the zero octets,
         * carrier gone) needs only the carrier's absence. But two zero
         * octets plus a single squelch dip is NOT enough on a route that
         * inserts short fill bursts into live tones: that false trigger
         * ended JM after 3 s while the caller still repeated CM. Require
         * the quiet to persist (240 ms) before trusting the heuristic. */
        if ((ev & V8RX_CJ) ||
            (quiet && ((v->rx.zeros >= 2 && v->quiet_run >= 12) || v->cj_wait > 0))) {
            
            v->result = V8A_RES_OK;
            go(v, V8A_POST);
        } else if (v->t >= MS(v, V8A_JM_MS)) {
            
            v->result = V8A_RES_NO_CJ;
            go(v, V8A_POST);
        }
        break;
    case V8A_POST:
        if (v->selected == 12 && v->t < MS(v, 1500)) {
            v21demod_tick(&v->dem, rx);
            if (v->dem.energy >= v->squelch) v->quiet_run = 0;
            else v->quiet_run++;
            if (v->quiet_run >= MS(v, 40)) go(v, V8A_DONE);
            v->t++;
        } else if (++v->t >= MS(v, V8A_POST_MS)) go(v, V8A_DONE);
        break;
    case V8A_DONE:
        break;
    }
    return v->state;
}
