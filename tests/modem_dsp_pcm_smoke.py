#!/usr/bin/env python3
"""Real DSP loopbacks for directional rate ceilings and PCM negotiation.

Run after build-ape.sh. Test both roles against actual libv90modem, not a
synthetic CONNECT event, and require bidirectional application data.
"""
import struct
import subprocess
from modem_dsp_outbound_status_smoke import DSP, message, audio_block

SAFE = 0x80f
V90 = 0x10
V92 = 0x20

def loopback(name, answer_mask, caller_mask, down, up, expected, require_fast=True, caller_gain=1000):
    processes = [subprocess.Popen(["sh", DSP], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
                 for _ in range(2)]
    try:
        for role, process in enumerate(processes):
            mask = [answer_mask, caller_mask][role]
            message(process, 2, struct.pack("<BBiiihI", role, 0, 0, down, up, caller_gain if role == 1 else 1000, mask))
        audio = [b"\xff" * 160] * 2
        connected = [False, False]
        received = [bytearray(), bytearray()]
        rates = [None, None]
        queued = False
        for _ in range(3500):
            next_audio = []
            for role, process in enumerate(processes):
                tx, rx, events, trailer = audio_block(process, audio[1 - role])
                next_audio.append(tx)
                received[role].extend(rx)
                if 1 in events or 2 in events:
                    if role == 0:
                        assert not trailer
                        status = message(process, 4)
                    else:
                        assert len(trailer) == 24
                        status = trailer
                    modulation, tx_bps, rx_bps = struct.unpack_from("<iii", status, 4)
                    if 1 in events:
                        connected[role] = True
                    rates[role] = (modulation, tx_bps, rx_bps)
                if 5 in events and not all(connected):
                    raise AssertionError(f"{name}: carrier ended before CONNECT, {rates}")
            audio = next_audio
            if all(connected) and not queued:
                message(processes[0], 3, b"ANSWER-TO-DIAL")
                message(processes[1], 3, b"DIAL-TO-ANSWER")
                queued = True
            if b"DIAL-TO-ANSWER" in received[0] and b"ANSWER-TO-DIAL" in received[1]:
                a, c = rates
                print(f"{name}: answer {a}, caller {c}, bidirectional data", flush=True)
                assert a[0] == c[0] == expected, rates
                assert a[1:] == c[1:][::-1], rates
                assert 0 < c[1] <= up and 0 < c[2] <= down, rates
                if require_fast:
                    assert c[2] > 33600, rates
                return
        raise AssertionError(f"{name}: loopback did not transfer data, {rates}")
    finally:
        for process in processes:
            try:
                message(process, 5)
            except (OSError, AssertionError):
                pass
            process.stdin.close()
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()

if __name__ == "__main__":
    loopback("V.90", SAFE | V90, SAFE | V90, 56000, 33600, 4)
    loopback("V.92", SAFE | V90 | V92, SAFE | V90 | V92, 56000, 48000, 7)
    loopback("V.92 caller / V.90 answer", SAFE | V90, SAFE | V90 | V92, 56000, 48000, 4)
    loopback("V.92 caller / V.34 answer", SAFE, SAFE | V90 | V92, 56000, 48000, 5, False)

    loopback("V.90, PCM gain 500", SAFE | V90, SAFE | V90, 56000, 33600, 4, caller_gain=500)
    loopback("V.92, PCM gain 500", SAFE | V90 | V92, SAFE | V90 | V92, 56000, 48000, 7, caller_gain=500)
    loopback("V.34 fallback, PCM gain 500", SAFE, SAFE | V90 | V92, 56000, 48000, 5, False, 500)
