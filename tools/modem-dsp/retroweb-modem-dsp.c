/* retroweb-modem-dsp: one libv90modem modem behind a framed pipe.
 *
 * RetroWeb is MIT/Apache-2.0 and libv90modem is GPL-2.0-or-later, so the
 * modem DSP is not linked into the RetroWeb binary. It runs as a separate
 * process and the two talk over a small binary protocol on stdin/stdout.
 * That keeps the licences apart and lets the DSP be swapped without
 * rebuilding RetroWeb.
 *
 * Protocol (little endian):
 *
 *   request   u8 command, u8 status, u16 length, u8 payload[length]
 *   response  u8 command, u8 status, u16 length, u8 payload[length]
 *
 *   CMD_AUDIO    payload: u8 alaw, u16 samples, u8 samples[]
 *                answer:  u8 alaw, u16 tx_len, u8 tx[], u16 rx_len,
 *                         u8 rx[], u16 ev_len, u8 ev[]
 *                optional originate-only trailer on carrier/rate events:
 *                         24-byte CMD_STATUS snapshot (no extra request).
 *   CMD_RESET    payload: u8 role, u8 alaw, i32 tx_level, i32 max_down_bps,
 *                         i32 max_up_bps, u16 rx_gain_permille, u32 modulations
 *   CMD_TXDATA   payload: u8 data[]   answer: u16 accepted
 *   CMD_STATUS   answer: u8 connected, u8 moving, u8 retraining, u8 used_v8,
 *                         i32 modulation, i32 tx_bps, i32 rx_bps, i32 end_code
 *   CMD_CLEARDOWN no payload: the modem hangs up the way the modulation
 *                allows, and the answer ends
 *   CMD_SHUTDOWN no payload
 *
 * The events in the audio answer are:
 *   1 connected, 2 rates, 3 data stopped, 4 data moving, 5 ended,
 *   6 negotiation changed.
 *
 * Everything diagnostic goes to stderr; stdout carries the protocol only.
 *
 * Copyright (C) 2026 the RetroWeb modem gateway authors.
 * SPDX-License-Identifier: GPL-2.0-or-later
 */

#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <stdint.h>

#include "v90modem.h"

#define CMD_AUDIO    1
#define CMD_RESET    2
#define CMD_TXDATA   3
#define CMD_STATUS   4
#define CMD_SHUTDOWN 5
#define CMD_CLEARDOWN 6

#define EV_CONNECTED    1
#define EV_RATES        2
#define EV_DATA_STOPPED 3
#define EV_DATA_MOVING  4
#define EV_ENDED        5
#define EV_NEGOTIATION  6

#define TX_RING_CAP (256 * 1024)
#define RX_DRAIN_MAX (64 * 1024)

/* The modem, its start-stop framer and the queues between them. */
typedef struct {
    v90m_t *modem;
    v90m_async_t *async;
    /* V.42 error control (LAPM).  The library keeps it in its own endpoint
     * that sits on the modem's bit pump -- v90m_ec_tx_bit from getbit,
     * v90m_ec_rx_bit from putbit -- and moves user octets with write/read,
     * doing the start-stop framing itself when the far end has no V.42.
     * NULL means error control is off and the plain async framer is used. */
    v90m_ec_t *ec;
    v90m_ec_cfg ec_cfg;
    unsigned ec_ms;
    int carrier_seen;
    int alaw;
    int role;
    int rx_gain_permille;
    /* Transmit queue: octets waiting to be handed to the framer. */
    uint8_t *tx_ring;
    size_t tx_cap;
    size_t tx_len;
    size_t tx_head;
    /* Events raised since the last answer. */
    uint8_t events[64];
    size_t event_count;
    int ended;
    int err;
} dsp_t;

/* Error control follows the line: it restarts when the modem connects (the
 * reset forgets the rates, so they are given again straight after) and takes
 * them again at every retrain; a stopped line stops its timers. */
