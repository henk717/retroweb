#!/usr/bin/env python3
"""Smoke test for both SIP dial-up versions.

Version 1 — the built-in SIP server (analog telephone adapters such as a
Linksys PAP2T-NA dial the internal numbers):

  1. OPTIONS is answered with 200 (adapter keepalives work),
  2. REGISTER without credentials is challenged (401 + digest),
  3. an authenticated REGISTER is accepted and the expiry is echoed,
  4. a Jitsi-style REGISTER (bare `;rport` Via, expiry only in the Contact
     parameter) is challenged and accepted like any softphone expects,
  5. responses fill in `received=` / `rport=` on the Via (RFC 3581),
  6. INVITE for number 5 without credentials is challenged,
  7. an authenticated INVITE is answered with 200 OK and a PCMU SDP,
  8. the response carries a dialog to-tag,
  9. RTP sent to the negotiated port is answered with RTP audio,
 10. a retransmitted INVITE replays the same 200 (same to-tag),
 11. BYE is answered with 200.

Version 2 — an external SIP line (RetroWeb registers at a provider; the
number attached to the line answers the calls that reach the account).
This script plays the provider and, like a real one, answers every
REGISTER with a provisional "100 Trying" before the final response:

 12. RetroWeb REGISTERs the line at the provider and answers the digest
     challenge correctly (a "100 Trying" is not treated as a rejection),
 13. the provider's INVITE to the registered contact is answered with
     200 OK and a PCMU SDP,
 14. RTP flows both ways on the line's call,
 15. BYE is answered with 200.

Usage:
    python3 tools/sip-verify/sip-gateway-smoke.py [path-to-retroweb-binary]

The binary may be target/debug/retroweb, target/release/retroweb or the
fat APE bin/retroweb.com.  Exit status 0 when every check passes.
"""

import argparse
import hashlib
import os
import pathlib
import re
import select
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time

PT_PCMU = 0


def log(msg):
    print(msg, flush=True)


def check(ok, label, detail=""):
    log(("PASS  " if ok else "FAIL  ") + label + (("  ::  " + detail) if detail else ""))
    return bool(ok)


def md5hex(text):
    return hashlib.md5(text.encode()).hexdigest()


def parse_digest(header):
    """Pull realm, nonce and qop out of a Digest challenge."""
    fields = {}
    for m in re.finditer(r'(\w+)=(?:"([^"]*)"|([^,\s]+))', header):
        fields[m.group(1).lower()] = m.group(2) if m.group(2) is not None else m.group(3)
    return fields


def digest_header(username, password, fields, method, uri):
    realm = fields.get("realm", "")
    nonce = fields.get("nonce", "")
    qop = "auth" if "auth" in fields.get("qop", "") else None
    ha1 = md5hex(f"{username}:{realm}:{password}")
    ha2 = md5hex(f"{method}:{uri}")
    nc, cnonce = "00000001", "smoketest"
    if qop:
        response = md5hex(f"{ha1}:{nonce}:{nc}:{cnonce}:{qop}:{ha2}")
        return (f'Digest username="{username}", realm="{realm}", nonce="{nonce}", '
                f'uri="{uri}", response="{response}", algorithm=MD5, '
                f'qop={qop}, nc={nc}, cnonce="{cnonce}"')
    response = md5hex(f"{ha1}:{nonce}:{ha2}")
    return (f'Digest username="{username}", realm="{realm}", nonce="{nonce}", '
            f'uri="{uri}", response="{response}", algorithm=MD5')


def verify_digest(header, username, password, method, uri, expect_qop=True):
    """Recompute a client's digest response; used by the scripted provider."""
    m = re.search(r'response="([0-9a-fA-F]+)"', header)
    if not m:
        return False
    got = m.group(1).lower()
    fields = parse_digest(header)
    realm, nonce = fields.get("realm", ""), fields.get("nonce", "")
    qop, nc = fields.get("qop"), fields.get("nc", "00000001")
    cnonce = fields.get("cnonce", "")
    ha1 = md5hex(f"{username}:{realm}:{password}")
    ha2 = md5hex(f"{method}:{uri}")
    if qop:
        want = md5hex(f"{ha1}:{nonce}:{nc}:{cnonce}:{qop}:{ha2}")
    else:
        want = md5hex(f"{ha1}:{nonce}:{ha2}")
    return got == want


