#!/usr/bin/env python3
"""Linux PTY fault injection: a fake separate emulator resets COM1 but remains alive.

Usage: python3 tests/bbs_door_bridge_failure_smoke.py /path/to/retroweb.com
The fake companion establishes the actual guard and serial protocol, then
resets COM1. It checks bounded BBS recovery, child termination, and retained logs.
"""
import http.client, json, os, pathlib, pty, select, shutil, socket, subprocess, sys, tempfile, time

def freeport():
    with socket.socket() as s: s.bind(('127.0.0.1', 0)); return s.getsockname()[1]
def api(port, method, path, data=None):
    c = http.client.HTTPConnection('127.0.0.1', port, timeout=3)
    c.request(method, path, None if data is None else json.dumps(data), {'Content-Type':'application/json'})
    r = c.getresponse(); b = r.read(); c.close(); assert r.status == 200, (r.status, b); return json.loads(b)
def wait(f, timeout=30):
    end = time.monotonic()+timeout
    while time.monotonic()<end:
        try:
            result=f()
            if result: return result
        except (OSError, http.client.HTTPException): pass
        time.sleep(.05)
    raise AssertionError('timeout waiting for BBS')
class Serial:
    def __init__(self, fd): self.fd=fd; self.buf=b''
    def send(self, b): os.write(self.fd,b)
    def until(self, marker, timeout=20):
        end=time.monotonic()+timeout
        while marker not in self.buf:
            if time.monotonic()>end: raise AssertionError((marker,self.buf[-2000:]))
            if select.select([self.fd],[],[],.2)[0]: self.buf+=os.read(self.fd,65536)
        n=self.buf.index(marker)+len(marker); self.buf=self.buf[n:]

binary=str(pathlib.Path(sys.argv[1]).resolve())
project=pathlib.Path(__file__).resolve().parents[1]
with tempfile.TemporaryDirectory(prefix='retroweb-bridge-failure-') as tmp:
    root=pathlib.Path(tmp); data=root/'data'; (data/'bbs').mkdir(parents=True)
    runtime=root/'fake-runtime'; runtime.mkdir(); (runtime/'commands').mkdir(); (runtime/'etc').mkdir()
    shutil.copy(project/'third_party/dosemu-runtime/freedos.img', runtime/'freedos.img')
    (runtime/'dosemu2.com').write_text('''#!/bin/sh
exec python3 "$(dirname "$0")/fake.py" "$@"
''')
    (runtime/'fake.py').write_text('''import os,re,socket,struct,sys,time
with open("fake.log", "w") as f: f.write("fake companion started\\n")
guard=socket.create_connection(("127.0.0.1",int(os.environ["RETROWEB_DOSEMU_GUARD_PORT"])))
conf=sys.argv[sys.argv.index("-I")+1]
port=int(re.search(r"tcp:127\\.0\\.0\\.1:(\\d+)",conf).group(1))
s=socket.create_connection(("127.0.0.1",port)); s.sendall(b"FAKE COM1 CONNECTED\\r\\n")
time.sleep(.5)
s.setsockopt(socket.SOL_SOCKET,socket.SO_LINGER,struct.pack("ii",1,0)); s.close()
time.sleep(30)
''')
    config=root/'config.toml'; port=freeport(); master,slave=pty.openpty(); ser=Serial(master)
    config.write_text(f'listen="127.0.0.1:{port}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\n')
    out=(root/'server.log').open('w+'); env=dict(os.environ, RETROWEB_DOSEMU_DIR=str(runtime), NO_COLOR='1', RUST_LOG='info')
    p=subprocess.Popen(['/bin/sh',binary,'run','-c',str(config)],cwd=root,stdout=out,stderr=subprocess.STDOUT,env=env)
    try:
        settings=wait(lambda:api(port,'GET','/_api/status'))['settings']
        settings.update(virtual_modem_enabled=True,modem_serial_port=os.ttyname(slave),modem_dial_sound_enabled=False)
        api(port,'POST','/_api/settings',settings)
        wait(lambda:'virtual Hayes modem command port ready' in (root/'server.log').read_text(errors='replace'))
        ser.send(b'ATD5\r'); ser.until(b'CONNECT'); ser.until(b'Choice: ');ser.send(b'N\r');ser.until(b'): ');ser.send(b'Test User\r');ser.until(b'Password (not echoed): ');ser.send(b'testpass\r');ser.until(b'Confirm password: ');ser.send(b'testpass\r');ser.until(b'Command: ')
        ser.send(b'D\r'); ser.until(b'Door: '); ser.send(b'1\r'); ser.until(b'FAKE COM1 CONNECTED')
        ser.until(b'Door failed to start or run. Returning to BBS.', timeout=15); ser.until(b'Command: ')
        log=(root/'server.log').read_text(errors='replace'); assert 'COM1 disconnected but emulator did not exit' in log, log
        stages=list((data/'bbs').glob('.door-run-*')); assert len(stages)==1, stages
        assert (stages[0]/'dosemu.log').exists() and (stages[0]/'fake.log').exists()
        print('PASS: reset COM1 from a still-running companion returns to BBS, terminates it, and retains logs (Linux PTY)')
    except BaseException:
        out.flush();print('SERVER LOG:',(root/'server.log').read_text(errors='replace')[-10000:]);raise
    finally:
        p.terminate()
        try:p.wait(timeout=5)
        except subprocess.TimeoutExpired:p.kill();p.wait()
        out.close();os.close(master);os.close(slave)
