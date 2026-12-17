#!/usr/bin/env python3
"""Regression: guarded modem commands work from BBS, console and PPP sessions."""
import http.client,json,os,pathlib,pty,select,socket,subprocess,sys,tempfile,time
binary=str(pathlib.Path(sys.argv[1]).resolve())
def api(p,m,u,d=None):
 c=http.client.HTTPConnection('127.0.0.1',p,timeout=8);c.request(m,u,None if d is None else json.dumps(d),{'Content-Type':'application/json'});r=c.getresponse();x=r.read();c.close();return r.status,json.loads(x)
def wait(f,timeout=30):
 t=time.monotonic()+timeout
 while time.monotonic()<t:
  try:
   r=f()
   if r:return r
  except (OSError,ValueError,http.client.HTTPException):pass
  time.sleep(.05)
 raise AssertionError('startup timeout')
class Serial:
 def __init__(self,fd):self.fd=fd;self.buf=b''
 def send(self,b):os.write(self.fd,b)
 def until(self,needle,timeout=15):
  t=time.monotonic()+timeout
  while needle not in self.buf:
   if time.monotonic()>t:raise AssertionError((needle,self.buf[-3000:]))
   if select.select([self.fd],[],[],.1)[0]:self.buf+=os.read(self.fd,65536)
  i=self.buf.index(needle)+len(needle);r,self.buf=self.buf[:i],self.buf[i:];return r
 def escape(self):time.sleep(1.2);self.send(b'+++');self.until(b'\r\nOK\r\n',8)
with tempfile.TemporaryDirectory(prefix='retroweb-online-') as tmp:
 root=pathlib.Path(tmp);data=root/'data';(data/'bbs').mkdir(parents=True);(data/'bbs/settings.toml').write_text('banner_delay_ms=0\ndefault_display="text"\n')
 with socket.socket() as sk:sk.bind(('127.0.0.1',0));web=sk.getsockname()[1]
 cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{web}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\n')
 master,slave=pty.openpty();s=Serial(master);log=(root/'log').open('w+');proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(cfg)],cwd=root,stdout=log,stderr=subprocess.STDOUT,env=dict(os.environ,NO_COLOR='1'))
 try:
  st=wait(lambda:api(web,'GET','/_api/status')[1]['settings']);st.update(virtual_modem_enabled=True,modem_serial_port=os.ttyname(slave),modem_dial_sound_enabled=False);assert api(web,'POST','/_api/settings',st)[0]==200
  wait(lambda:'virtual Hayes modem command port ready' in (root/'log').read_text(errors='replace'))
  assert api(web,'POST','/_api/modem-routes',[{'dial_number':'55521','label':'shell','route_type':'console','command':'exec /bin/sh -i'}])[0]==200
  wait(lambda:(root/'log').read_text(errors='replace').count('virtual Hayes modem command port ready')>=2)
  s.send(b'ATD5\r');s.until(b'CONNECT\r\n');s.until(b'Choice: ');s.escape();s.send(b'ATO\r');s.until(b'CONNECT\r\n');s.escape();s.send(b'ATH\r');s.until(b'OK');s.until(b'NO CARRIER')
  s.send(b'ATD55521\r');s.until(b'CONNECT\r\n');s.until(b'$ ');s.escape();s.send(b'ATZ\r');s.until(b'OK');s.until(b'NO CARRIER')
  s.send(b'ATD2\r');s.until(b'CONNECT\r\n');s.escape();s.send(b'ATH\r');s.until(b'OK');s.until(b'NO CARRIER');s.send(b'AT\r');s.until(b'OK')
  print('PASS: generic CONNECT without a detectable peer rate, guarded +++, ATO, ATH, ATZ, and redial across BBS, console, PPP')
 finally:
  proc.terminate()
  try:proc.wait(timeout=10)
  except subprocess.TimeoutExpired:proc.kill();proc.wait()
  os.close(master);os.close(slave);log.close()
