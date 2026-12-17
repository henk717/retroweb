#include <string.h>
#include <stdio.h>
#include <stdlib.h>
#include "v8rx.h"
#include "qc.h"

#define PREAMBLE_BITS 8    /* >= this much mark before a character = new sequence
                              (10 ONEs + half a stop bit are sent; margin for timing) */

void v8rx_init(v8rx_t *r, int fs)
{
    arx_init(&r->u, fs, 300);
    r->ncur = r->in_msg = r->overflow = 0;
    r->nmsg = 0; r->matches = 0; r->zeros = 0;
    r->jm_flip = 0; r->carry = 0;
}

/* Two copies count as the same menu when at most two octet edits separate
 * them (substitutions or one slipped octet).  A real line — or regenerating
 * VoIP — drops and flips the odd octet and a start-bit slip shifts the rest
 * of the copy; insisting on near-exact pairs then never confirms the menu.
 * A false pair still has to parse as a menu (v8_decode), so the budget can
 * be generous. */
static int copies_close(const uint8_t *a, int na, const uint8_t *b, int nb)
{
    uint8_t row[2][V8_MAX_OCTETS + 1];
    int i, j, r, o;
    if (na > V8_MAX_OCTETS) na = V8_MAX_OCTETS;
    if (nb > V8_MAX_OCTETS) nb = V8_MAX_OCTETS;
    if (na > nb + 2 || nb > na + 2) return 0;
    for (j = 0; j <= nb; j++) row[0][j] = (uint8_t)j;
    r = 0;
    for (i = 1; i <= na; i++) {
        o = r; r ^= 1;
        row[r][0] = (uint8_t)i;
        for (j = 1; j <= nb; j++) {
            /* 0xFF is the placeholder for a corrupt octet (a framing error):
             * a wild card, never a difference. */
            unsigned d = (unsigned)row[o][j - 1]
                + ((a[i - 1] != b[j - 1]) && a[i - 1] != 0xFF && b[j - 1] != 0xFF);
            if ((unsigned)row[o][j] + 1 < d) d = (unsigned)row[o][j] + 1;
            if ((unsigned)row[r][j - 1] + 1 < d) d = (unsigned)row[r][j - 1] + 1;
            row[r][j] = (uint8_t)(d > 3 ? 3 : d);
        }
    }
    return row[r][nb] <= 2;
}

static int finalize(v8rx_t *r)
{
    r->in_msg = 0;
    if (r->ncur == 0 || r->overflow) return 0;
    /* V.8 repeats the menu many times.  A copy that is within two octet
     * edits of the previous one still counts (see copies_close).  The newest
     * copy is kept: every repeat then retries v8_decode on fresh damage. */
    if (r->nmsg > 0 && copies_close(r->cur, r->ncur, r->msg, r->nmsg)) {
        int i;
        r->matches++;
        /* Fill this copy's corrupt-octet holes from the previous one: the
         * menu that v8_decode sees should not carry the placeholders. */
        if (r->ncur == r->nmsg) {
            for (i = 0; i < r->ncur; i++)
                if (r->cur[i] == 0xFF && r->msg[i] != 0xFF) r->cur[i] = r->msg[i];
        }
    } else {
        r->matches = 1;
    }
    memcpy(r->msg, r->cur, (size_t)r->ncur);
    r->nmsg = r->ncur;
    return r->matches >= 2 ? V8RX_MENU : 0;
}

/* one sample: the events; *ch the character taken (ARX_NONE when none or
 * a jm_flip mark, ARX_FRAMEERR), *pre_out the mark bits before it */
