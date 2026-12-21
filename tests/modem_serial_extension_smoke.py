#!/usr/bin/env python3
"""Phone-book serial extensions open without SIP accounts, and accept local dials."""
import http.client
import json
import os
from pathlib import Path
import pty
import select
import socket
import subprocess
import sys
import tempfile
import time

def api(port, method, path, body=None):
    con = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
    con.request(method, path, None if body is None else json.dumps(body),
                {"Content-Type": "application/json"})
    rsp = con.getresponse()
    result = (rsp.status, json.loads(rsp.read()))
    con.close()
    return result

def wait(condition, seconds=20):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        try:
            if value := condition():
                return value
        except (OSError, ValueError, http.client.HTTPException):
            pass
        time.sleep(0.05)
    raise AssertionError("timed out")

class Serial:
    def __init__(self, fd):
        self.fd = fd
        self.buffer = b""

    def send(self, data):
        os.write(self.fd, data)

    def until(self, text, timeout=8):
        end = time.monotonic() + timeout
        while text not in self.buffer:
            if time.monotonic() >= end:
                raise AssertionError((text, self.buffer))
            if select.select([self.fd], [], [], 0.1)[0]:
                self.buffer += os.read(self.fd, 65536)
        end = self.buffer.index(text) + len(text)
        result, self.buffer = self.buffer[:end], self.buffer[end:]
        return result

def main():
    binary = str(Path(sys.argv[1]).resolve())
    with tempfile.TemporaryDirectory(prefix="retroweb-extension-smoke-") as directory:
        root = Path(directory)
        data = root / "data"
        data.mkdir()
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            webport = sock.getsockname()[1]
        cfg = root / "config.toml"
        cfg.write_text(f'listen="127.0.0.1:{webport}"\ndata_dir="{data}"\n'
                       'mail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\n')
        m1, s1 = pty.openpty()
        m2, s2 = pty.openpty()
        caller, target = Serial(m1), Serial(m2)
        device = os.ttyname(s2)
        logpath = root / "log"
        with logpath.open("w+") as log:
            proc = subprocess.Popen(
                ["sh", binary, "run", "-c", str(cfg)], cwd=root,
                stdout=log, stderr=subprocess.STDOUT,
                env=dict(os.environ, NO_COLOR="1", RETROWEB_AIM_LISTEN="off",
                         RETROWEB_XFIRE_LISTEN="off", RETROWEB_MSN_LISTEN="off"),
            )
            try:
                status = wait(lambda: api(webport, "GET", "/_api/status")[1])
                settings = status["settings"]
                settings.update(virtual_modem_enabled=True, modem_serial_port=os.ttyname(s1),
                                modem_baud_rate=9600, modem_dial_sound_enabled=False, sip_lines=[])
                assert api(webport, "POST", "/_api/settings", settings)[0] == 200
                routes = [{"dial_number": "1337", "route_type": "serial",
                           "command": device, "label": "DOS PC"}]
                assert api(webport, "POST", "/_api/modem-routes", routes)[0] == 200
                assert api(webport, "POST", "/_api/modem-routes",
                           routes + [{"dial_number": "1338", "route_type": "serial",
                                      "command": "echo not-a-device"}])[0] == 400
                wait(lambda: any("virtual Hayes modem command port ready" in line and device in line
                                 for line in logpath.read_text(errors="replace").splitlines()))
                target.send(b"ATZ\r")
                target.until(b"OK")
                caller.send(b"ATD1337\r")
                target.until(b"RING")
                target.send(b"ATA\r")
                caller.until(b"CONNECT")
                target.until(b"CONNECT 9600")
                caller.send(b"\0\xffGAME-DIAL")
                target.send(b"\xfeGAME-ANSWER\0")
                target.until(b"\0\xffGAME-DIAL")
                caller.until(b"\xfeGAME-ANSWER\0")
                time.sleep(1.1)
                caller.send(b"+++")
                caller.until(b"OK")
                caller.send(b"ATH\r")
                target.until(b"NO CARRIER")
                caller.until(b"NO CARRIER")
                saved = api(webport, "GET", "/_api/status")[1]["settings"]
                assert saved["sip_lines"] == []
                assert saved["modem_custom_dials"][0]["route_type"] == "serial"
                print("PASS: internal serial extension provisioned by phone-book API, binary data and hangup")
            except Exception:
                print(logpath.read_text(errors="replace")[-6000:], file=sys.stderr)
                raise
            finally:
                proc.terminate()
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait()
                for fd in (m1, s1, m2, s2):
                    os.close(fd)

if __name__ == "__main__":
    main()