def sip_message(status_line, headers, body=""):
    text = status_line + "\r\n"
    for name, value in headers:
        text += f"{name}: {value}\r\n"
    text += f"Content-Length: {len(body)}\r\n\r\n"
    return (text + body).encode()


def recv_sip(sock, deadline, want_status=None):
    """Receive one SIP message; returns (status, headers dict, body, raw)."""
    buf = b""
    while time.time() < deadline:
        r, _, _ = select.select([sock], [], [], 0.25)
        if not r:
            continue
        try:
            data, _ = sock.recvfrom(65535)
        except OSError:
            continue
        buf += data
        if b"\r\n\r\n" not in buf:
            continue
        head, rest = buf.split(b"\r\n\r\n", 1)
        lines = head.decode("utf-8", "replace").split("\r\n")
        status = None
        m = re.match(r"SIP/2\.0 (\d+)", lines[0])
        if m:
            status = int(m.group(1))
        headers = {}
        for line in lines[1:]:
            if ":" in line:
                name, value = line.split(":", 1)
                headers[name.strip().lower()] = value.strip()
        length = int(headers.get("content-length", "0"))
        body = rest[:length].decode("utf-8", "replace")
        if want_status is None or status == want_status:
            return status, headers, body, buf.decode("utf-8", "replace")
        buf = rest[length:]
    return None, {}, "", ""


def request(method, uri, headers, body=""):
    text = f"{method} {uri} SIP/2.0\r\n"
    for name, value in headers:
        text += f"{name}: {value}\r\n"
    text += f"Content-Length: {len(body)}\r\n\r\n"
    return (text + body).encode()


def sdp_body(media_port, host):
    return (
        "v=0\r\n"
        f"o=smoke 1 1 IN IP4 {host}\r\n"
        "s=RetroWeb SIP smoke\r\n"
        f"c=IN IP4 {host}\r\n"
        "t=0 0\r\n"
        f"m=audio {media_port} RTP/AVP {PT_PCMU}\r\n"
        f"a=rtpmap:{PT_PCMU} PCMU/8000\r\n"
        "a=sendrecv\r\n"
    )


def sdp_port(body):
    m = re.search(r"m=audio (\d+)", body or "")
    return int(m.group(1)) if m else None


def sdp_address(body):
    m = re.search(r"c=IN IP4 (\d+\.\d+\.\d+\.\d+)", body or "")
    return m.group(1) if m else None


def exchange_rtp(media, host, port, seconds=2.0):
    """Send G.711 frames and count the RTP the far end returns."""
    ssrc = 0x534D4B31
    sent = 0
    got = 0
    energy = 0
    start = time.time()
    seq = 0
    while time.time() - start < seconds:
        frame = struct.pack("!BBHII", 0x80, PT_PCMU, seq, seq * 160, ssrc) + bytes([0x7F]) * 160
        try:
            media.sendto(frame, (host, port))
        except OSError:
            pass
        sent += 1
        seq += 1
        r, _, _ = select.select([media], [], [], 0.02)
        while r:
            try:
                data, _ = media.recvfrom(4096)
            except OSError:
                break
            if len(data) >= 12 and (data[1] & 0x7F) == PT_PCMU:
                got += 1
                energy += sum(1 for b in data[12:] if b not in (0x00, 0x7F, 0x80))
            r, _, _ = select.select([media], [], [], 0.0)
    return sent, got, energy


def free_udp_port():
    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    s.bind(("127.0.0.1", 0))
    port = s.getsockname()[1]
    s.close()
    return port


def free_tcp_port():
    s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    s.bind(("127.0.0.1", 0))
    port = s.getsockname()[1]
    s.close()
    return port


