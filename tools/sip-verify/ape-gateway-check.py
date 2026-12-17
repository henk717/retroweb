#!/usr/bin/env python3
"""End-to-end check of the packaged RetroWeb fat APE.

Only the released artifact can prove the packaging story, so this drives
bin/retroweb.com rather than the development tree and asserts:

  1. the fat APE starts (Cosmopolitan APEs need no binfmt on Unix, so
     they are launched through /bin/sh),
  2. the embedded modem-DSP sidecar is extracted to the data directory,
  3. that sidecar is running as a child of RetroWeb,
  4. an inbound SIP INVITE offering PCMU/G.711 is answered with 200 OK
     and SDP,
  5. RTP sent to the negotiated media port is answered with RTP audio.

Usage:
    python3 tools/sip-verify/ape-gateway-check.py [APE] [options]

Options:
    --host       address the SIP server is reachable on (default 127.0.0.1)
    --sip-port   SIP port (default 5060)
    --timeout    seconds to wait for each stage (default 30)
    --data-dir   where the embedded sidecar is expected to be extracted
    --config     config file forwarded to RetroWeb as RETROWEB_CONFIG
    --keep       leave the child running and print its stderr at the end

Exit status: 0 when every check passes, 1 otherwise.
"""

import argparse
import os
import pathlib
import re
import select
import socket
import struct
import subprocess
import sys
import time

SIDE_CAR = "retroweb-modem-dsp.com"
PT_PCMU = 0


def log(msg):
    print(msg, flush=True)


def check(ok, label, detail=""):
    log(("PASS  " if ok else "FAIL  ") + label + (("  ::  " + detail) if detail else ""))
    return bool(ok)


def build_invite(host, call_id, local_ip, sip_port, media_port):
    sdp = (
        "v=0\r\n"
        "o=check 1 1 IN IP4 " + local_ip + "\r\n"
        "s=RetroWeb gateway check\r\n"
        "c=IN IP4 " + local_ip + "\r\n"
        "t=0 0\r\n"
        "m=audio " + str(media_port) + " RTP/AVP " + str(PT_PCMU) + "\r\n"
        "a=rtpmap:" + str(PT_PCMU) + " PCMU/8000\r\n"
        "a=sendrecv\r\n"
    )
    head = (
        "INVITE sip:check@" + host + " SIP/2.0\r\n"
        "Via: SIP/2.0/UDP " + local_ip + ":" + str(sip_port)
        + ";branch=z9hG4bK-" + call_id + "\r\n"
        "Max-Forwards: 70\r\n"
        "To: <sip:check@" + host + ">\r\n"
        "From: <sip:check@" + host + ">;tag=" + call_id + "\r\n"
        "Call-ID: " + call_id + "\r\n"
        "CSeq: 1 INVITE\r\n"
        "Contact: <sip:check@" + local_ip + ":" + str(sip_port) + ">\r\n"
        "Allow: INVITE, ACK, BYE, CANCEL, OPTIONS\r\n"
        "Content-Type: application/sdp\r\n"
        "Content-Length: " + str(len(sdp)) + "\r\n"
        "\r\n"
    )
    return head + sdp


def recv_sip(sock, deadline, want="200"):
    buf = b""
    seen = []
    while time.time() < deadline:
        r, _, _ = select.select([sock], [], [], 0.5)
        if not r:
            continue
        try:
            data, _ = sock.recvfrom(65535)
        except OSError:
            continue
        buf += data
        while b"\r\n\r\n" in buf:
            head, rest = buf.split(b"\r\n\r\n", 1)
            text = head.decode("utf-8", "replace")
            m = re.search(r"Content-Length:\s*(\d+)", text, re.I)
            length = int(m.group(1)) if m else 0
            if len(rest) < length:
                break
            body = rest[:length].decode("utf-8", "replace")
            buf = rest[length:]
            m = re.match(r"SIP/2\.0\s+(\d+)", text)
            code = m.group(1) if m else "?"
            seen.append(code)
            if code == want:
                return text, body, seen
    return None, None, seen


def sdp_port(sdp):
    for line in sdp.splitlines():
        if line.startswith("m=audio"):
            parts = line.split()
            if len(parts) >= 2 and parts[1].isdigit():
                return int(parts[1])
    return None


def find_sidecar(roots):
    for root in roots:
        root = pathlib.Path(root)
        if not root.exists():
            continue
        try:
            for path in root.rglob(SIDE_CAR):
                return path
        except OSError:
            continue
    return None


def procs_named(name):
    out = []
    try:
        ps = subprocess.run(["ps", "-eo", "pid=,ppid=,args="],
                            capture_output=True, text=True, timeout=15).stdout
    except Exception:
        return out
    for line in ps.splitlines():
        if name not in line:
            continue
        parts = line.strip().split(None, 2)
        if len(parts) < 3:
            continue
        try:
            out.append((int(parts[0]), int(parts[1]), parts[2]))
        except ValueError:
            continue
    return out