static void dsp_sync_ec(dsp_t *dsp, v90m_event ev)
{
    v90m_state state;
    v90m_ec_status ec;
    int tx_bps = 0, rx_bps = 0;

    if (!dsp->ec) {
        return;
    }
    if (ev == V90M_EV_DATA_STOPPED) {
        v90m_ec_line_stopped(dsp->ec);
        return;
    }
    if (ev == V90M_EV_DATA_MOVING) {
        v90m_ec_line_restored(dsp->ec);
        return;
    }
    if (ev != V90M_EV_CONNECTED && ev != V90M_EV_RATES) {
        return;
    }
    /* V.21 uses asynchronous FSK, not the synchronous LAPM bit pipe. */
    if (ev == V90M_EV_CONNECTED && dsp->modem) {
        v90m_get_state(dsp->modem, &state);
        if (state.tx_bps == 300 && state.rx_bps == 300) {
            v90m_ec_destroy(dsp->ec);
            dsp->ec = NULL;
            return;
        }
    }
    if (ev == V90M_EV_CONNECTED) {
        v90m_ec_reset(dsp->ec, &dsp->ec_cfg);
    }
    if (dsp->modem) {
        v90m_get_state(dsp->modem, &state);
        tx_bps = state.tx_bps;
        rx_bps = state.rx_bps;
        if (tx_bps > 0 && rx_bps > 0) {
            v90m_ec_set_rates(dsp->ec, tx_bps, rx_bps);
        }
    }
    v90m_ec_get_status(dsp->ec, &ec);
    fprintf(stderr, "retroweb-modem-dsp: ec ev=%d state=%d protocol=%d rates=%d/%d\n",
            (int)ev, ec.state, ec.protocol, tx_bps, rx_bps);
}

static void dsp_note_event(dsp_t *dsp, v90m_event ev)
{
    uint8_t code;
    switch (ev) {
    case V90M_EV_CONNECTED:    code = EV_CONNECTED;    break;
    case V90M_EV_RATES:        code = EV_RATES;        break;
    case V90M_EV_DATA_STOPPED: code = EV_DATA_STOPPED; break;
    case V90M_EV_DATA_MOVING:  code = EV_DATA_MOVING;  break;
    case V90M_EV_ENDED:        code = EV_ENDED;        break;
    case V90M_EV_NEGOTIATION:  code = EV_NEGOTIATION;  break;
    default:                   return;
    }
    dsp_sync_ec(dsp, ev);
    if (ev == V90M_EV_CONNECTED) dsp->carrier_seen = 1;
    if (dsp->event_count < sizeof dsp->events) {
        dsp->events[dsp->event_count++] = code;
    }
    if (code == EV_ENDED) {
        dsp->ended = 1;
        /* A call that never reached data mode used to leave the host with
         * nothing but "Ended" in its event list.  The library does record why
         * -- v90modem.h:769, "also after the end: end says why" -- but it was
         * dropped on the floor here, so a failed V.90 start-up (V90M_END_FAILED)
         * could not be told apart from a peer that cleared the call down.  The
         * rates go with it: for V.90 tx/rx are the two directions of an
         * asymmetric link and a failed start-up has to be seen as one. */
        if (dsp->modem) {
            v90m_state st;
            v90m_get_state(dsp->modem, &st);
            fprintf(stderr, "retroweb-modem-dsp: end reason=%d modulation=%d"
                    " tx_bps=%d rx_bps=%d v8=%d\n",
                    (int)st.end, (int)st.modulation, st.tx_bps, st.rx_bps,
                    st.used_v8);
        }
    }
}

static int dsp_get_bit(void *user)
{
    dsp_t *dsp = (dsp_t *)user;
    if (dsp->ec) {
        return v90m_ec_tx_bit(dsp->ec);
    }
    return v90m_async_getbit(dsp->async);
}

static void dsp_put_bit(void *user, int bit)
{
    dsp_t *dsp = (dsp_t *)user;
    if (dsp->ec) {
        v90m_ec_rx_bit(dsp->ec, bit);
        return;
    }
    v90m_async_putbit(dsp->async, bit);
}

static void dsp_on_event(void *user, v90m_event ev)
{
    dsp_note_event((dsp_t *)user, ev);
}

