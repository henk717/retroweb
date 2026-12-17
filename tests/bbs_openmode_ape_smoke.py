#!/usr/bin/env python3
"""Linux PTY integration for the DOS file-open access-mode test fixture."""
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
fixture=root_project/'tests/fixtures/MODETEST.COM'
if not fixture.exists():
 # MODETEST.COM is a build product of the checked-in assembly source, so a clean
 # checkout has to assemble it before the door can be seeded with it.
 subprocess.run(['nasm','-f','bin',str(root_project/'tests/fixtures/dos_openmode.asm'),str(fixture)],check=True)
binary=str(pathlib.Path(sys.argv[1]).resolve())
with tempfile.TemporaryDirectory(prefix='RetroWeb open mode ') as tmp:
 root=pathlib.Path(tmp);data=root/'data';game=data/'bbs-doors/mode';game.mkdir(parents=True);(data/'bbs').mkdir()
 (game/'MODETEST.COM').write_bytes(fixture.read_bytes());(game/'door.toml').write_text('name="Mode Test"\nexecutable="MODETEST.COM"\ndrop_file="DOOR.SYS"\n');(data/'bbs/settings.toml').write_text('idle_timeout_seconds = 120\n')
 master,slave=pty.openpty();line=Serial(master);port=freeport();config=root/'config.toml';config.write_text(f'listen="127.0.0.1:{port}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\n');log=root/'server.log';out=log.open('w+');proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(config)],cwd=root,stdout=out,stderr=subprocess.STDOUT,env=dict(os.environ,NO_COLOR='1',RUST_LOG='info'))
 try:
  def status():
   if proc.poll() is not None:raise RuntimeError(log.read_text(errors='replace'))
   return api(port,'GET','/_api/status')
  settings=wait(status)['settings'];settings.update(virtual_modem_enabled=True,modem_serial_port=os.ttyname(slave),modem_dial_sound_enabled=False);api(port,'POST','/_api/settings',settings);wait(lambda:'virtual Hayes modem command port ready' in log.read_text(errors='replace'))
  line.send(b'ATD5\r');line.until(b'CONNECT');line.until(b'Choice: ');line.send(b'N\r');line.until(b'): ');line.send(b'Test User\r');line.until(b'Password (not echoed): ');line.send(b'testpass\r');line.until(b'Confirm password: ');line.send(b'testpass\r');line.until(b'Command: ')
  line.send(b'D\r');m=line.until(b'Door: ');assert b'[1] Mode Test' in m;line.send(b'1\r');line.until(b'Returned to RetroWeb BBS.',timeout=40);line.until(b'Command: ')
  result=(game/'RESULT.TXT').read_bytes();assert result==b'P',('DOS open test stage',result)
  print('PASS: DOS 3Dh/6Ch mode 4 opens read-only, ordinary read-write succeeds, invalid mode remains rejected')
 except BaseException:
  out.flush();print('SERVER LOG:',log.read_text(errors='replace')[-6000:]);raise
 finally:
  proc.terminate()
  try:proc.wait(timeout=5)
  except subprocess.TimeoutExpired:proc.kill();proc.wait()
  os.close(master);os.close(slave);out.close()
