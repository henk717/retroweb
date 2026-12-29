#!/usr/bin/env python3
"""One authoritative TOML file: migration, Web UI saves, and offline edits."""
import http.client
import json
import os
import pathlib
import socket
import subprocess
import sys
import tempfile
import time
import tomllib

binary = str(pathlib.Path(sys.argv[1]).resolve())
command = (['/bin/sh', binary] if '--ape' in sys.argv else [binary])

with tempfile.TemporaryDirectory(prefix='retroweb-config-') as tmp:
    root = pathlib.Path(tmp)
    data = root / 'data'
    data.mkdir()
    cfg = root / 'custom.toml'
    legacy = data / 'runtime_state.json'
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0))
        port = sock.getsockname()[1]
    cfg.write_text(f'# keep this comment\nlisten="127.0.0.1:{port}"\ndata_dir="{data}"\n'
                   'mail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\n'
                   'default_era="1998"\nadmin_token="old-toml"\n'
                   'modem_dial_sound_enabled=false\nunknown_option="keep"\n')
    previous = {'default_era': '2001', 'auto_era': False, 'admin_token_override': 'old-ui',
                'modem_profile': 'isdn_128k', 'modem_custom_dials': [
                    {'dial_number': '55501', 'command': 'cat', 'sip_trunk': {
                        'server': 'example.test', 'password': 'test-secret'}}]}
    legacy.write_text(json.dumps(previous))

    def api(method, path, body=None, token='old-ui'):
        conn = http.client.HTTPConnection('127.0.0.1', port, timeout=5)
        headers = {'Content-Type': 'application/json', 'X-Admin-Token': token}
        try:
            conn.request(method, path, None if body is None else json.dumps(body), headers)
            response = conn.getresponse()
            raw = response.read()
            return response.status, json.loads(raw)
        finally:
            conn.close()

    def start(token):
        log = (root / 'server.log').open('a')
        proc = subprocess.Popen(command + ['run', '-c', str(cfg)], cwd=root, stdout=log,
                                stderr=subprocess.STDOUT, env=dict(os.environ, NO_COLOR='1'))
        try:
            for _ in range(300):
                if proc.poll() is not None:
                    raise RuntimeError((root / 'server.log').read_text())
                try:
                    status, payload = api('GET', '/_api/status', token=token)
                    if status == 200 and 'settings' in payload:
                        return proc, log, payload['settings']
                except (OSError, http.client.HTTPException):
                    pass
                time.sleep(.1)
            raise RuntimeError('server did not start')
        except BaseException:
            stop(proc, log)
            raise

    def stop(proc, log):
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()
        log.close()

    proc, log, settings = start('old-ui')
    try:
        assert settings['default_era'] == '2001'
        assert settings['modem_profile'] == 'isdn_128k'
        assert settings['modem_dial_sound_enabled'] is False
        assert settings['modem_custom_dials'][0]['sip_trunk']['password'] == ''
        assert not legacy.exists()
        assert json.loads((data / 'runtime_state.json.migrated').read_text()) == previous
        settings['default_era'] = '2004'
        settings['modem_profile'] = 'unlimited'
        settings['modem_dial_sound_enabled'] = True
        assert api('POST', '/_api/settings', settings)[0] == 200
        assert api('POST', '/_api/admin-token', {'token': 'new-ui'})[0] == 200
        saved = tomllib.loads(cfg.read_text())
        assert saved['default_era'] == '2004' and saved['modem_profile'] == 'unlimited'
        assert saved['modem_dial_sound_enabled'] is True
        assert saved['admin_token'] == 'new-ui' and 'admin_token_override' not in saved
        assert saved['modem_custom_dials'][0]['sip_trunk']['password'] == 'test-secret'
        assert saved['mail_enabled'] is False and saved['unknown_option'] == 'keep'
        assert '# keep this comment' in cfg.read_text()
        assert not legacy.exists()
    finally:
        stop(proc, log)

    proc, log, settings = start('new-ui')
    try:
        assert settings['default_era'] == '2004' and settings['modem_profile'] == 'unlimited'
        assert settings['modem_dial_sound_enabled'] is True
    finally:
        stop(proc, log)

    # Manual edit while stopped wins even if a stale legacy file reappears.
    raw = cfg.read_text()
    assert '"2004"' in raw
    cfg.write_text(raw.replace('"2004"', '"2002"', 1))
    legacy.write_text(json.dumps(previous))
    proc, log, settings = start('new-ui')
    try:
        assert settings['default_era'] == '2002'
        assert settings['modem_profile'] == 'unlimited'
        assert api('POST', '/_api/admin-token', {'token': ''}, token='new-ui')[0] == 200
        assert tomllib.loads(cfg.read_text())['admin_token'] == ''
    finally:
        stop(proc, log)
    proc, log, settings = start('')
    try:
        assert settings['default_era'] == '2002'
        assert api('POST', '/_api/settings', settings, token='')[0] == 200
    finally:
        stop(proc, log)
    print('PASS: selected TOML, one-time migration, UI and password saves, preserved secrets, restart, manual edit, stale JSON ignored')