static void dsp_free(dsp_t *dsp)
{
    if (dsp->modem) {
        v90m_destroy(dsp->modem);
        dsp->modem = NULL;
    }
    if (dsp->ec) {
        v90m_ec_destroy(dsp->ec);
        dsp->ec = NULL;
    }
    if (dsp->async) {
        v90m_async_destroy(dsp->async);
        dsp->async = NULL;
    }
    free(dsp->tx_ring);
    dsp->tx_ring = NULL;
}

/* Build the modem. Returns 0 on success. */
static int dsp_open(dsp_t *dsp, int role, int alaw, int tx_level,
                    int max_down_bps, int max_up_bps, int rx_gain_permille,
                    unsigned modulations)
{
    v90m_cfg cfg;
    int err = 0;

    memset(dsp, 0, sizeof *dsp);
    dsp->alaw = alaw;
    dsp->role = role;
    dsp->rx_gain_permille = rx_gain_permille;
    dsp->tx_cap = TX_RING_CAP;
    dsp->tx_ring = (uint8_t *)malloc(dsp->tx_cap);
    if (!dsp->tx_ring) {
        return 1;
    }

    dsp->async = v90m_async_create(&err);
    if (!dsp->async) {
        fprintf(stderr, "retroweb-modem-dsp: v90m_async_create failed (%d)\n", err);
        dsp_free(dsp);
        return 1;
    }

    /* Error control, unless the operator turned it off.  Detection runs, and
     * a peer that does not answer it falls back to start-stop, so the plain
     * bit-pipe behaviour of earlier builds is kept for the peers that need
     * it (RETROWEB_DSP_EC=0 turns the endpoint off entirely). */
    if (getenv("RETROWEB_DSP_EC") == NULL || getenv("RETROWEB_DSP_EC")[0] != '0') {
        v90m_ec_cfg_default(&dsp->ec_cfg, role == V90M_ROLE_ORIGINATE ? 1 : 0);
        dsp->ec_cfg.detect = 1;
        dsp->ec_cfg.fallback = 1;
        /* Accept a caller's MNP link request if V.42 detection fails.
         * LAPM retains priority; the library still permits plain async peers. */
        if (role != V90M_ROLE_ORIGINATE) dsp->ec_cfg.mnp.enable = 1;
        /* Allow LAPM checkpoint recovery across SIP bearer interruptions. */
        dsp->ec_cfg.lapm.t401_ms = 5000;
        dsp->ec = v90m_ec_create(&dsp->ec_cfg, &err);
        if (!dsp->ec) {
            fprintf(stderr, "retroweb-modem-dsp: v90m_ec_create failed (%d)\n", err);
            dsp_free(dsp);
            return 1;
        }
    }

    v90m_cfg_default(&cfg);
    cfg.role = role == V90M_ROLE_ORIGINATE ? V90M_ROLE_ORIGINATE : V90M_ROLE_ANSWER;
    if (modulations != 0) {
        /* Keep the ordinary data modes and drop the legacy detours even when
         * the caller asks for everything: K56flex runs V.8bis before V.8 (a
         * four-second dance our own two modems never complete usefully) and
         * x2 makes the call side invert every other CM copy, which the answer
         * side's framer cannot pair into a menu.  V.90/V.92 are kept only when explicitly selected; the V.92
         * dependency on V.90 also enables negotiation with V.90-only peers. */
        modulations &= (unsigned)(V90M_MOD_V21 | V90M_MOD_V22 | V90M_MOD_V32BIS |
                                  V90M_MOD_V34 | V90M_MOD_V90 | V90M_MOD_V92 | V90M_MOD_V23);
        if (modulations & V90M_MOD_V92) modulations |= V90M_MOD_V90;
        if (modulations != 0) {
            cfg.modulations = modulations;
        }
    }
    /* Zero means the operator picked nothing, and then the library default
       offers V.90.  That default is what killed dials: PCM can never ride a
       hop that re-compands, and offering V.90 lets the two engines' V.8
       selection disagree whenever the JM's PCM octet is damaged in transit
       (answerer takes V.90, caller takes V.34, and the call dies with both
       sides in different phases).  So the safe set is the G.711-reachable
       one; a number that asks for V.90 by name is asserting the path is
       digital end to end, and keeps it. */
    if (modulations == 0) {
        cfg.modulations &= (unsigned)~(V90M_MOD_V90 | V90M_MOD_V92);
    }
    cfg.alaw = alaw ? 1 : 0;
    cfg.getbit = dsp_get_bit;
    cfg.putbit = dsp_put_bit;
    cfg.on_event = dsp_on_event;
    cfg.user = dsp;
    if (tx_level > 0) {
        cfg.tx_level = tx_level;
    }
    /* The wire settings are physical downstream/upstream (toward/from
     * the caller). libv90modem's historical max_down/max_up fields mean
     * local transmit/receive in BOTH roles. The old originate mapping
     * unintentionally limited PCM reception to 33,600 (33,333 V.90). */
    cfg.max_down_bps = cfg.role == V90M_ROLE_ORIGINATE ? max_up_bps : max_down_bps;
    cfg.max_up_bps = cfg.role == V90M_ROLE_ORIGINATE ? max_down_bps : max_up_bps;
    /* Echo delay: the gateway has no analogue loop to measure. */
    cfg.echo_delay = 0;

    /* Prefer interoperable full training over V.92 Quick Connect.
     * Keep V.92 modulation available, including normal V.90/V.34 fallback. */
    if (cfg.role == V90M_ROLE_ANSWER) cfg.modulations |= V90M_OPT_NO_QC;

    dsp->modem = v90m_create(&cfg, &err);
    if (!dsp->modem) {
        fprintf(stderr, "retroweb-modem-dsp: v90m_create failed (%d)\n", err);
        dsp_free(dsp);
        return 1;
    }
    return 0;
}

