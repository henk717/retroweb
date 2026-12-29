#!/usr/bin/env python3
"""Check both PPP routing toggles, independent persistence and older API clients."""
import http.client
import json
import pathlib
import socket
import subprocess
import sys
import tempfile
import time
import tomllib

binary = str(pathlib.Path(sys.argv[1]).resolve())
command = (['/bin/sh', binary] if '--ape' in sys.argv else [binary])
keys = ('ppp_external_mail_enabled', 'ppp_external_messenger_enabled')
with tempfile.TemporaryDirectory(prefix='retroweb-external-ppp-') as tmp:
    root = pathlib.Path(tmp)
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0))
        port = sock.getsockname()[1]
    cfg = root / 'config.toml'
    cfg.write_text(f'listen="127.0.0.1:{port}"\nmail_enabled=false\n'
                   'browservice_enabled=false\nrss_feeds=[]\n')

    def api(method, path, body=None):
        conn = http.client.HTTPConnection('127.0.0.1', port, timeout=5)
        try:
            conn.request(method, path, None if body is None else json.dumps(body),
                         {'Content-Type': 'application/json'})
            resp = conn.getresponse()
            raw = resp.read()
            assert resp.status == 200, (resp.status, raw)
            return raw
        finally:
            conn.close()

    def settings():
        return json.loads(api('GET', '/_api/status'))['settings']

    for restart in (False, True):
        with (root / 'server.log').open('a') as log:
            proc = subprocess.Popen(command + ['run', '-c', str(cfg)], cwd=root, stdout=log, stderr=subprocess.STDOUT)
            try:
                for _ in range(300):
                    if proc.poll() is not None:
                        raise RuntimeError((root / 'server.log').read_text(errors='replace'))
                    try:
                        current = settings()
                        break
                    except (OSError, http.client.HTTPException):
                        time.sleep(.1)
                else:
                    raise RuntimeError('server did not start')
                assert [current[key] for key in keys] == ([True, True] if restart else [False, False])
                if restart:
                    assert current['retro_services_only'] is True
                    continue
                html = api('GET', '/')
                for field in (b'cfgPppExternalMail', b'cfgPppExternalMessenger'):
                    assert field in html
                # The two choices can be enabled independently.
                current[keys[0]] = True
                api('POST', '/_api/settings', current)
                assert [settings()[key] for key in keys] == [True, False]
                current = settings()
                current[keys[1]] = True
                current['retro_services_only'] = True
                api('POST', '/_api/settings', current)
                # Older settings clients omit new fields; preserve both choices.
                for key in keys:
                    del current[key]
                api('POST', '/_api/settings', current)
                disk = tomllib.loads(cfg.read_text())
                assert all(disk[key] is True for key in keys)
                assert disk['retro_services_only'] is True
            finally:
                proc.terminate()
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait()
print('PASS: independent PPP service toggles, TOML persistence, restart, and backward-compatible settings API')
