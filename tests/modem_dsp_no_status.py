#!/usr/bin/env python3
"""DSP protocol guard for the ignored inbound_serial_sip_loopback test.

Example (from the repo, after build-ape.sh):
  RETROWEB_REAL_MODEM_DSP="$PWD/third_party/modem-dsp-runtime/retroweb-modem-dsp.com" \
  RETROWEB_MODEM_DSP="$PWD/tests/modem_dsp_no_status.py" \
  RETROWEB_NATIVE_EXPERIMENT=0 cargo test --offline inbound_serial_sip_loopback -- --ignored

With RETROWEB_TEST_STRIP_STATUS=1, also emulate an older DSP without the
originate-only status trailer. Refuse any standalone originate STATUS
request: status diagnostics must never interrupt the V.42 sample clock.
Answering-role requests/replies pass through unchanged.
"""
import os
import struct
import subprocess
import sys

DSP = os.environ["RETROWEB_REAL_MODEM_DSP"]
originating = False
strip_status = os.environ.get("RETROWEB_TEST_STRIP_STATUS") == "1"
child = subprocess.Popen(["sh", DSP], stdin=subprocess.PIPE, stdout=subprocess.PIPE)

def frame(stream):
    header = stream.read(4)
    if not header:
        return None
    if len(header) != 4:
        raise EOFError("short DSP frame header")
    size = int.from_bytes(header[2:4], "little")
    payload = stream.read(size)
    if len(payload) != size:
        raise EOFError("short DSP frame payload")
    return header, payload

try:
    while (request := frame(sys.stdin.buffer)) is not None:
        header, payload = request
        command = header[0]
        if command == 2:
            originating = payload[0] == 1
        if originating and command == 4:
            raise RuntimeError("standalone STATUS request on the outbound RTP clock")
        child.stdin.write(header + payload)
        child.stdin.flush()
        reply = frame(child.stdout)
        if reply is None:
            raise EOFError("DSP exited")
        header, payload = reply
        if originating and strip_status and command == 1:
            cursor = 1
            for _ in range(3):
                size = int.from_bytes(payload[cursor:cursor + 2], "little")
                cursor += 2 + size
            payload = payload[:cursor]
            header = header[:2] + struct.pack("<H", len(payload))
        sys.stdout.buffer.write(header + payload)
        sys.stdout.buffer.flush()
        if command == 5:
            break
finally:
    child.stdin.close()
    try:
        child.wait(timeout=2)
    except subprocess.TimeoutExpired:
        child.kill()
        child.wait()