/* Hand as much of the transmit ring to the framer as it will take. */
static size_t dsp_pump_tx(dsp_t *dsp)
{
    size_t pending = dsp->ec ? 0 : v90m_async_tx_pending(dsp->async);
    size_t available = dsp->tx_len - dsp->tx_head;
    size_t space;
    size_t take;
    size_t written;

    if (available == 0) {
        return 0;
    }
    /* Keep room in the framer's own queue so it never starves the modem. */
    if (dsp->ec) {
        space = v90m_ec_write_space(dsp->ec);
        if (space > 256) {
            space = 256;
        }
    } else {
        if (pending >= 256) {
            return 0;
        }
        space = 256 - pending;
    }
    take = available < space ? available : space;
    written = dsp->ec ? v90m_ec_write(dsp->ec, dsp->tx_ring + dsp->tx_head, take)
                      : v90m_async_write(dsp->async, dsp->tx_ring + dsp->tx_head, take);
    dsp->tx_head += written;
    if (dsp->tx_head == dsp->tx_len) {
        dsp->tx_head = 0;
        dsp->tx_len = 0;
    } else if (dsp->tx_head > dsp->tx_cap / 2) {
        memmove(dsp->tx_ring, dsp->tx_ring + dsp->tx_head, dsp->tx_len - dsp->tx_head);
        dsp->tx_len -= dsp->tx_head;
        dsp->tx_head = 0;
    }
    return written;
}

/* Queue octets for transmission. Returns how many were accepted. */
static size_t dsp_queue_tx(dsp_t *dsp, const uint8_t *data, size_t len)
{
    size_t room = dsp->tx_cap - dsp->tx_len;
    size_t take = len < room ? len : room;
    if (take == 0) {
        return 0;
    }
    memcpy(dsp->tx_ring + dsp->tx_len, data, take);
    dsp->tx_len += take;
    return take;
}

/* ---------------------------------------------------------------- framing */

static int read_exact(FILE *in, uint8_t *buffer, size_t len)
{
    size_t got = fread(buffer, 1, len, in);
    return got == len ? 0 : 1;
}

static int write_frame(FILE *out, uint8_t command, uint8_t status,
                        const uint8_t *payload, size_t len)
{
    uint8_t header[4];
    header[0] = command;
    header[1] = status;
    header[2] = (uint8_t)(len & 0xFF);
    header[3] = (uint8_t)((len >> 8) & 0xFF);
    if (fwrite(header, 1, 4, out) != 4) {
        return 1;
    }
    if (len > 0 && fwrite(payload, 1, len, out) != len) {
        return 1;
    }
    return fflush(out) ? 1 : 0;
}

/* ------------------------------------------------------------------ audio */

