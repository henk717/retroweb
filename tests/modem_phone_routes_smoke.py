#!/usr/bin/env python3
"""End-to-end serial modem phone directory / Telnet and legacy-program test."""
import tomllib
import http.client, json, os, pathlib, pty, select, socket, subprocess, sys, tempfile, threading, time
binary=str(pathlib.Path(sys.argv[1]).resolve())
def phone_route(**fields):
 return dict(label='', route_type='', dial_number='', command='', sip_trunk=dict(server='',username='',password='',realm=''), modem_mode='') | fields
def api(p, method, path, data=None):
 c=http.client.HTTPConnection('127.0.0.1',p,timeout=8); c.request(method,path,None if data is None else json.dumps(data),{'Content-Type':'application/json'}); r=c.getresponse(); body=r.read(); c.close(); return r.status,json.loads(body)
def wait(fn, seconds=25):
 end=time.monotonic()+seconds
 while time.monotonic()<end:
  try:
   value=fn()
   if value:return value
  except (OSError,ValueError,http.client.HTTPException):pass
  time.sleep(.05)
 raise AssertionError('timed out')
class Serial:
 def __init__(self,fd): self.fd=fd; self.buf=b''
 def send(self,b): os.write(self.fd,b)
 def until(self,marker,seconds=15):
  end=time.monotonic()+seconds
  while marker not in self.buf:
   if time.monotonic()>end: raise AssertionError((marker,self.buf[-1000:]))
   if select.select([self.fd],[],[],.1)[0]: self.buf+=os.read(self.fd,65536)
  n=self.buf.index(marker)+len(marker); out,self.buf=self.buf[:n],self.buf[n:]; return out
 def clear(self):
  self.buf=b''
  while select.select([self.fd],[],[],.05)[0]: os.read(self.fd,65536)
