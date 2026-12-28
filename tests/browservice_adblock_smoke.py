#!/usr/bin/env python3
"""Real viewport extension smoke: network block, CSS hide, allowed script, two tabs.

Usage: python3 tests/browservice_adblock_smoke.py <RetroWeb> [Chromium binary]
Without a browser argument, use RetroWeb's auto-detection (WebView2 on Windows).
All requests and extension files are local; no ad servers or stores needed.
"""
import http.client
import http.server
import json
import os
import pathlib
import re
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
import urllib.parse

binary = pathlib.Path(sys.argv[1]).resolve()
browser = str(pathlib.Path(sys.argv[2]).resolve()) if len(sys.argv) > 2 else None
hits = []


class Fixture(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        hits.append(self.path)
        if self.path.startswith('/ad-fixture.js'):
            body = b'window.adLoaded=true;'
            content_type = 'application/javascript'
        elif self.path.startswith('/good-fixture.js'):
            body = b'window.goodLoaded=true;'
            content_type = 'application/javascript'
        else:
            body = b'''<!doctype html><title>starting</title>
<div id="ad-box" style="background:red;width:200px;height:100px">Ad</div>
<div style="background:green;width:200px;height:100px">Content</div>
<script src="/ad-fixture.js"></script><script src="/good-fixture.js"></script>
<script>
window.addEventListener('load', function () {
  document.title = (window.adLoaded ? 'ad-loaded' : 'ad-blocked') + ':' +
    (getComputedStyle(document.getElementById('ad-box')).display === 'none' ? 'hidden' : 'visible') + ':' +
    (window.goodLoaded ? 'good-loaded' : 'good-blocked');
});
</script>'''
            content_type = 'text/html'
        self.send_response(200)
        self.send_header('Content-Type', content_type)
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def make_extension(path):
    path.mkdir(parents=True)
    (path / 'manifest.json').write_text(json.dumps({
        'manifest_version': 3,
        'name': 'RetroWeb Adblock Smoke',
        'version': '1.0',
        'permissions': ['declarativeNetRequest'],
        'host_permissions': ['http://127.0.0.1/*'],
        'declarative_net_request': {'rule_resources': [
            {'id': 'block', 'enabled': True, 'path': 'rules.json'},
        ]},
        'content_scripts': [{
            'matches': ['http://127.0.0.1/*'],
            'css': ['hide.css'],
            'run_at': 'document_start',
        }],
    }))
    (path / 'rules.json').write_text(json.dumps([{
        'id': 1, 'priority': 1, 'action': {'type': 'block'},
        'condition': {'urlFilter': '/ad-fixture.js', 'resourceTypes': ['script']},
    }]))
    (path / 'hide.css').write_text('#ad-box { display:none !important; }')


def wait(fn, seconds, desc):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        try:
            result = fn()
            if result:
                return result
        except (OSError, ValueError, http.client.HTTPException):
            pass
        time.sleep(.15)
    raise AssertionError('timed out: ' + desc)


def request(port, path):
    conn = http.client.HTTPConnection('127.0.0.1', port, timeout=30)
    try:
        conn.request('GET', path, headers={'Host': 'viewport.test:88', 'Connection': 'close'})
        response = conn.getresponse()
        return response.status, response.read()
    finally:
        conn.close()


def run_case(root, srv, enabled):
    root.mkdir()
    data = root / 'data with spaces'
    if enabled:
        make_extension(data / 'adblock')
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0))
        port = sock.getsockname()[1]
    config = root / 'config.toml'
    config.write_text(f'listen="127.0.0.1:{port}"\ndata_dir={json.dumps(data.as_posix())}\n'
                      'mail_enabled=false\nbrowservice_enabled=true\nrss_feeds=[]\n')
    env = dict(os.environ, NO_COLOR='1', RUST_LOG='info')
    env.pop('RETROWEB_BROWSER_BIN', None)
    if browser:
        env['RETROWEB_BROWSER_BIN'] = browser
    # Debug-only lifecycle timers; leave release smoke runs fast.
    check_idle_restart = enabled and os.environ.get('BV_ADBLOCK_TEST_IDLE') == '1'
    if check_idle_restart:
        env.update(RETROWEB_TEST_TAB_IDLE_MS='1500', RETROWEB_TEST_BROWSER_IDLE_MS='3500')
    with binary.open('rb') as f:
        elf = f.read(4) == b'\x7fELF'
    runner = [str(binary)] if elf or os.name == 'nt' else ['/bin/sh', str(binary)]
    log_path = root / 'log'
    with log_path.open('w') as log:
        proc = subprocess.Popen(runner + ['run', '-c', str(config)], cwd=root, env=env,
                                stdout=log, stderr=log, start_new_session=os.name != 'nt')
        try:
            def logs():
                return log_path.read_text(errors='replace')

            def capture_port():
                if proc.poll() is not None:
                    raise RuntimeError(logs())
                match = re.search(r'Transparent HTTP Capture\s*:\s*127\.0\.0\.1:(\d+)', logs())
                return int(match[1]) if match else None

            capture = wait(capture_port, 30, 'private HTTP listener')
            before = len(hits)
            expected = 'ad-blocked:hidden:good-loaded' if enabled else 'ad-loaded:visible:good-loaded'

            def view(wid):
                query = urllib.parse.urlencode({
                    'u': f'http://127.0.0.1:{srv.server_port}/{wid}',
                    'wid': wid, 'w': 640, 'h': 480, 'poll': 0, 's': '1',
                })
                status, body = request(capture, '/__bv__/frame.jpg?' + query)
                assert status == 200 and body.startswith(b'\xff\xd8'), (status, body[:300])
                def title():
                    status, payload = request(capture, '/__bv__/act?' + query + '&op=poll')
                    assert status == 200, (status, payload)
                    return json.loads(payload).get('title') == expected
                wait(title, 15, f'{wid}: {expected}')

            view('adblock-client-a')
            view('adblock-client-b')
            if check_idle_restart:
                wait(lambda: 'Stopping Browservice browser after 10 minutes' in logs(),
                     15, 'debug browser idle reaper')
                view('adblock-client-after-idle')
                assert len(re.findall(r'Browservice adblock extension (enabled|installed) in', logs())) >= 2, logs()
                print('PASS: adblock reinstalled after isolated profile idle restart', flush=True)
            seen = hits[before:]
            assert seen.count('/good-fixture.js') >= 1, seen
            if enabled:
                assert '/ad-fixture.js' not in seen, seen
                assert re.search(r'Browservice adblock extension (enabled|installed) in', logs()), logs()
                if os.name == 'nt' and browser is None:
                    assert 'Browservice adblock extension installed in Edge WebView2' in logs(), logs()
            else:
                assert '/ad-fixture.js' in seen, seen
            print(f'PASS: adblock {"on" if enabled else "off"}, two real JPEG viewports, '
                  f'{expected}, HTTP request hits: {seen}', flush=True)
        except Exception:
            print(log_path.read_text(errors='replace')[-16000:], file=sys.stderr)
            raise
        finally:
            if os.name == 'nt':
                proc.terminate()
            else:
                try:
                    os.killpg(proc.pid, signal.SIGTERM)
                except ProcessLookupError:
                    pass
            try:
                proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()


with tempfile.TemporaryDirectory(prefix='retroweb-adblock-smoke-') as tmp:
    server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Fixture)
    server.daemon_threads = True
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        run_case(pathlib.Path(tmp) / 'off', server, False)
        run_case(pathlib.Path(tmp) / 'on', server, True)
    finally:
        server.shutdown()
        server.server_close()