static uint8_t *append_u16(uint8_t *buffer, size_t *len, size_t *cap, uint16_t value)
{
    if (*len + 2 > *cap) {
        size_t next = *cap ? *cap * 2 : 1024;
        uint8_t *grown = (uint8_t *)realloc(buffer, next);
        if (!grown) {
            return NULL;
        }
        buffer = grown;
        *cap = next;
    }
    buffer[(*len)++] = (uint8_t)(value & 0xFF);
    buffer[(*len)++] = (uint8_t)((value >> 8) & 0xFF);
    return buffer;
}

static uint8_t *append_bytes(uint8_t *buffer, size_t *len, size_t *cap,
                             const uint8_t *data, size_t data_len)
{
    if (*len + data_len > *cap) {
        size_t next = *cap ? *cap : 1024;
        while (next < *len + data_len) {
            next *= 2;
        }
        uint8_t *grown = (uint8_t *)realloc(buffer, next);
        if (!grown) {
            return NULL;
        }
        buffer = grown;
        *cap = next;
    }
    memcpy(buffer + *len, data, data_len);
    *len += data_len;
    return buffer;
}

/* Optional raw audio capture for field diagnostics: set MODEM_DSP_CAPTURE to
   a path prefix and the sidecar writes the wire-side G.711 streams to
   <prefix>-r<role>-{rx,tx}.g711.  Diagnostic only; no effect when unset. */
static FILE *cap_rx_file, *cap_tx_file;
static int cap_tried;

static void cap_write(const dsp_t *dsp, const uint8_t *wire_rx,
                      const uint8_t *wire_tx, uint16_t samples)
{
    const char *prefix;
    char path[512];
    if (!cap_tried) {
        cap_tried = 1;
        prefix = getenv("MODEM_DSP_CAPTURE");
        if (prefix) {
            snprintf(path, sizeof path, "%s-r%d-rx.g711", prefix, dsp->role);
            cap_rx_file = fopen(path, "wb");
            snprintf(path, sizeof path, "%s-r%d-tx.g711", prefix, dsp->role);
            cap_tx_file = fopen(path, "wb");
        }
    }
    if (cap_rx_file && samples) {
        fwrite(wire_rx, 1, samples, cap_rx_file);
        fflush(cap_rx_file);
    }
    if (cap_tx_file && samples) {
        fwrite(wire_tx, 1, samples, cap_tx_file);
        fflush(cap_tx_file);
    }
}

static void encode_status(dsp_t *dsp, uint8_t answer[24]);

