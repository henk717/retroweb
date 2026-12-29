#!/usr/bin/env python3
"""Check that public version strings follow Cargo.toml, not release-specific literals.

Usage: python3 tests/version_smoke.py PATH_TO_RETROWEB [--ape]
"""
import http.client
import http.server
import os
import pathlib
import socket
import subprocess
import sys
import tempfile
import threading
import time
import tomllib

repo = pathlib.Path(__file__).resolve().parents[1]
version = tomllib.loads((repo / 'Cargo.toml').read_text())['package']['version']
binary = str(pathlib.Path(sys.argv[1]).resolve())
command = (['/bin/sh', binary] if '--ape' in sys.argv else [binary])
assert subprocess.check_output(command + ['--version'], text=True).strip() == f'retroweb {version}'
agent = []
received = threading.Event()


class Feed(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        agent.append(self.headers.get('User-Agent'))
        body = b'<rss version="2.0"><channel><title>Local test</title></channel></rss>'
        self.send_response(200)
        self.send_header('Content-Type', 'application/rss+xml')
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)
        received.set()

    def log_message(self, *args):
        pass


with http.server.ThreadingHTTPServer(('127.0.0.1', 0), Feed) as feed:
    threading.Thread(target=feed.serve_forever, daemon=True).start()
    try:
        with tempfile.TemporaryDirectory(prefix='retroweb-version-') as tmp:
            root = pathlib.Path(tmp)
            with socket.socket() as sock:
                sock.bind(('127.0.0.1', 0))
                port = sock.getsockname()[1]
            cfg = root / 'config.toml'
            cfg.write_text(f'listen="127.0.0.1:{port}"\nmail_enabled=false\n'
                           'browservice_enabled=false\nadmin_token="test-version"\n'
                           '[[rss_feeds]]\nname="Local test"\n'
                           f'url="http://127.0.0.1:{feed.server_port}/rss"\n')

            def get(path, headers=None, method='GET'):
                conn = http.client.HTTPConnection('127.0.0.1', port, timeout=5)
                try:
                    conn.request(method, path, headers=headers or {})
                    resp = conn.getresponse()
                    return resp.status, resp.getheader('Server'), resp.read()
                finally:
                    conn.close()

            log_path = root / 'server.log'
            with log_path.open('w') as log:
                proc = subprocess.Popen(command + ['run', '-c', str(cfg)], cwd=root, stdout=log,
                                        stderr=subprocess.STDOUT, env=dict(os.environ, RUST_LOG='info', NO_COLOR='1'))
                try:
                    for _ in range(300):
                        if proc.poll() is not None:
                            raise RuntimeError(log_path.read_text(errors='replace'))
                        try:
                            locked = get('/')
                            break
                        except (OSError, http.client.HTTPException):
                            time.sleep(.1)
                    else:
                        raise RuntimeError('server did not start')
                    expected_header = f'RetroWeb/{version} (Cosmopolitan-APE)'
                    for status, server, body in (locked, get('/', {'X-Admin-Token': 'test-version'}),
                                                 get('http://www.retroweb.org/status.html')):
                        assert status == 200 and server == expected_header, (status, server)
                        assert f'RetroWeb v{version}'.encode() in body
                    assert get('/', method='HEAD')[:2] == (200, expected_header)
                    assert received.wait(timeout=10), 'local feed did not receive request'
                    assert agent[0] == f'RetroWeb/{version} (+self-hosted-retro-rss-aggregator)', agent
                    assert f'RetroWeb v{version} ready' in log_path.read_text(errors='replace')
                    print(f'PASS: {version} in CLI, startup, both Studio auth states, diagnostics, Server header and feed User-Agent')
                finally:
                    proc.terminate()
                    try:
                        proc.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        proc.kill()
                        proc.wait()
    finally:
        feed.shutdown()
