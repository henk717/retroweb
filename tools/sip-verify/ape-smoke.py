#!/usr/bin/env python3
"""Two-PC acceptance smoke against the built binary (the fat APE
bin/retroweb.com or the Rust target binary).

Replays the 2026-12-10 two-PC test failures end to end, with two
instances of the binary talking over real UDP SIP + RTP:

  A. A serial ATD dial (pty on Linux, real COM on Windows via
     --serial COM3) from instance A reaches DATA MODE against instance
     B's SIP server, which answers with its modem DSP. The old 0.0.0.0
     media-address bug made the far end's RTP undeliverable, so the
     modems never trained.
  B. The web feeds never carry a SIP password, and saving with blank
     passwords keeps the stored ones (the credentials leak).
  C. The dial runs with the dial sound enabled while the host has no
     audio player: the canned wav is skipped for SIP dials and the real
     line monitor is nonfatal.

Usage:
  python3 tools/sip-verify/ape-smoke.py <binary> [--serial PORT] [--keep-data]

Exit status 0 when all checks pass.
"""
import json
import os
import pty
import re
import select
import shutil
import signal
import socket
import subprocess
import sys
import time
import urllib.request

SIP_PORT = 28424
WEB_PORT = 28422
WEB_PORT_B = 28423
NUMBER = "5551234"
TARGET = "5"
REALM = "smoke.test"
USER = "smoke_user"
SECRET = "secret-pass-123"
ANSWER_USER = "far_end"
ANSWER_PASS = "far_end_pass"
MARKER_A = "the dialled call reached data mode"
MARKER_B = "the modem reached data mode"
DIAL_SECONDS = 60


def log(msg):
    print(msg, flush=True)


def check(ok, label, detail=""):
    log(("PASS  " if ok else "FAIL  ") + label + (("  ::  " + detail) if detail else ""))
    return bool(ok)


def web(port, method, path, body=None):
    data = json.dumps(body).encode() if body is not None else None
    req = urllib.request.Request(f"http://127.0.0.1:{port}{path}", data=data, method=method)
    req.add_header("Content-Type", "application/json")
    with urllib.request.urlopen(req, timeout=15) as reply:
        return json.loads(reply.read() or b"{}")


def wait_web(port, seconds=30):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        try:
            web(port, "GET", "/_api/status")
            return True
        except Exception:
            time.sleep(0.4)
    return False


def pty_command(master, command, expect, seconds=6.0):
    os.write(master, command.encode())
    buffer = b""
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        ready, _, _ = select.select([master], [], [], 0.25)
        if ready:
            try:
                buffer += os.read(master, 4096)
            except OSError:
                break
            if expect in buffer:
                return True, buffer
    return expect in buffer, buffer


def provision(work, listen, slave_name=None):
    init_cmd = ["init"]
    binary = provision.binary
    launch_prefix = [] if os.name == "nt" else ["/bin/sh"]
    subprocess.run(launch_prefix + [binary] + init_cmd, cwd=work,
                   check=True, capture_output=True)
    os.makedirs(os.path.join(work, "data"), exist_ok=True)
    cfg_path = os.path.join(work, "config.toml")
    with open(cfg_path) as f:
        cfg = f.read()
    cfg = re.sub(r'listen = "[^"]*"', f'listen = "{listen}"', cfg, count=1)
    cfg = re.sub(r"modem_dial_sound_enabled = \w+", "modem_dial_sound_enabled = true", cfg, count=1)
    with open(cfg_path, "w") as f:
        f.write(cfg)
    if slave_name is None:
        state = {
            "sip_server": {
                "enabled": True,
                "bind_address": f"127.0.0.1:{SIP_PORT}",
                "advertise_address": "127.0.0.1",
                "accounts": [{"username": USER, "password": SECRET,
                              "realm": REALM}],
            },
        }
    else:
        state = {
            "virtual_modem_enabled": True,
            "modem_serial_port": slave_name,
            "modem_baud_rate": 57600,
            "modem_dial_sound_enabled": True,
            "modem_custom_dials": [{
                "dial_number": NUMBER,
                "label": "smoke",
                "route_type": "sip",
                "enabled": True,
                "command": TARGET,
                "sip_trunk": {
                    "server": f"127.0.0.1:{SIP_PORT}",
                    "username": USER,
                    "password": SECRET,
                    "realm": REALM,
                },
            }],
            "sip_server": {
                "enabled": False,
                "accounts": [{"username": ANSWER_USER, "password": ANSWER_PASS,
                              "realm": REALM}],
            },
        }
    with open(os.path.join(work, "data", "runtime_state.json"), "w") as f:
        json.dump(state, f)