static int handle_audio(dsp_t *dsp, const uint8_t *payload, size_t len)
{
    uint8_t alaw;
    uint16_t samples;
    int16_t *linear = NULL;
    uint8_t *tx = NULL;
    uint8_t rx[RX_DRAIN_MAX];
    size_t rx_len = 0;
    size_t i;
    uint8_t *answer = NULL;
    size_t answer_len = 0;
    size_t answer_cap = 0;

    if (len < 3) {
        return 1;
    }
    alaw = payload[0];
    samples = (uint16_t)(payload[1] | (payload[2] << 8));
    if (len < 3u + samples) {
        return 1;
    }
    if (alaw != dsp->alaw) {
        /* The codec law changed under us: rebuild the modem. */
        dsp_free(dsp);
        if (dsp_open(dsp, dsp->role, alaw, 0, 0, 0, dsp->rx_gain_permille, 0)) {
            return 1;
        }
    }

    linear = (int16_t *)malloc(sizeof(int16_t) * (samples ? samples : 1));
    tx = (uint8_t *)malloc(samples ? samples : 1);
    if (!linear || !tx) {
        free(linear);
        free(tx);
        return 1;
    }

    /* The received samples arrive as G.711 codewords. They are decoded to
     * linear values, because that is the scale the receive side of the
     * library expects, and because the gain has to be trimmed before the
     * companding can clip. */
    for (i = 0; i < samples; i++) {
        int32_t value = v90m_g711_decode(alaw, payload[3 + i]);
        if (dsp->rx_gain_permille != 1000) {
            value = (value * dsp->rx_gain_permille) / 1000;
            if (value > 32767) value = 32767;
            if (value < -32768) value = -32768;
        }
        linear[i] = (int16_t)value;
    }

    /* Keep application bytes queued until the initial carrier EC reset. */
    if (dsp->carrier_seen) dsp_pump_tx(dsp);
    if (v90m_process_lin_rx(dsp->modem, linear, tx, samples) != V90M_OK) {
        fprintf(stderr, "retroweb-modem-dsp: v90m_process_lin_rx failed\n");
        free(linear);
        free(tx);
        return 1;
    }
    free(linear);
    cap_write(dsp, payload + 3, tx, samples);

    /* The LAPM timers run on the sample clock: eight samples a millisecond. */
    if (dsp->ec) {
        dsp->ec_ms += samples;
        if (dsp->ec_ms >= 8) {
            unsigned ms = dsp->ec_ms / 8;
            dsp->ec_ms -= ms * 8;
            v90m_ec_tick(dsp->ec, ms);
        }
    }
    rx_len = dsp->ec ? v90m_ec_read(dsp->ec, rx, sizeof rx)
                     : v90m_async_read(dsp->async, rx, sizeof rx);

    answer = append_bytes(answer, &answer_len, &answer_cap, &alaw, 1);
    answer = append_u16(answer, &answer_len, &answer_cap, (uint16_t)samples);
    answer = append_bytes(answer, &answer_len, &answer_cap, tx, samples);
    answer = append_u16(answer, &answer_len, &answer_cap, (uint16_t)rx_len);
    answer = append_bytes(answer, &answer_len, &answer_cap, rx, rx_len);
    answer = append_u16(answer, &answer_len, &answer_cap, (uint16_t)dsp->event_count);
    answer = append_bytes(answer, &answer_len, &answer_cap, dsp->events, dsp->event_count);
    /* Do not make the originate host stop the sample clock to ask for
     * diagnostic status just when V.42 detection starts. The legacy answerer
     * audio packet and the standalone status request remain unchanged. */
    if (answer && dsp->role == V90M_ROLE_ORIGINATE) {
        for (i = 0; i < dsp->event_count; i++) {
            if (dsp->events[i] == EV_CONNECTED || dsp->events[i] == EV_RATES) {
                uint8_t status[24];
                encode_status(dsp, status);
                answer = append_bytes(answer, &answer_len, &answer_cap, status, sizeof status);
                break;
            }
        }
    }

    free(tx);
    if (!answer) {
        return 1;
    }
    dsp->event_count = 0;
    {
        int result = write_frame(stdout, CMD_AUDIO, 0, answer, answer_len);
        free(answer);
        return result;
    }
}

/* ------------------------------------------------------------------ reset */

static int handle_reset(dsp_t *dsp, const uint8_t *payload, size_t len)
{
    int role, alaw, tx_level, max_down, max_up, gain;
    unsigned modulations;
    if (len < 20) {
        return 1;
    }
    role = payload[0];
    alaw = payload[1];
    tx_level = (int32_t)((uint32_t)payload[2] | ((uint32_t)payload[3] << 8) |
                          ((uint32_t)payload[4] << 16) | ((uint32_t)payload[5] << 24));
    max_down = (int32_t)((uint32_t)payload[6] | ((uint32_t)payload[7] << 8) |
                          ((uint32_t)payload[8] << 16) | ((uint32_t)payload[9] << 24));
    max_up = (int32_t)((uint32_t)payload[10] | ((uint32_t)payload[11] << 8) |
                        ((uint32_t)payload[12] << 16) | ((uint32_t)payload[13] << 24));
    gain = (int16_t)((uint16_t)payload[14] | ((uint16_t)payload[15] << 8));
    modulations = (uint32_t)payload[16] | ((uint32_t)payload[17] << 8) |
                  ((uint32_t)payload[18] << 16) | ((uint32_t)payload[19] << 24);

    dsp_free(dsp);
    if (dsp_open(dsp, role, alaw, tx_level, max_down, max_up, gain, modulations)) {
        return 1;
    }
    return write_frame(stdout, CMD_RESET, 0, NULL, 0);
}

/* -------------------------------------------------------------- tx and stat */

