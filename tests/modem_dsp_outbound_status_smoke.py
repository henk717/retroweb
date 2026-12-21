#!/usr/bin/env python3
"""Exercise two built modem DSPs directly, without SIP, serial or accounts.

Run after build-ape.sh. The originator must report carrier status within its
audio reply, the answerer's audio reply must stay byte-compatible, and both
modems must exchange payload after V.42 negotiation without a STATUS request.
"""
import os
from pathlib import Path
import struct
import subprocess

DSP = os.environ.get(
    "RETROWEB_REAL_MODEM_DSP",
    str(Path(__file__).resolve().parents[1] /
        "third_party/modem-dsp-runtime/retroweb-modem-dsp.com"),
)

def message(process, command, data=b""):
    process.stdin.write(struct.pack("<BBH", command, 0, len(data)) + data)
    process.stdin.flush()
    header = process.stdout.read(4)
    assert len(header) == 4, "short DSP reply"
    actual, status, length = struct.unpack("<BBH", header)
    assert (actual, status) == (command, 0)
    reply = process.stdout.read(length)
    assert len(reply) == length
    return reply

def audio_block(process, samples):
    answer = message(process, 1, b"\0" + struct.pack("<H", len(samples)) + samples)
    cursor = 1
    fields = []
    for _ in range(3):
        length = struct.unpack_from("<H", answer, cursor)[0]
        cursor += 2
        fields.append(answer[cursor:cursor + length])
        cursor += length
    return (*fields, answer[cursor:])

def main():
    processes = [
        subprocess.Popen(["sh", DSP], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        for _ in range(2)
    ]
    try:
        # Role 0 answers, role 1 originates. Restrict both to compatible V.34.
        for role, process in enumerate(processes):
            message(process, 2, struct.pack("<BBiiihI", role, 0, 0, 33600, 33600, 1000, 15))
        audio = [b"\xff" * 160] * 2
        connected = [False, False]
        received = [bytearray(), bytearray()]
        saw_snapshot = queued = False
        for _ in range(2000):
            next_audio = []
            for role, process in enumerate(processes):
                tx, rx, events, trailer = audio_block(process, audio[1 - role])
                next_audio.append(tx)
                received[role].extend(rx)
                if 1 in events:
                    connected[role] = True
                    if role == 1:
                        assert len(trailer) == 24 and trailer[0] == 1
                        modulation, tx_bps, rx_bps = struct.unpack_from("<iii", trailer, 4)
                        assert modulation == 5 and tx_bps > 0 and rx_bps > 0
                        saw_snapshot = True
                if role == 0:
                    assert not trailer, "answerer audio reply has changed"
            audio = next_audio
            if all(connected) and not queued:
                message(processes[0], 3, b"ANSWER-TO-DIAL")
                message(processes[1], 3, b"DIAL-TO-ANSWER")
                queued = True
            if b"DIAL-TO-ANSWER" in received[0] and b"ANSWER-TO-DIAL" in received[1]:
                assert saw_snapshot
                print("Carrier status, unchanged answerer and bidirectional data verified without STATUS")
                break
        else:
            raise AssertionError("modem loopback failed")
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
    main()
