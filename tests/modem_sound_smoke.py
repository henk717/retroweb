#!/usr/bin/env python3
"""Exercise host-side sound, serial dial timing and persisted settings with a PTY.

A fake host audio player takes 1.2 seconds instead of requiring speakers; it
also verifies that the file passed to it is the embedded WAV. Linux only.
"""
import http.client, json, os, pathlib, pty, select, socket, subprocess, sys, tempfile, termios, time, wave


def freeport():
    s = socket.socket(); s.bind(('127.0.0.1', 0)); p = s.getsockname()[1]; s.close(); return p


def api(port, method, path, data=None):
    c = http.client.HTTPConnection('127.0.0.1', port, timeout=5)
    c.request(method, path, None if data is None else json.dumps(data), {'Content-Type':'application/json'})
    r = c.getresponse(); body = r.read(); assert r.status == 200, (r.status, body); c.close(); return json.loads(body)


def wait_for(predicate, timeout=8):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        result = predicate()
        if result: return result
        time.sleep(.05)
    raise AssertionError('timed out waiting for condition')


def read_until(fd, marker, timeout=5):
    end = time.monotonic() + timeout; out = b''
    while time.monotonic() < end:
        if select.select([fd], [], [], .05)[0]:
            out += os.read(fd, 65536)
            if marker in out: return out
    raise AssertionError(('serial output timed out', out, marker))

binary = str(pathlib.Path(sys.argv[1]).resolve()); ape = '--ape' in sys.argv
with tempfile.TemporaryDirectory(prefix='retroweb-modem-sound-') as tmp:
    root = pathlib.Path(tmp); bin_dir = root/'bin'; bin_dir.mkdir(); marker = root/'player.log'; fail = root/'fail';
    player = bin_dir/'pw-play'
    player.write_text('''#!/usr/bin/python3
import os, sys, time, wave
with wave.open(sys.argv[1]) as w:
    assert w.getnchannels() == 1 and w.getsampwidth() == 2 and 18 < w.getnframes()/w.getframerate() < 19
with open(os.environ['SOUND_TEST_LOG'], 'a') as f: f.write('start\\n')
if os.path.exists(os.environ['SOUND_TEST_FAIL']): sys.exit(1)
time.sleep(1.2)
with open(os.environ['SOUND_TEST_LOG'], 'a') as f: f.write('end\\n')
''')
    player.chmod(0o755)
    master, slave = pty.openpty(); serial = os.ttyname(slave); port = freeport()
    cfg = root/'config.toml'; cfg.write_text(f'listen="127.0.0.1:{port}"\ndata_dir="{root}/data"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\n')
    log = root/'server.log'; out = log.open('w+')
    env = dict(os.environ, PATH=str(bin_dir), SOUND_TEST_LOG=str(marker), SOUND_TEST_FAIL=str(fail), NO_COLOR='1', RUST_LOG='info')
    command = (['/bin/sh',binary] if ape else [binary])+['run','-c',str(cfg)]
    proc = subprocess.Popen(command, cwd=root, stdout=out, stderr=subprocess.STDOUT, env=env)
    try:
        def status():
            if proc.poll() is not None: raise RuntimeError(log.read_text(errors='replace'))
            try: return api(port,'GET','/_api/status')
            except (OSError, http.client.HTTPException): return None
        st = wait_for(status,30); settings=st['settings']; assert settings['modem_dial_sound_enabled'] is True
        c=http.client.HTTPConnection('127.0.0.1',port,timeout=5);c.request('GET','/');r=c.getresponse();ui=r.read();c.close()
        assert b'cfgModemSound' in ui and b'Play dial-up sound on server' in ui
        settings.update(virtual_modem_enabled=True, modem_serial_port=serial, modem_custom_dials=[{'dial_number':'42','command':'/bin/cat'}])
        api(port,'POST','/_api/settings',settings)
        wait_for(lambda: 'virtual Hayes modem command port ready' in log.read_text(errors='replace'))
        def markers(): return marker.read_text().splitlines() if marker.exists() else []
        def restart_modem():
            count=log.read_text(errors='replace').count('virtual Hayes modem command port ready')
            settings['virtual_modem_enabled']=False; api(port,'POST','/_api/settings',settings); time.sleep(.65)
            settings['virtual_modem_enabled']=True; api(port,'POST','/_api/settings',settings)
            wait_for(lambda: log.read_text(errors='replace').count('virtual Hayes modem command port ready') > count)
            termios.tcflush(master,termios.TCIOFLUSH)
        # Default on: the actual CONNECT must be after the host player completes.
        start=time.monotonic();os.write(master,b'ATD2\r');wait_for(lambda: markers()==['start'])
        r,_,_=select.select([master],[],[],.5)
        initial=os.read(master,65536) if r else b''
        assert b'CONNECT' not in initial
        got=initial+read_until(master,b'CONNECT'); assert time.monotonic()-start >= 1.1 and markers()==['start','end'],(got,markers())
        # The sound setting is independent of the modem worker; no active PPP teardown.
        before=log.read_text(errors='replace').count('virtual Hayes modem command port ready')
        settings['modem_dial_sound_enabled']=False;api(port,'POST','/_api/settings',settings);time.sleep(.6)
        assert log.read_text(errors='replace').count('virtual Hayes modem command port ready')==before
        assert json.loads((root/'data/runtime_state.json').read_text())['modem_dial_sound_enabled'] is False
        legacy=dict(settings);legacy.pop('modem_dial_sound_enabled');api(port,'POST','/_api/settings',legacy)
        assert api(port,'GET','/_api/status')['settings']['modem_dial_sound_enabled'] is False
        restart_modem();start=time.monotonic();os.write(master,b'ATD42\r');read_until(master,b'CONNECT');assert time.monotonic()-start < 1.0 and markers()==['start','end']
        # An enabled custom route also waits; disabling during playback interrupts it.
        settings['modem_dial_sound_enabled']=True;api(port,'POST','/_api/settings',settings);restart_modem()
        os.write(master,b'ATD42\r');wait_for(lambda: markers()==['start','end','start'])
        settings['modem_dial_sound_enabled']=False;start=time.monotonic();api(port,'POST','/_api/settings',settings)
        read_until(master,b'CONNECT');assert time.monotonic()-start < 1.0 and markers()==['start','end','start']
        # Player failure is nonfatal, and never blocks waiting for the recording.
        settings['modem_dial_sound_enabled']=True;api(port,'POST','/_api/settings',settings);restart_modem();fail.touch()
        start=time.monotonic();os.write(master,b'ATD2\r');read_until(master,b'CONNECT');assert time.monotonic()-start < 1.0
        wait_for(lambda:'dial-up sound unavailable' in log.read_text(errors='replace'))
        print('PASS: default-on host playback, CONNECT timing, PPP/custom dials, live toggle, persistence, old clients and audio failure')
    finally:
        proc.terminate()
        try: proc.wait(timeout=5)
        except subprocess.TimeoutExpired: proc.kill();proc.wait()
        os.close(master);os.close(slave);out.close()