static int handle_txdata(dsp_t *dsp, const uint8_t *payload, size_t len)
{
    size_t accepted = dsp_queue_tx(dsp, payload, len);
    uint8_t answer[2];
    answer[0] = (uint8_t)(accepted & 0xFF);
    answer[1] = (uint8_t)((accepted >> 8) & 0xFF);
    return write_frame(stdout, CMD_TXDATA, 0, answer, 2);
}

static void encode_status(dsp_t *dsp, uint8_t answer[24])
{
    v90m_state state;
    int32_t modulation, tx_bps, rx_bps, end_code;

    v90m_get_state(dsp->modem, &state);
    modulation = (int32_t)state.modulation;
    tx_bps = state.tx_bps;
    rx_bps = state.rx_bps;
    end_code = (int32_t)state.end;

    answer[0] = state.connected ? 1 : 0;
    answer[1] = state.moving ? 1 : 0;
    answer[2] = state.retraining ? 1 : 0;
    answer[3] = state.used_v8 ? 1 : 0;
    memcpy(answer + 4, &modulation, 4);
    memcpy(answer + 8, &tx_bps, 4);
    memcpy(answer + 12, &rx_bps, 4);
    memcpy(answer + 16, &end_code, 4);
    memcpy(answer + 20, &dsp->event_count, 1);
    answer[21] = dsp->ended ? 1 : 0;
    answer[22] = 0;
    answer[23] = 0;

}

static int handle_status(dsp_t *dsp)
{
    uint8_t answer[24];
    encode_status(dsp, answer);
    return write_frame(stdout, CMD_STATUS, 0, answer, sizeof answer);
}

/* ------------------------------------------------------------------- main */

int main(int argc, char **argv)
{
    dsp_t dsp;
    uint8_t header[4];
    uint8_t *payload = NULL;
    size_t payload_cap = 0;

    (void)argc;
    (void)argv;

    if (dsp_open(&dsp, V90M_ROLE_ANSWER, 0, 0, 0, 0, 1000, 0)) {
        return 1;
    }

    for (;;) {
        uint8_t command, status;
        uint16_t len;

        if (read_exact(stdin, header, 4) != 0) {
            break;                      /* the gateway closed the pipe */
        }
        command = header[0];
        status = header[1];
        len = (uint16_t)(header[2] | (header[3] << 8));
        (void)status;
        if (len > payload_cap) {
            uint8_t *grown = (uint8_t *)realloc(payload, len);
            if (!grown) {
                break;
            }
            payload = grown;
            payload_cap = len;
        }
        if (len > 0 && read_exact(stdin, payload, len) != 0) {
            break;
        }

        switch (command) {
        case CMD_AUDIO:
            if (handle_audio(&dsp, payload, len) != 0) {
                fprintf(stderr, "retroweb-modem-dsp: audio frame failed\n");
                free(payload);
                dsp_free(&dsp);
                return 1;
            }
            break;
        case CMD_RESET:
            if (handle_reset(&dsp, payload, len) != 0) {
                fprintf(stderr, "retroweb-modem-dsp: reset failed\n");
                free(payload);
                dsp_free(&dsp);
                return 1;
            }
            break;
        case CMD_TXDATA:
            if (handle_txdata(&dsp, payload, len) != 0) {
                free(payload);
                dsp_free(&dsp);
                return 1;
            }
            break;
        case CMD_STATUS:
            if (handle_status(&dsp) != 0) {
                free(payload);
                dsp_free(&dsp);
                return 1;
            }
            break;
        case CMD_CLEARDOWN:
            if (dsp.modem) {
                if (v90m_cleardown(dsp.modem) != V90M_OK) {
                    /* Nothing to clear down with: the call simply ends. */
                    dsp.ended = 1;
                }
            }
            write_frame(stdout, CMD_CLEARDOWN, 0, NULL, 0);
            break;
        case CMD_SHUTDOWN:
            write_frame(stdout, CMD_SHUTDOWN, 0, NULL, 0);
            free(payload);
            dsp_free(&dsp);
            return 0;
        default:
            fprintf(stderr, "retroweb-modem-dsp: unknown command %u\n", command);
            free(payload);
            dsp_free(&dsp);
            return 1;
        }
    }

    free(payload);
    dsp_free(&dsp);
    return 0;
}