class Provider(threading.Thread):
    """The scripted SIP provider for the external line: registrar + caller."""

    def __init__(self, port, username, password, realm):
        super().__init__(daemon=True)
        self.port = port
        self.username = username
        self.password = password
        self.realm = realm
        self.nonce = "provider-nonce-1"
        self.sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.sock.bind(("127.0.0.1", port))
        self.sock.settimeout(0.25)
        self.stop = False
        self.registered = False
        self.contact = None
        self.register_call_id = None
        self.auth_seen = False
        self.event = threading.Event()

    def run(self):
        while not self.stop:
            try:
                data, from_addr = self.sock.recvfrom(65535)
            except socket.timeout:
                continue
            except OSError:
                break
            text = data.decode("utf-8", "replace")
            if not text.startswith("REGISTER"):
                continue
            lines = text.split("\r\n")
            headers = {}
            for line in lines[1:]:
                if ":" in line:
                    name, value = line.split(":", 1)
                    headers[name.strip().lower()] = value.strip()
                elif line == "":
                    break
            auth = headers.get("authorization", "")
            # Like a real provider: acknowledge with a provisional "100
            # Trying" first. The line client must treat it as informational
            # and keep waiting for the final answer.
            trying = sip_message("SIP/2.0 100 Trying", [
                ("Via", headers.get("via", "")),
                ("From", headers.get("from", "")),
                ("To", headers.get("to", "")),
                ("Call-ID", headers.get("call-id", "")),
                ("CSeq", headers.get("cseq", "")),
            ])
            self.sock.sendto(trying, from_addr)
            uri = f"sip:{self.realm}"
            answered = False
            if auth:
                answered = verify_digest(auth, self.username, self.password, "REGISTER", uri)
                self.auth_seen = self.auth_seen or answered
            if not answered:
                challenge = (f'Digest realm="{self.realm}", nonce="{self.nonce}", '
                             "algorithm=MD5, qop=\"auth\"")
                reply = sip_message("SIP/2.0 401 Unauthorized", [
                    ("Via", headers.get("via", "")),
                    ("From", headers.get("from", "")),
                    ("To", headers.get("to", "")),
                    ("Call-ID", headers.get("call-id", "")),
                    ("CSeq", headers.get("cseq", "")),
                    ("WWW-Authenticate", challenge),
                ])
                self.sock.sendto(reply, from_addr)
                continue
            expires = headers.get("expires", "3600")
            contact = headers.get("contact", "")
            m = re.search(r"<sip:([^@]+)@([^:>]+):(\d+)>", contact)
            if expires.strip() == "0":
                self.registered = False
            elif m:
                self.contact = (m.group(2), int(m.group(3)))
                self.register_call_id = headers.get("call-id", "")
                self.registered = True
                self.event.set()
            reply = sip_message("SIP/2.0 200 OK", [
                ("Via", headers.get("via", "")),
                ("From", headers.get("from", "")),
                ("To", headers.get("to", "")),
                ("Call-ID", headers.get("call-id", "")),
                ("CSeq", headers.get("cseq", "")),
                ("Contact", contact),
                ("Expires", expires),
            ])
            self.sock.sendto(reply, from_addr)


def build_runtime_state(sip_port, provider_port, rtp_a, rtp_b):
    import json
    return {
        "virtual_modem_enabled": False,
        "sip_server": {
            "enabled": True,
            "port": sip_port,
            "bind_address": f"127.0.0.1:{sip_port}",
            "advertise_address": "127.0.0.1",
            "realm": "retroweb",
            "rtp_port_start": rtp_a,
            "rtp_port_end": rtp_b,
            "enable_tcp": False,
            "ring_timeout_seconds": 30,
            "accounts": [{"username": "pap2t", "password": "s3cret", "realm": ""}],
        },
        "sip_lines": [{
            "label": "smoke-line",
            "enabled": True,
            "server": f"127.0.0.1:{provider_port}",
            "username": "alice",
            "password": "s3cret",
            "realm": "example.org",
            "register": True,
            "registration_seconds": 300,
            "refresh_seconds": 280,
            "advertise_address": "127.0.0.1",
            "attached_number": "5",
        }],
        "modem_dsp": {
            "enabled": True,
            "program": "",
            "alaw": False,
            "tx_level": 0,
            "max_down_bps": 33600,
            "max_up_bps": 33600,
            "rx_gain_permille": 1000,
        },
        "dial_plan": {"mode": "sip"},
    }