with tempfile.TemporaryDirectory(prefix='retroweb-phone-') as tmp:
 root=pathlib.Path(tmp); data=root/'data';data.mkdir(); (data/'runtime_state.json').write_text(json.dumps({'modem_custom_dials':[{'dial_number':'55501','command':"dd bs=1 count=4 2>/dev/null | tr '[:lower:]' '[:upper:]'"}]}))
 with socket.socket() as sk: sk.bind(('127.0.0.1',0)); webport=sk.getsockname()[1]
 cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{webport}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\n')
 master,slave=pty.openpty(); serial=Serial(master); log=(root/'log').open('w+'); proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(cfg)],stdout=log,stderr=subprocess.STDOUT,cwd=root,env=dict(os.environ,NO_COLOR='1'))
 try:
  state=wait(lambda:api(webport,'GET','/_api/status')[1]); settings=state['settings']; assert settings['modem_custom_dials'][0]['dial_number']=='55501'; assert not settings['modem_custom_dials'][0]['route_type']
  settings.update(virtual_modem_enabled=True,modem_serial_port=os.ttyname(slave),modem_dial_sound_enabled=False); assert api(webport,'POST','/_api/settings',settings)[0]==200
  wait(lambda:'virtual Hayes modem command port ready' in (root/'log').read_text(errors='replace'))
  serial.send(b'ATD55501\r'); serial.until(b'CONNECT'); serial.send(b'abcd'); assert b'ABCD' in serial.until(b'NO CARRIER')
  server=socket.socket();server.bind(('127.0.0.1',0));server.listen(1);server.settimeout(15);serverport=server.getsockname()[1]; seen=[]
  def peer():
   conn,_=server.accept();conn.settimeout(10)
   try:
    # Negotiations deliberately split at awkward boundaries; IAC escapes a data 0xff.
    conn.sendall(b'\xff\xfb');time.sleep(.04);conn.sendall(b'\x01\xff\xfb\x00\xff\xfd\x00\xff\xfd\x18\xff\xfa\x18\x01\xff\xf0HELLO\xff\xff!\r\x00')
    buf=b''
    while b'USER\r\x00\xff\xff' not in buf or b'ANSI' not in buf:
     chunk=conn.recv(4096)
     if not chunk:break
     buf+=chunk
    seen.append(buf);conn.sendall(b'BYE');time.sleep(.15)
   finally:conn.close()
  t=threading.Thread(target=peer,daemon=True);t.start()
  routes=[settings['modem_custom_dials'][0],phone_route(dial_number='55502',label='Test BBS',route_type='telnet',command=f'127.0.0.1:{serverport}')]
  assert api(webport,'POST','/_api/modem-routes',routes)[0]==200
  # The manager restarts the serial modem after any route change.
  wait(lambda:(root/'log').read_text(errors='replace').count('virtual Hayes modem command port ready')>=2)
  serial.clear();serial.send(b'ATDT55502\r'); serial.until(b'CONNECT'); data=serial.until(b'HELLO\xff!\r\x00'); assert b'\xff\xfb' not in data
  serial.send(b'USER\r\x00\xff'); assert b'BYE' in serial.until(b'NO CARRIER');t.join(10);assert seen and b'USER\r\x00\xff\xff' in seen[0] and b'ANSI' in seen[0],seen
  saved=api(webport,'GET','/_api/status')[1]['settings']['modem_custom_dials'];assert saved==routes
  # Guarded +++ / ATO / ATH and unguarded pluses over a live Telnet connection.
  srv2=socket.socket();srv2.bind(('127.0.0.1',0));srv2.listen(1);srv2.settimeout(10);peer_port=srv2.getsockname()[1];raw=[]
  def peer2():
   conn,_=srv2.accept();conn.settimeout(15);acc=b''
   try:
    conn.sendall(b'READY')
    while b'A++B' not in acc: acc+=conn.recv(1024)
    conn.sendall(b'OKREMOTE')
    while True:
     part=conn.recv(1024)
     if not part:break
     acc+=part
   except (socket.timeout,ConnectionResetError): pass
   finally:raw.append(acc);conn.close();srv2.close()
  second=threading.Thread(target=peer2,daemon=True);second.start()
  route2=phone_route(dial_number='55504',label='Second',route_type='telnet',command=f'127.0.0.1:{peer_port}')
  routes.append(route2)
  before=(root/'log').read_text(errors='replace').count('virtual Hayes modem command port ready')
  assert api(webport,'POST','/_api/modem-routes',routes)[0]==200
  wait(lambda:(root/'log').read_text(errors='replace').count('virtual Hayes modem command port ready')>before)
  serial.clear();serial.send(b'ATD55504\r');serial.until(b'READY');serial.send(b'A++B');serial.until(b'OKREMOTE')
  time.sleep(1.15);serial.send(b'+++');serial.until(b'OK');serial.send(b'ATO\r');serial.until(b'CONNECT')
  time.sleep(1.15);serial.send(b'+++');serial.until(b'OK');serial.send(b'ATH\r');serial.until(b'OK')
  second.join(10); assert raw and b'A++B' in raw[0] and b'+++' not in raw[0],raw
  serial.send(b'AT\r');serial.until(b'OK')
  assert api(webport,'POST','/_api/modem-routes',routes+[{'dial_number':'5','route_type':'telnet','command':'example.org','label':''}])[0]==400
  assert api(webport,'POST','/_api/modem-routes',routes+[{'dial_number':'4','route_type':'telnet','command':'example.org','label':''}])[0]==400
  assert api(webport,'POST','/_api/modem-routes',routes+[{'dial_number':'55502','route_type':'program','command':'x','label':''}])[0]==400
  assert api(webport,'POST','/_api/modem-routes',routes+[{'dial_number':'55503','route_type':'telnet','command':'host:99999','label':''}])[0]==400
  assert tomllib.loads(cfg.read_text())['modem_custom_dials']==routes
  # A refused connection returns NO CARRIER without announcing CONNECT.
  with socket.socket() as unused: unused.bind(('127.0.0.1',0)); unavailable=unused.getsockname()[1]
  changed=[routes[0],dict(routes[1],command=f'127.0.0.1:{unavailable}'),routes[2]]
  before=(root/'log').read_text(errors='replace').count('virtual Hayes modem command port ready')
  assert api(webport,'POST','/_api/modem-routes',changed)[0]==200
  wait(lambda:(root/'log').read_text(errors='replace').count('virtual Hayes modem command port ready')>before)
  serial.clear();serial.send(b'ATD55502\r');failed=serial.until(b'NO CARRIER');assert b'CONNECT' not in failed
  # Restart retains directory and its legacy entry.
  proc.terminate();proc.wait(timeout=5)
  proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(cfg)],stdout=log,stderr=subprocess.STDOUT,cwd=root,env=dict(os.environ,NO_COLOR='1'))
  wait(lambda:api(webport,'GET','/_api/status')[1]['settings']['modem_custom_dials']==changed)
  print('PASS: migrated legacy program, serial Telnet negotiation/escaping/EOF, persisted routes and invalid/reserved/duplicate validation')
 finally:
  proc.terminate()
  try:proc.wait(timeout=5)
  except subprocess.TimeoutExpired:proc.kill();proc.wait()
  os.close(master);os.close(slave);log.close()
