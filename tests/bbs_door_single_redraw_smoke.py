#!/usr/bin/env python3
"""Linux PTY: exactly one main menu after a door, even with a trailing Enter."""
import http.client, json, os, pathlib, pty, select, socket, subprocess, sys, tempfile, time, zipfile


def freeport():
    with socket.socket() as s: s.bind(('127.0.0.1', 0)); return s.getsockname()[1]

def api(port, method, path, data=None):
    c=http.client.HTTPConnection('127.0.0.1',port,timeout=5)
    c.request(method,path,None if data is None else json.dumps(data),{'Content-Type':'application/json'})
    r=c.getresponse(); raw=r.read(); c.close(); assert r.status == 200,(r.status,raw); return json.loads(raw)

def wait(f,timeout=40):
    end=time.monotonic()+timeout
    while time.monotonic()<end:
        try:
            x=f()
            if x:return x
        except (OSError,http.client.HTTPException):pass
        time.sleep(.05)
    raise AssertionError('server startup timeout')

def unpack(zip_path, dest):
    with zipfile.ZipFile(zip_path) as z:
        for info in z.infolist():
            name=info.filename.replace('\\','/')
            if '/' in name or name in ('','.','..'): raise ValueError(name)
            if not info.is_dir(): (dest/name).write_bytes(z.read(info))

class Serial:
    def __init__(self,fd):self.fd=fd;self.buf=b''
    def send(self,b): os.write(self.fd,b)
    def until_any(self,markers,timeout=30):
        end=time.monotonic()+timeout
        while True:
            found=[(self.buf.index(m),m) for m in markers if m in self.buf]
            if found:
                pos,m=min(found); self.buf=self.buf[pos+len(m):]; return m
            remaining=end-time.monotonic()
            if remaining<=0: raise AssertionError((markers,self.buf[-2500:]))
            if select.select([self.fd],[],[],min(.2,remaining))[0]:self.buf+=os.read(self.fd,65536)
    def until(self,marker,timeout=20):
        end=time.monotonic()+timeout
        while marker not in self.buf:
            remaining=end-time.monotonic()
            if remaining<=0: raise AssertionError((marker,self.buf[-2500:]))
            if select.select([self.fd],[],[],min(.2,remaining))[0]:self.buf+=os.read(self.fd,65536)
        n=self.buf.index(marker)+len(marker); out,self.buf=self.buf[:n],self.buf[n:];return out

root_project=pathlib.Path(__file__).resolve().parents[1]
binary=str(pathlib.Path(sys.argv[1]).resolve())
with tempfile.TemporaryDirectory(prefix='RetroWeb door pause ') as tmp:
 root=pathlib.Path(tmp);data=root/'data';good=data/'bbs-doors/good';bad=data/'bbs-doors/bad'
 for d in (good,bad,data/'bbs'):d.mkdir(parents=True)
 exe=(root_project/'third_party/oxide-door-check/OXIDECHK.EXE').read_bytes()
 for d in (good,bad):(d/'OXIDECHK.EXE').write_bytes(exe)
 (good/'door.toml').write_text('name="A Normal"\nexecutable="OXIDECHK.EXE"\ndrop_file="DORINFO1.DEF"\n')
 (bad/'door.toml').write_text('name="B Failing"\nexecutable="OXIDECHK.EXE"\narguments=[";"]\ndrop_file="DOOR.SYS"\n')
 (data/'bbs/settings.toml').write_text('idle_timeout_seconds = 120\ndefault_display = "' + (sys.argv[2] if len(sys.argv)>2 else 'ansi') + '"\n')
 master,slave=pty.openpty();line=Serial(master);port=freeport();config=root/'config.toml';config.write_text(f'listen="127.0.0.1:{port}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\n');log=root/'server.log';out=log.open('w+');proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(config)],cwd=root,stdout=out,stderr=subprocess.STDOUT,env=dict(os.environ,NO_COLOR='1',RUST_LOG='info'))
 try:
  def status():
   if proc.poll() is not None:raise RuntimeError(log.read_text(errors='replace'))
   return api(port,'GET','/_api/status')
  settings=wait(status)['settings'];settings.update(virtual_modem_enabled=True,modem_serial_port=os.ttyname(slave),modem_dial_sound_enabled=False);api(port,'POST','/_api/settings',settings);wait(lambda:'virtual Hayes modem command port ready' in log.read_text(errors='replace'))
  line.send(b'ATD5\r');line.until(b'CONNECT');line.until(b'Choice: ');line.send(b'N\r');line.until(b'): ');line.send(b'Test User\r');line.until(b'Password (not echoed): ');line.send(b'testpass\r');line.until(b'Confirm password: ');line.send(b'testpass\r');line.until(b'Command: ')
  line.send(b'D\r');menu=line.until(b'Door: ');assert b'[1] A Normal' in menu;line.send(b'1\r');line.until(b'[Q]uit:');time.sleep(.6);line.send(b'Q');line.until(b'Returned to RetroWeb BBS.');start=time.monotonic();line.send(b'\r');first=line.until(b'Command: ');elapsed=time.monotonic()-start;assert 2.8<=elapsed<8,('normal',elapsed)
  end=time.monotonic()+2;extra=line.buf;line.buf=b''
  while time.monotonic()<end:
   if select.select([master],[],[],.1)[0]:extra+=os.read(master,65536)
  assert b'Please choose a menu command.' not in extra, ('empty command rejected',extra[-3000:])
  assert b'Caller: Test User' not in extra, ('main menu was drawn again',extra[-3000:])
  assert b'!|1K' not in extra, ('RIP menu was torn down or redrawn',extra[-3000:])
  line.send(b'D\r');line.until(b'Door: ');line.send(b'2\r');line.until(b'See RetroWeb console for details.');start=time.monotonic();line.send(b'D\r');line.until(b'Command: ');elapsed=time.monotonic()-start;assert 2.8<=elapsed<8,('error',elapsed);line.until(b'Door: ')
  assert 'unsupported DOS door argument' in log.read_text(errors='replace')
  print('PASS: one main menu after trailing Enter; valid typeahead preserved; normal and failure pause (Linux PTY, '+(sys.argv[2] if len(sys.argv)>2 else 'ansi')+')')
 except BaseException:
  out.flush();print('SERVER LOG:',log.read_text(errors='replace')[-6000:]);raise
 finally:
  proc.terminate()
  try:proc.wait(timeout=5)
  except subprocess.TimeoutExpired:proc.kill();proc.wait()
  os.close(master);os.close(slave);out.close()
