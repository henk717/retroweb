#!/usr/bin/env python3
"""End-to-end PTY test: ANSI, RIP, opt-in music, public areas and XMODEM.
Usage: python3 tests/bbs_classic_smoke.py PATH_TO_RETROWEB
"""
import binascii,http.client,json,os,pathlib,pty,re,select,socket,subprocess,sys,tempfile,time
binary=str(pathlib.Path(sys.argv[1]).resolve())
def freeport():
 with socket.socket() as s:s.bind(('127.0.0.1',0));return s.getsockname()[1]
def api(p,method,path,obj=None):
 c=http.client.HTTPConnection('127.0.0.1',p,timeout=5);c.request(method,path,None if obj is None else json.dumps(obj),{'Content-Type':'application/json'});r=c.getresponse();b=r.read();c.close();assert r.status==200,(r.status,b);return json.loads(b)
def wait(fn,timeout=30):
 end=time.monotonic()+timeout
 while time.monotonic()<end:
  try:
   v=fn()
   if v:return v
  except (OSError,http.client.HTTPException):pass
  time.sleep(.05)
 raise AssertionError('startup timeout')
class Serial:
 def __init__(self,fd):self.fd=fd;self.buf=b'';self.history=b''
 def send(self,b):os.write(self.fd,b)
 def fill(self,timeout=20):
  if not select.select([self.fd],[],[],timeout)[0]:raise AssertionError(('serial timeout',self.buf[-2500:]))
  b=os.read(self.fd,65536);self.buf+=b;self.history+=b
 def until(self,marker,timeout=20):
  deadline=time.monotonic()+timeout
  while marker not in self.buf:
   left=deadline-time.monotonic()
   if left<=0:raise AssertionError((marker,self.buf[-2500:]))
   self.fill(min(.5,left)) if select.select([self.fd],[],[],min(.5,left))[0] else None
  n=self.buf.index(marker)+len(marker);data=self.buf[:n];self.buf=self.buf[n:];return data
 def exact(self,n,timeout=20):
  deadline=time.monotonic()+timeout
  while len(self.buf)<n:
   left=deadline-time.monotonic()
   if left<=0:raise AssertionError(('exact',n,len(self.buf),self.buf[-100:]))
   if select.select([self.fd],[],[],min(.5,left))[0]:self.fill(.5)
  b=self.buf[:n];self.buf=self.buf[n:];return b

def transfer(s,wanted,crc=True,retry=False):
 s.send(b'C' if crc else b'\x15');out=b'';block=1
 while True:
  first=s.exact(1)
  if first==b'\x04':s.send(b'\x06');break
  assert first==b'\x01',('SOH/EOT',first,s.buf[:80])
  frame=first+s.exact(132 if crc else 131)
  assert frame[1]==block and frame[2]==(255-block),(block,frame[:4])
  chunk=frame[3:131]
  if crc:assert int.from_bytes(frame[131:133],'big')==binascii.crc_hqx(chunk,0)
  else:assert frame[131]==sum(chunk)%256
  if retry:
   s.send(b'\x15');again=s.exact(len(frame));assert again==frame;retry=False
  s.send(b'\x06');out+=chunk;block=(block+1)&255
 assert out[:len(wanted)]==wanted and set(out[len(wanted):])<=set([0x1a]),(len(out),len(wanted))
 s.until(b'Transfer complete.');s.until(b'[Enter] Return');s.send(b'\r');return s.until(b'Command: ')

