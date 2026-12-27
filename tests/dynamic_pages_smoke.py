#!/usr/bin/env python3
"""Offline HTTP smoke test: scripted forum/session, JSON radio, Navigator settings and pacing.
Usage: python3 tests/dynamic_pages_smoke.py PATH_TO_RETROWEB
"""
import concurrent.futures
import http.client
import http.server
import json
import pathlib
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time
import urllib.parse

binary = str(pathlib.Path(sys.argv[1]).resolve())
with open(binary, "rb") as f:
    runner = [binary] if f.read(4) == b"\x7fELF" else ["/bin/sh", binary]
demo = pathlib.Path(__file__).resolve().parents[1] / "assets/dynamic/_example-retroscript"

class Feeds(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_): pass

    def do_GET(self):
        if self.path == "/radio":
            data = [{"stationuuid": "fixture", "name": "Fixture MP3", "bitrate": 128,
                     "url_resolved": "http://example.test/stream.mp3"}]
        else:
            data = {"features": [{"properties": {"place": "Fixture data", "mag": 3.2}}]}
        body = json.dumps(data).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Feeds)
threading.Thread(target=server.serve_forever, daemon=True).start()
try:
    with tempfile.TemporaryDirectory(prefix="retroweb-dynamic-smoke-") as tmp:
        root = pathlib.Path(tmp)
        site = root / "data/dynamic/_example-retroscript"
        shutil.copytree(demo, site)
        manifest = site / "site.toml"
        config = manifest.read_text().replace("weather = true", "weather = false")
        config = re.sub(r'url = "https://earthquake[^"]+"', f'url = "http://127.0.0.1:{server.server_port}/earthquake"', config)
        config = re.sub(r'url = "https://de1.api.radio-browser[^"]+"', f'url = "http://127.0.0.1:{server.server_port}/radio"', config)
        config += '\n[[routes]]\npath = "/bytes.txt"\ntemplate = "bytes.txt"\ncontent_type = "text/plain"\n'
        manifest.write_text(config)
        (site / "bytes.txt").write_text("x" * 4096)
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            port = sock.getsockname()[1]
        cfg = root / "config.toml"
        cfg.write_text(f'listen="127.0.0.1:{port}"\ndata_dir="{root}/data"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\nmodem_profile="unlimited"\n')
        log = (root / "log").open("w+")
        proc = subprocess.Popen(runner + ["run", "-c", str(cfg)], cwd=root, stdout=log, stderr=log)
        try:
            def request(path, fields=None, cookie=None):
                connection = http.client.HTTPConnection("127.0.0.1", port, timeout=30)
                hdr = {"Connection": "close"}
                if cookie: hdr["Cookie"] = cookie
                if fields is not None: hdr["Content-Type"] = "application/x-www-form-urlencoded"
                connection.request("POST" if fields is not None else "GET", path,
                                   urllib.parse.urlencode(fields) if fields is not None else None, hdr)
                response = connection.getresponse()
                result = response.status, {k.lower(): v for k, v in response.getheaders()}, response.read()
                connection.close()
                return result

            for _ in range(300):
                if proc.poll() is not None: raise RuntimeError((root / "log").read_text())
                try:
                    status, headers, shell = request("/")
                    break
                except OSError:
                    time.sleep(.1)
            else: raise RuntimeError("startup timeout")
            assert status == 200 and b'cfgModemProfile' in shell and b'playModemSound' not in shell
            base = "/_proxy/http://sim.retroweb.org/"
            def csrf(body):
                return re.search(rb'name="_csrf" value="([0-9a-f]{64})"', body).group(1).decode()
            status, headers, body = request(base)
            assert status == 200 and b"Fixture MP3" in body and b"Fixture data" in body, body[:1000]
            assert f"Path={base}" in headers["set-cookie"], headers
            cookie = headers["set-cookie"].split(";")[0]
            status, headers, body = request(base, {"action":"Register","username":"smoke","password":"unique-test-password","_csrf":csrf(body)}, cookie)
            assert status == 200 and b"Signed in as" in body, body[:1000]
            cookie = headers["set-cookie"].split(";")[0]
            status, headers, body = request(base, {"action":"post","subject":"Hello","body":"<test>","_csrf":csrf(body)}, cookie)
            assert status == 302 and headers["location"].startswith(base), (status, headers, body[:1000])
            status, headers, body = request(base, cookie=cookie)
            assert status == 200 and b"Hello" in body and b"&lt;test&gt;" in body
            status, headers, body = request(base+"listen.pls?station=fixture", cookie=cookie)
            assert status == 200 and headers["content-type"] == "audio/x-scpls" and b"File1=http://example.test/stream.mp3" in body
            modem_cookie = "rw_modem=v90_56k; rw_browser=0123456789abcdef0123456789abcdef"
            start = time.monotonic()
            with concurrent.futures.ThreadPoolExecutor(max_workers=2) as pool:
                for status, headers, body in pool.map(lambda _:request(base+"bytes.txt", cookie=modem_cookie), range(2)):
                    assert status == 200 and body == b"x"*4096
            assert time.monotonic()-start >= 1.2, "concurrent portal assets exceeded the selected modem rate"
            print("PASS: dynamic page, scoped session, forum post/redirect, playlist, settings and shared modem rate")
        finally:
            proc.terminate()
            try: proc.wait(timeout=5)
            except subprocess.TimeoutExpired: proc.kill();proc.wait()
            log.close()
finally:
    server.shutdown()
    server.server_close()