def build_config(listen_port, data_dir):
    return (
        "# generated by sip-gateway-smoke.py\n"
        f'listen = "127.0.0.1:{listen_port}"\n'
        f'data_dir = "{data_dir}"\n'
    )


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("binary", nargs="?", default="target/debug/retroweb")
    ap.add_argument("--host", default="127.0.0.1")
    ap.add_argument("--timeout", type=float, default=30.0)
    ap.add_argument("--keep", action="store_true")
    args = ap.parse_args()

    binary = pathlib.Path(args.binary).resolve()
    if not binary.exists():
        log("FAIL  binary missing :: " + str(binary))
        return 1

    work = pathlib.Path(tempfile.mkdtemp(prefix="rw-sip-smoke-"))
    data_dir = work / "data"
    data_dir.mkdir()
    sip_port = free_udp_port()
    provider_port = free_udp_port()
    rtp_a = free_udp_port()
    rtp_b = min(rtp_a + 40, 65000)

    import json
    (data_dir / "runtime_state.json").write_text(
        json.dumps(build_runtime_state(sip_port, provider_port, rtp_a, rtp_b), indent=2))
    config_path = work / "config.toml"
    config_path.write_text(build_config(free_tcp_port(), str(data_dir)))

    provider = Provider(provider_port, "alice", "s3cret", "example.org")
    provider.start()

    env = dict(os.environ)
    env["RETROWEB_CONFIG"] = str(config_path)
    env["RETROWEB_AIM_LISTEN"] = "off"
    env["RETROWEB_XFIRE_LISTEN"] = "off"
    cmd = ["/bin/sh", str(binary)] if binary.name.endswith(".com") else [str(binary)]
    log("launching: " + " ".join(cmd))
    proc = subprocess.Popen(cmd, cwd=str(work), env=env,
                            stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    results = []
    time.sleep(1.0)
    results.append(check(proc.poll() is None, "retroweb started", "pid=" + str(proc.pid)))
    if proc.poll() is not None:
        return finish(proc, provider, results, args)

    host = args.host
    sip = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    sip.bind((host, 0))
    sip.settimeout(1.0)
    media = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    media.bind((host, 0))
    media.settimeout(1.0)
    target = (host, sip_port)
    common = [
        ("Via", f"SIP/2.0/UDP {host}:{sip.getsockname()[1]};branch=z9hG4bKsmoke1"),
        ("Max-Forwards", "70"),
        ("User-Agent", "sip-gateway-smoke"),
    ]

    # ── wait for the SIP server ────────────────────────────────────────────
    deadline = time.time() + args.timeout
    options_ok = False
    while time.time() < deadline and not options_ok:
        msg = request("OPTIONS", f"sip:{host}", common + [
            ("From", f"<sip:smoke@{host}>;tag=opts"),
            ("To", f"<sip:smoke@{host}>"),
            ("Call-ID", "smoke-options"),
            ("CSeq", "1 OPTIONS"),
        ])
        sip.sendto(msg, target)
        status, headers, _, _ = recv_sip(sip, time.time() + 2.0)
        options_ok = status == 200
    results.append(check(options_ok, "v1: OPTIONS answered with 200"))
    if not options_ok:
        results.append(check(False, "v1: SIP server did not come up; aborting"))
        return finish(proc, provider, results, args)

    call_id = "smoke-v1-" + str(int(time.time()))
    register_uri = f"sip:{host}:{sip_port}"
    invite_uri = f"sip:5@{host}"

    # ── v1: REGISTER challenge + digest ────────────────────────────────────
    reg_headers = common + [
        ("From", f"<sip:pap2t@{host}>;tag=r1"),
        ("To", f"<sip:pap2t@{host}>"),
        ("Call-ID", call_id + "-reg"),
        ("CSeq", "1 REGISTER"),
        ("Contact", f"<sip:pap2t@{host}:{sip.getsockname()[1]}>"),
        ("Expires", "300"),
    ]
    sip.sendto(request("REGISTER", register_uri, reg_headers), target)
    status, headers, _, _ = recv_sip(sip, time.time() + args.timeout, 401)
    challenge = headers.get("www-authenticate", "")
    results.append(check(status == 401 and challenge.startswith("Digest"),
                         "v1: unauthenticated REGISTER challenged with 401 + digest",
                         "status=" + str(status)))

    auth = digest_header("pap2t", "s3cret", parse_digest(challenge), "REGISTER", register_uri)
    reg_retry = [(name, value) if name != "CSeq" else ("CSeq", "2 REGISTER")
                 for name, value in reg_headers]
    sip.sendto(request("REGISTER", register_uri, reg_retry + [("Authorization", auth)]), target)
    status, headers, _, _ = recv_sip(sip, time.time() + args.timeout, 200)
    expires = headers.get("expires", "")
    results.append(check(status == 200, "v1: authenticated REGISTER accepted"))
    results.append(check(expires == "300", "v1: REGISTER echoes the requested expiry",
                         "expires=" + expires))

    # ── v1: Jitsi-style softphone REGISTER (RFC 3581 rport, contact expiry) ─
    jitsi_port = sip.getsockname()[1]
    jitsi_headers = [
        ("Via", f"SIP/2.0/UDP {host}:{jitsi_port};branch=z9hG4bKjitsi1;rport"),
        ("Max-Forwards", "70"),
        ("From", f"<sip:pap2t@{host}>;tag=j1"),
        ("To", f"<sip:pap2t@{host}>"),
        ("Call-ID", call_id + "-jitsi"),
        ("CSeq", "1 REGISTER"),
        ("Contact", f"<sip:pap2t@{host}:{jitsi_port};transport=udp>;expires=3600"),
        ("Allow", "INVITE, ACK, BYE, CANCEL, OPTIONS, INFO, MESSAGE"),
        ("User-Agent", "Jitsi"),
    ]
    # No Expires header: softphones put the expiry in the Contact parameter,
    # and they ask for RFC 3581 rport handling with a bare `;rport` Via.
    sip.sendto(request("REGISTER", register_uri, jitsi_headers), target)
    status, headers, _, _ = recv_sip(sip, time.time() + args.timeout, 401)
    challenge = headers.get("www-authenticate", "")
    results.append(check(status == 401 and challenge.startswith("Digest"),
                         "v1: Jitsi-style REGISTER challenged with 401",
                         "status=" + str(status)))
    auth = digest_header("pap2t", "s3cret", parse_digest(challenge), "REGISTER", register_uri)
    jitsi_retry = [(name, value) if name != "CSeq" else ("CSeq", "2 REGISTER")
                   for name, value in jitsi_headers]
    sip.sendto(request("REGISTER", register_uri, jitsi_retry + [("Authorization", auth)]), target)
    status, headers, _, _ = recv_sip(sip, time.time() + args.timeout, 200)
    via = headers.get("via", "")
    expires = headers.get("expires", "")
    contact = headers.get("contact", "")
    results.append(check(status == 200 and expires == "3600" and "pap2t@" in contact,
                         "v1: Jitsi-style REGISTER accepted with contact expiry",
                         "status=" + str(status) + " expires=" + expires))
    results.append(check(f"rport={jitsi_port}" in via and ";received=" in via,
                         "v1: response Via fills received/rport (RFC 3581)",
                         "via=" + via))

    # ── v1: INVITE challenge + digest ──────────────────────────────────────
    invite_headers = common + [
        ("From", f"<sip:pap2t@{host}>;tag=i1"),
        ("To", f"<sip:5@{host}>"),
        ("Call-ID", call_id),
        ("CSeq", "1 INVITE"),
        ("Contact", f"<sip:pap2t@{host}:{sip.getsockname()[1]}>"),
        ("Content-Type", "application/sdp"),
    ]
    sdp = sdp_body(media.getsockname()[1], host)
    sip.sendto(request("INVITE", invite_uri, invite_headers, sdp), target)
    status, headers, _, _ = recv_sip(sip, time.time() + args.timeout, 401)
    challenge = headers.get("www-authenticate", "")
    results.append(check(status == 401 and challenge.startswith("Digest"),
                         "v1: unauthenticated INVITE challenged with 401 + digest",
                         "status=" + str(status)))

    auth = digest_header("pap2t", "s3cret", parse_digest(challenge), "INVITE", invite_uri)
    invite_with_auth = [(name, value) if name != "CSeq" else ("CSeq", "2 INVITE")
                        for name, value in invite_headers]
    invite_with_auth.append(("Authorization", auth))
    sip.sendto(request("INVITE", invite_uri, invite_with_auth, sdp), target)
    status, headers, body, raw = recv_sip(sip, time.time() + args.timeout, 200)
    results.append(check(status == 200, "v1: authenticated INVITE answered with 200 OK",
                         "status=" + str(status)))
    to_tag = re.search(r"tag=([\w.-]+)", headers.get("to", ""))
    results.append(check(to_tag is not None, "v1: the 200 OK carries a dialog to-tag"))
    remote = sdp_port(body)
    results.append(check(
        remote is not None
        and "a=ptime:20" in body
        and "a=ecan:off" in body
        and "a=silenceSupp:off" in body,
        "v1: SDP media negotiated with modem-over-VoIP settings "
        "(ptime 20, echo cancellation and silence suppression off)",
        "port=" + str(remote)))
    if status != 200 or remote is None:
        return finish(proc, provider, results, args)

    sip.sendto(request("ACK", invite_uri, [
        ("Via", common[0][1]),
        ("From", "<sip:pap2t@%s>;tag=i1" % host),
        ("To", headers.get("to", "")),
        ("Call-ID", call_id),
        ("CSeq", "2 ACK"),
    ]), target)

    sent, got, energy = exchange_rtp(media, host, remote)
    results.append(check(got > 0, "v1: RTP audio returned (the DSP answers with tones)",
                         f"sent={sent} received={got} nonzero_samples={energy}"))

    # ── v1: INVITE retransmission replays the 200 OK ───────────────────────
    sip.sendto(request("INVITE", invite_uri, invite_with_auth, sdp), target)
    status2, headers2, _, _ = recv_sip(sip, time.time() + args.timeout, 200)
    tag2 = headers2.get("to", "")
    results.append(check(status2 == 200 and to_tag and to_tag.group(1) in tag2,
                         "v1: retransmitted INVITE replays the same 200 OK",
                         "to=" + tag2))

    # ── v1: BYE ────────────────────────────────────────────────────────────
    sip.sendto(request("BYE", invite_uri, [
        ("Via", common[0][1] + "r2"),
        ("From", "<sip:pap2t@%s>;tag=i1" % host),
        ("To", headers.get("to", "")),
        ("Call-ID", call_id),
        ("CSeq", "3 BYE"),
    ]), target)
    status, _, _, _ = recv_sip(sip, time.time() + args.timeout, 200)
    results.append(check(status == 200, "v1: BYE answered with 200"))

    # ── v2: the line registers at the scripted provider ────────────────────
    results.append(check(provider.event.wait(args.timeout),
                         "v2: the external line registered at the provider",
                         "contact=" + repr(provider.contact)))
    results.append(check(provider.auth_seen,
                         "v2: the line answered the provider's digest challenge"))
    if provider.contact is None:
        return finish(proc, provider, results, args)

    # ── v2: the provider calls the line ────────────────────────────────────
    call_id2 = "smoke-v2-" + str(int(time.time()))
    invite2 = request("INVITE", f"sip:alice@{host}", [
        ("Via", f"SIP/2.0/UDP {host}:{provider_port};branch=z9hG4bKsmoke2"),
        ("Max-Forwards", "70"),
        ("From", f"<sip:caller@{host}>;tag=p1"),
        ("To", f"<sip:alice@{host}>"),
        ("Call-ID", call_id2),
        ("CSeq", "1 INVITE"),
        ("Contact", f"<sip:caller@{host}:{provider_port}>"),
        ("Content-Type", "application/sdp"),
    ], sdp_body(media.getsockname()[1], host))
    provider.sock.sendto(invite2, provider.contact)
    status, headers, body, _ = recv_sip(provider.sock, time.time() + args.timeout, 200)
    results.append(check(status == 200, "v2: the line answered the provider's INVITE with 200 OK",
                         "status=" + str(status)))
    remote = sdp_port(body)
    results.append(check(remote is not None, "v2: SDP media port negotiated",
                         "port=" + str(remote)))
    if status != 200 or remote is None:
        return finish(proc, provider, results, args)

    media2 = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    media2.bind((host, 0))
    media2.settimeout(1.0)
    provider.sock.sendto(request("ACK", f"sip:alice@{host}", [
        ("Via", f"SIP/2.0/UDP {host}:{provider_port};branch=z9hG4bKsmoke2ack"),
        ("From", f"<sip:caller@{host}>;tag=p1"),
        ("To", headers.get("to", "")),
        ("Call-ID", call_id2),
        ("CSeq", "1 ACK"),
    ]), provider.contact)

    sent, got, energy = exchange_rtp(media2, host, remote)
    results.append(check(got > 0, "v2: RTP audio returned on the line's call",
                         f"sent={sent} received={got} nonzero_samples={energy}"))

    # ── v2: BYE ────────────────────────────────────────────────────────────
    provider.sock.sendto(request("BYE", f"sip:alice@{host}", [
        ("Via", f"SIP/2.0/UDP {host}:{provider_port};branch=z9hG4bKsmoke2bye"),
        ("From", f"<sip:caller@{host}>;tag=p1"),
        ("To", headers.get("to", "")),
        ("Call-ID", call_id2),
        ("CSeq", "2 BYE"),
    ]), provider.contact)
    status, _, _, _ = recv_sip(provider.sock, time.time() + args.timeout, 200)
    results.append(check(status == 200, "v2: BYE answered with 200"))

    return finish(proc, provider, results, args)


def finish(proc, provider, results, args):
    provider.stop = True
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


if __name__ == "__main__":
    sys.exit(main())