static int step(v8rx_t *r, int level, int *ch, int *pre_out)
{
    int ev = 0;
    int was_idle_bits = arx_idle_bits(&r->u) + r->carry;
    int c = arx_tick(&r->u, level), pre;

    *ch = c; *pre_out = 0;
    if (c == ARX_FRAMEERR) {                    /* after 00 00: CJ's third, maybe cut (v8rx.h) */
        ev = r->zeros == 2 ? V8RX_CJ_CUT : 0;
        r->zeros = 0; r->carry = 0;
        /* One bad character does not end a copy under way: the character
         * framer resyncs on the next start bit and the rest of the copy
         * still arrives (how a UART on a real line behaves).  Record it as
         * a corrupt octet (0xFF; no V.8 octet is FF) so the copy keeps its
         * length, and let the two-copy rule judge the pair. */
        if (r->in_msg) {
            if (r->ncur < V8_MAX_OCTETS) r->cur[r->ncur++] = 0xFF;
            else r->overflow = 1;
        }
        return ev;
    }
    if (c == ARX_NONE) {
        /* the mark run just reached preamble length: the sequence has ended */
        if (r->in_msg && was_idle_bits < PREAMBLE_BITS && arx_idle_bits(&r->u) + r->carry >= PREAMBLE_BITS)
            ev |= finalize(r);
        return ev;
    }
    pre = arx_pre_bits(&r->u) + r->carry;
    if (r->jm_flip && c >= 0xF0) {              /* mark, not a character (see v8rx.h):
                                                 the carrier step's glitch reads all-ones
                                                 or nearly so (FF, FE, F5, ...); no V.8
                                                 octet has its top nibble F */
        *ch = ARX_NONE;
        r->carry = pre + 10;
        r->zeros = 0;
        if (r->in_msg && pre < PREAMBLE_BITS && r->carry >= PREAMBLE_BITS) ev |= finalize(r);
        return ev;
    }
    r->carry = 0;
    *pre_out = pre;
    
    if (c == 0) { if (++r->zeros >= 3) ev |= V8RX_CJ; }
    else {
        unsigned lo = (unsigned)~c & 0xFFu;     /* the bits read as space: b0 up */
        if (r->zeros == 2 && (lo & (lo + 1)) == 0) ev |= V8RX_CJ_CUT;
        r->zeros = 0;
    }

    if (pre >= PREAMBLE_BITS
        || (pre >= 2 && ((unsigned)(c ^ V8_SYNC_CM_JM) & 0xFFu) <= 1)) {
        if (r->in_msg) ev |= finalize(r);
        /* The sync octet starts the sequence even with one flipped bit: a
         * sync lost to the line would lose the whole copy it heads, and the
         * menu repeats only so many times.  A pair that did not really
         * arrive still fails the two-copy rule.  A sync after as few as two
         * mark bits also starts a copy: the mark run before it is the one a
         * carrier step or a framing error eats (it reads as characters), and
         * losing the whole copy to that costs more than a rare false start
         * that v8_decode then refuses. */
        {
            unsigned sd = (unsigned)(c ^ V8_SYNC_CM_JM) & 0xFFu;
            r->in_msg = (sd == 0 || (sd & (sd - 1)) == 0);
        }
        r->ncur = 0; r->overflow = 0;
    } else if (r->in_msg) {
        if (r->ncur < V8_MAX_OCTETS) r->cur[r->ncur++] = (uint8_t)c;
        else r->overflow = 1;
    }
    return ev;
}

int v8rx_tick(v8rx_t *r, int level)
{
    int c, pre;
    return step(r, level, &c, &pre);
}

/* *st: bits 0-1 where in a copy, bit 2 one copy held (v8rx.h) */
#define QS_SYNC 1
#define QS_INFO 2
#define QS_HELD 4

int v8rx_tick_qc(v8rx_t *r, int level, uint8_t *st, uint8_t *oct)
{
    int c, pre, w, p;
    int ev = step(r, level, &c, &pre);
    int s = *st & 3, held = *st & QS_HELD;

    if (c == ARX_NONE) return ev;
    if (c == ARX_FRAMEERR) { *st = 0; return ev; }
    if (pre >= PREAMBLE_BITS) {                 /* a character after a preamble */
        if (s == QS_INFO) held = QS_HELD;       /* the first copy, ended by marks */
        else held = 0;                          /* a 0x55 without its character */
        s = c == QC_SYNC ? QS_SYNC : 0;
        if (!s) held = 0;
    } else if (s == QS_SYNC) {                  /* the information character */
        if (qc1a_parse((uint8_t)c, &w, &p) < 0) s = held = 0;
        else if (!held) { *oct = (uint8_t)c; s = QS_INFO; }
        else {
            if (c == *oct) ev |= V8RX_QC1A;
            s = held = 0;
        }
    } else {                                    /* a second character before the marks */
        s = held = 0;
    }
    *st = (uint8_t)(s | held);
    return ev;
}
