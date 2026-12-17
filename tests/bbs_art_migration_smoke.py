#!/usr/bin/env python3
"""Check stock upgrades and customized art preservation using the release binary."""
import http.client, json, os, pathlib, pty, select, socket, subprocess, sys, tempfile, time

repo = pathlib.Path(__file__).resolve().parents[1]
binary = str(pathlib.Path(sys.argv[1]).resolve())
assets = repo / 'assets/bbs-classic'

def api(port, method, path, data=None):
    conn = http.client.HTTPConnection('127.0.0.1', port, timeout=4)
    conn.request(method, path, None if data is None else json.dumps(data), {'Content-Type':'application/json'})
    r = conn.getresponse(); body = r.read(); conn.close(); assert r.status == 200
    return json.loads(body)

def wait(fn, limit=40):
    end = time.monotonic() + limit
    while time.monotonic() < end:
        try:
            value = fn()
            if value: return value
        except (OSError, http.client.HTTPException): pass
        time.sleep(.05)
    raise AssertionError('timed out')

def check(stock, custom, version='previous-v4'):
    with tempfile.TemporaryDirectory(prefix='retroweb-art-upgrade-') as tmp:
        root = pathlib.Path(tmp); data = root / 'data'; art = data / 'bbs/art'; art.mkdir(parents=True)
        (art/stock).write_bytes((assets/version/stock).read_bytes())
        (art/custom).write_bytes(b'MY CUSTOM SCREEN\r\n')
        cfg=root/'config.toml'
        with socket.socket() as sock: sock.bind(('127.0.0.1',0)); port=sock.getsockname()[1]
        cfg.write_text(f'listen="127.0.0.1:{port}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\n')
        master,slave=pty.openpty();log=(root/'log').open('w+')
        proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(cfg)],cwd=root,stdout=log,stderr=subprocess.STDOUT,env=dict(os.environ,NO_COLOR='1'))
        try:
            settings=wait(lambda: api(port,'GET','/_api/status')['settings']);settings.update(virtual_modem_enabled=True,modem_serial_port=os.ttyname(slave),modem_dial_sound_enabled=False)
            api(port,'POST','/_api/settings',settings);wait(lambda:'virtual Hayes modem command port ready' in (root/'log').read_text(errors='replace'))
            os.write(master,b'ATD5\r'); wait(lambda: (art/stock).read_bytes() == (assets/stock).read_bytes())
            assert (art/custom).read_bytes() == b'MY CUSTOM SCREEN\r\n', custom
        finally:
            proc.terminate()
            try:proc.wait(timeout=5)
            except subprocess.TimeoutExpired:proc.kill();proc.wait()
            os.close(master);os.close(slave);log.close()

check('welcome.ans','main.rip')
check('main.rip','welcome.ans')
check('welcome.ans','main.rip','previous-v6')
check('main.rip','welcome.ans','previous-v6')
print('PASS: previous stock ANSI and RIP art upgraded; both kinds of sysop customization preserved')