def finish(proc, results, args):
    ok = bool(results) and all(results)
    log("")
    log("ALL CHECKS PASSED" if ok else "SOME CHECKS FAILED")
    if not ok or args.keep:
        try:
            _, err = proc.communicate(timeout=5)
        except Exception:
            proc.terminate()
            try:
                _, err = proc.communicate(timeout=5)
            except Exception:
                err = b""
        tail = (err or b"").decode("utf-8", "replace")[-4000:]
        if tail.strip():
            log("--- RetroWeb stderr tail ---")
            log(tail)
    if not args.keep:
        try:
            proc.terminate()
            proc.wait(timeout=5)
        except Exception:
            proc.kill()
    return 0 if ok else 1


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("ape", nargs="?", default="bin/retroweb.com")
    ap.add_argument("--host", default="127.0.0.1")
    ap.add_argument("--sip-port", type=int, default=5060)
    ap.add_argument("--timeout", type=float, default=30.0)
    ap.add_argument("--data-dir", default=None)
    ap.add_argument("--config", default=None)
    ap.add_argument("--keep", action="store_true")
    args = ap.parse_args()

    ape = pathlib.Path(args.ape).resolve()
    if not ape.exists():
        log("FAIL  ape missing :: " + str(ape))
        return 1

    env = dict(os.environ)
    if args.config:
        env["RETROWEB_CONFIG"] = str(pathlib.Path(args.config).resolve())

    cmd = ["/bin/sh", str(ape)] if os.name != "nt" else [str(ape)]
    log("launching: " + " ".join(cmd))
    proc = subprocess.Popen(cmd, cwd=str(ape.parent.parent), env=env,
                            stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    results = []

    time.sleep(1.0)
    results.append(check(proc.poll() is None, "ape started", "pid=" + str(proc.pid)))
    if proc.poll() is not None:
        return finish(proc, results, args)

    roots = [r for r in [args.data_dir,
                         str(ape.parent.parent / "data"),
                         str(ape.parent.parent),
                         str(ape.parent)] if r]
    sidecar = find_sidecar(roots)
    results.append(check(sidecar is not None, "embedded sidecar extracted",
                         str(sidecar) if sidecar
                         else "not found under " + ", ".join(roots)))

    found = procs_named(SIDE_CAR)
    kids = [p for p in found if p[1] == proc.pid]
    results.append(check(bool(kids), "sidecar running as child of RetroWeb",
                         repr(kids) if kids else "found=" + repr(found)))

    sip = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    sip.bind((args.host, 0))
    sip.settimeout(1.0)
    media = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    media.bind((args.host, 0))
    media.settimeout(1.0)
    call_id = "gwcheck-" + str(int(time.time()))
    msg = build_invite(args.host, call_id, args.host,
                       sip.getsockname()[1], media.getsockname()[1])
    sip.sendto(msg.encode(), (args.host, args.sip_port))
    head, body, seen = recv_sip(sip, time.time() + args.timeout)
    results.append(check(head is not None, "SIP INVITE answered with 200 OK",
                         "statuses=" + repr(seen)))
    if head is None:
        return finish(proc, results, args)
    remote = sdp_port(body or "")
    results.append(check(remote is not None, "SDP media port negotiated",
                         "port=" + str(remote)))
    if remote is None:
        return finish(proc, results, args)

    sip.sendto(("ACK sip:check@" + args.host + " SIP/2.0\r\n"
                "Via: SIP/2.0/UDP " + args.host + ":"
                + str(sip.getsockname()[1]) + ";branch=z9hG4bK-" + call_id + "\r\n"
                "To: <sip:check@" + args.host + ">\r\n"
                "From: <sip:check@" + args.host + ">;tag=" + call_id + "\r\n"
                "Call-ID: " + call_id + "\r\n"
                "CSeq: 1 ACK\r\n"
                "Content-Length: 0\r\n\r\n").encode(),
               (args.host, args.sip_port))

    ssrc = 0x12345678
    payload = bytes([0x80]) * 160
    for seq in range(10):
        rtp = struct.pack("!BBHII", 0x80, PT_PCMU, seq, 0, ssrc) + payload
        media.sendto(rtp, (args.host, remote))
        time.sleep(0.02)
    packets = 0
    energy = 0
    deadline = time.time() + args.timeout
    while time.time() < deadline and packets < 10:
        r, _, _ = select.select([media], [], [], 0.5)
        if not r:
            continue
        try:
            data, _ = media.recvfrom(4096)
        except OSError:
            continue
        if len(data) < 12 or (data[1] & 0x7F) != PT_PCMU:
            continue
        packets += 1
        energy += sum(1 for b in data[12:] if b not in (0x00, 0x80))
    results.append(check(packets > 0, "RTP audio returned",
                         "packets=" + str(packets)
                         + " nonzero_samples=" + str(energy)))

    return finish(proc, results, args)


if __name__ == "__main__":
    sys.exit(main())