with tempfile.TemporaryDirectory(prefix='retroweb-classic-bbs-') as d:
 root=pathlib.Path(d);data=root/'data';board=data/'bbs';board.mkdir(parents=True);(board/'settings.toml').write_text('idle_timeout_seconds=30\nbanner_delay_ms=0\n')
 (board/'messages.json').write_text(json.dumps([{'author':'Old Caller','body':'A preserved message','time':1}]))
 master,slave=pty.openpty();serial=Serial(master);p=freeport();cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{p}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\nmodem_profile="unlimited"\n');log=root/'log';out=log.open('w+');proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(cfg)],cwd=root,stdout=out,stderr=subprocess.STDOUT,env=dict(os.environ,NO_COLOR='1'))
 try:
  settings=wait(lambda:api(p,'GET','/_api/status'))['settings'];settings.update(virtual_modem_enabled=True,modem_serial_port=os.ttyname(slave),modem_dial_sound_enabled=False);api(p,'POST','/_api/settings',settings);wait(lambda:'virtual Hayes modem command port ready' in log.read_text(errors='replace'))
  vault=board/'files';payload=bytes(range(256))+b'XMODEM\x00\xff';(vault/'ALPHA.BIN').write_bytes(payload);(vault/'link.bin').symlink_to(root/'secret');(board/'bulletins.txt').write_bytes(b'TODAY: MESSAGE FROM THE SYSOP\nBad \x1b[2J text\n')
  serial.send(b'ATD5\r');banner=serial.until(b'Choice: ');assert b'CONNECT' in banner and b'\x1b[' in banner and b'\xdb' in banner,banner
  serial.send(b'N\r');serial.until(b'): ');serial.send(b'Test Caller\r');serial.until(b'Password (not echoed): ');serial.send(b'testpass\r');serial.until(b'Confirm password: ');serial.send(b'testpass\r');menu=serial.until(b'Command: ');assert b'Welcome, Test Caller!' in menu and b'[F]ile vault' in menu and b'\xda' not in menu and b'\xc9' in menu,menu
  serial.send(b'R\r');r=serial.until(b'[Enter] Return');assert b'Old Caller: A preserved message' in r,r;serial.send(b'\r');serial.until(b'Command: ')
  serial.send(b'N\r');r=serial.until(b'[Enter] Return');assert b'TODAY: MESSAGE FROM THE SYSOP' in r and b'Bad [2J text' in r,r;serial.send(b'\r');serial.until(b'Command: ')
  serial.send(b'C\r');r=serial.until(b'[Enter] Return');assert b'Test Caller' in r;serial.send(b'\r');serial.until(b'Command: ')
  serial.send(b'V\r');serial.until(b'Choice (Enter keeps settings): ');serial.send(b'S\r');m=serial.until(b'Command: ');assert b'Welcome sound enabled.' in m and b'\x1b[N' in m and b'\x0e' in m,m
  serial.send(b'V\r');serial.until(b'Choice (Enter keeps settings): ');serial.send(b'T\r');m=serial.until(b'Command: ');assert b'Plain text display selected.' in m and b'\x1b[' not in m,m
  serial.send(b'V\r');serial.until(b'Choice (Enter keeps settings): ');serial.send(b'R\r');m=serial.until(b'Command: ');assert b'RIP graphics selected.' in m and b'!|*\r\n' in m and m.count(b'!|1M')==10 and b'R^M' in m,m
  # A RIP mouse area sends the same command and CR as the keyboard.
  serial.send(b'N\r');m=serial.until(b'Action (P/N/0): ');assert b'!|1K' in m and b'TODAY: MESSAGE FROM THE SYSOP' in m,m;serial.send(b'\r');serial.until(b'Command: ')
  def select_alpha():
   serial.send(b'F\r');listing=serial.until(b'Select file number, U=upload, 0=back: ');assert b'ALPHA.BIN' in listing and b'link.bin' not in listing,listing
   m=re.search(rb'\[\s*(\d+)\] ALPHA\.BIN',listing);assert m,listing
   serial.send(m.group(1)+b'\r');serial.until(b'Start XMODEM receive now. Ctrl-X cancels.');serial.until(b'\r\n')
  select_alpha();transfer(serial,payload,crc=True,retry=True)
  select_alpha();transfer(serial,payload,crc=False)
  select_alpha();serial.send(b'\x18');serial.until(b'Transfer cancelled');serial.until(b'[Enter] Return');serial.send(b'\r');serial.until(b'Command: ')
  serial.send(b'G\r');serial.until(b'NO CARRIER');assert 'Test Caller' in (board/'callers.log').read_text();assert json.loads((board/'messages.json').read_text())[0]['body']=='A preserved message'
  print('PASS: ANSI/CP437, public legacy messages, bulletins, caller log, text/RIP/sound, CRC/checksum XMODEM, retry, cancellation, symlink exclusion')
 except BaseException:
  out.flush();print('SERIAL:',repr(serial.history[-6000:]));print('LOG:',log.read_text(errors='replace')[-12000:]);raise
 finally:
  proc.terminate()
  try:proc.wait(timeout=5)
  except subprocess.TimeoutExpired:proc.kill();proc.wait()
  out.close();os.close(master);os.close(slave)