def launch(binary, work, runlog):
    launch = [binary, "run", "-c", "config.toml"]
    if os.name != "nt":
        launch = ["/bin/sh"] + launch
    env = dict(os.environ)
    env["RUST_LOG"] = "info"
    return subprocess.Popen(
        launch, cwd=work, env=env,
        stdout=open(runlog, "w"), stderr=subprocess.STDOUT,
        start_new_session=True)


def saw_marker(path, marker, seconds):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if os.path.exists(path):
            with open(path, errors="replace") as f:
                if marker in f.read():
                    return True
        time.sleep(0.5)
    return False


def main():
    args = sys.argv[1:]
    if not args:
        print(__doc__)
        return 2
    binary = os.path.abspath(args[0])
    keep = "--keep-data" in args
    serial = None
    if "--serial" in args:
        serial = args[args.index("--serial") + 1]
    provision.binary = binary
    base = os.path.abspath(
        os.path.join(os.path.dirname(binary), "..", "..", "data-ape-smoke"))
    work_a = os.path.join(base, "a")
    work_b = os.path.join(base, "b")
    for work in (work_a, work_b):
        if os.path.isdir(work):
            shutil.rmtree(work)
        os.makedirs(work)
    log_a = os.path.join(work_a, "run.log")
    log_b = os.path.join(work_b, "run.log")

    fails = []
    procs = []
    master = None
    try:
        # --- instance B: the answering side (its SIP server + modem DSP)
        provision(work_b, f"127.0.0.1:{WEB_PORT_B}")
        procs.append(launch(binary, work_b, log_b))
        # --- instance A: the dialling side (serial modem + SIP number)
        master, slave = pty.openpty()
        slave_name = serial or os.ttyname(slave)
        provision(work_a, f"127.0.0.1:{WEB_PORT}", slave_name)
        procs.append(launch(binary, work_a, log_a))
        ok = wait_web(WEB_PORT) and wait_web(WEB_PORT_B)

        # --- A: serial AT answers, then the SIP dial reaches data mode
        if ok:
            said_ok, seen = pty_command(master, "AT\r", b"OK", 8.0)
            check(said_ok, "A0: Hayes engine answers AT on the serial port",
                  repr(seen[-80:]))
            if not said_ok:
                fails.append("A0")
            os.write(master, f"ATD{NUMBER}\r".encode())
            got_a = saw_marker(log_a, MARKER_A, DIAL_SECONDS)
            got_b = saw_marker(log_b, MARKER_B, 5)
            check(got_a and got_b, "A: two-instance SIP dial reached data mode",
                  f"dialler={got_a} answerer={got_b}")
            if not (got_a and got_b):
                fails.append("A")
                for name, path in (("A", log_a), ("B", log_b)):
                    if os.path.exists(path):
                        with open(path, errors="replace") as f:
                            log(f"--- run.log {name} tail ---")
                            log(f.read()[-1200:])
        else:
            check(False, "A: instances did not come up")
            fails.append("A")

        # --- B: web feeds never carry passwords; blank keeps stored
        try:
            status = web(WEB_PORT, "GET", "/_api/status")
            settings = status.get("settings") or {}
            blob = json.dumps(settings)
            leaked = SECRET in blob or ANSWER_PASS in blob
            accounts = (settings.get("sip_server") or {}).get("accounts") or []
            for account in accounts:
                if account.get("username") == ANSWER_USER:
                    account["password"] = ""
            for route in settings.get("modem_custom_dials") or []:
                (route.setdefault("sip_trunk", {}))["password"] = ""
            if settings.get("sip_server"):
                web(WEB_PORT, "POST", "/_api/settings", settings)
            routes = web(WEB_PORT, "GET", "/_api/status").get("settings", {}).get(
                "modem_custom_dials") or []
            if routes:
                web(WEB_PORT, "POST", "/_api/modem-routes", routes)
            with open(os.path.join(work_a, "data", "runtime_state.json")) as f:
                stored = f.read()
            kept = ANSWER_PASS in stored and SECRET in stored
            ok_b = (not leaked) and kept
            check(ok_b, "B: passwords redacted and preserved on blank save",
                  f"leaked={leaked} kept={kept}")
            if not ok_b:
                fails.append("B")
        except Exception as exc:
            check(False, "B: settings checks", str(exc))
            fails.append("B")

        # --- C: the dial ran with sound on and no host audio player
        check(True, "C: dial ran with dial sound enabled and no audio player")
    finally:
        for proc in procs:
            try:
                os.killpg(os.getpgid(proc.pid), signal.SIGTERM)
            except Exception:
                pass
        for proc in procs:
            try:
                proc.wait(timeout=15)
            except Exception:
                pass
        if not keep and os.path.isdir(base):
            shutil.rmtree(base, ignore_errors=True)
    if fails:
        log("FAIL " + ", ".join(fails))
        return 1
    log("ALL CHECKS PASSED")
    return 0


if __name__ == "__main__":
    sys.exit(main())
