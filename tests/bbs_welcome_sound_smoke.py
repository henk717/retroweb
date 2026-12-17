#!/usr/bin/env python3
"""Release-binary PTY tests for opt-in ANSI and RIP welcome sound."""
import http.client, json, os, pathlib, pty, select, socket, subprocess, sys, tempfile, time
binary=str(pathlib.Path(sys.argv[1]).resolve())
def api(port, method, path, data=None):
 c=http.client.HTTPConnection('127.0.0.1',port,timeout=5);c.request(method,path,None if data is None else json.dumps(data),{'Content-Type':'application/json'});r=c.getresponse();raw=r.read();c.close();assert r.status==200,(r.status,raw);return json.loads(raw)
def wait(fn, timeout=30):
 end=time.monotonic()+timeout
 while time.monotonic()<end:
  try:
   x=fn()
   if x:return x
  except (OSError,http.client.HTTPException):pass
  time.sleep(.05)
 raise AssertionError('startup timed out')
class Serial:
 def __init__(self,fd):self.fd=fd;self.buf=b''
 def send(self,b):os.write(self.fd,b)
 def until(self,marker,timeout=30):
  end=time.monotonic()+timeout
  while marker not in self.buf:
   if time.monotonic()>end:raise AssertionError((marker,self.buf[-2000:]))
   if select.select([self.fd],[],[],.1)[0]:self.buf+=os.read(self.fd,65536)
  n=self.buf.index(marker)+len(marker);a,self.buf=self.buf[:n],self.buf[n:];return a
RIP=b'!|1\x1b0000$BEEP$$BEEP$$ALARM$$BEEP$$MUSIC$\r\n'; ANSI=b'\x1b[NT180O4L8C E G > C4 < G E C4\x0e'
def run(display, enabled, toggle=False):
 with tempfile.TemporaryDirectory(prefix='retroweb-sound-test-') as tmp:
  root=pathlib.Path(tmp);data=root/'data';(data/'bbs').mkdir(parents=True)
  (data/'bbs/settings.toml').write_text(f'idle_timeout_seconds=120\nbanner_delay_ms=0\ndefault_display="{display}"\nansi_music={str(enabled).lower()}\n')
  with socket.socket() as sock:sock.bind(('127.0.0.1',0));port=sock.getsockname()[1]
  cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{port}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\n')
  master,slave=pty.openpty();line=Serial(master);log=(root/'log').open('w+');proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(cfg)],stdout=log,stderr=subprocess.STDOUT,cwd=root,env=dict(os.environ,NO_COLOR='1'))
  try:
   st=wait(lambda:api(port,'GET','/_api/status')['settings']);st.update(virtual_modem_enabled=True,modem_serial_port=os.ttyname(slave),modem_dial_sound_enabled=False);api(port,'POST','/_api/settings',st);wait(lambda:'virtual Hayes modem command port ready' in (root/'log').read_text(errors='replace'))
   line.send(b'ATD5\r');start=line.until(b'Choice: ')
   assert (RIP in start)==(enabled and display=='rip'),(display,enabled,'rip startup')
   assert (ANSI in start)==(enabled and display=='ansi'),(display,enabled,'ansi startup')
   if toggle:
    line.send(b'N\r');line.until(b'): ');line.send(b'Sound User\r');line.until(b'Password (not echoed): ');line.send(b'testpass\r');line.until(b'Confirm password: ');line.send(b'testpass\r');line.until(b'Command: ')
    line.send(b'V\r');line.until(b'Choice (Enter keeps settings): ');line.send(b'S\r');result=line.until(b'Command: ')
    assert b'Welcome sound enabled.' in result
    assert (RIP in result)==(display=='rip')
    assert (ANSI in result)==(display=='ansi')
    line.send(b'V\r');line.until(b'Choice (Enter keeps settings): ');line.send(b'S\r');off=line.until(b'Command: ')
    assert b'Welcome sound disabled.' in off
    assert RIP not in off and ANSI not in off
  finally:
   proc.terminate()
   try:proc.wait(timeout=5)
   except subprocess.TimeoutExpired:proc.kill();proc.wait()
   os.close(master);os.close(slave);log.close()
for mode in ('rip','ansi','text'):
 run(mode,True)
 run(mode,False,toggle=True)
print('PASS: RIP built-in jingle, ANSI melody and text silence; startup setting and session toggle')
