#!/usr/bin/env python3
"""Scripted MSNP multi-party (group chat) test; not a substitute for a real client.

A Messenger client invites further participants into the switchboard it is
already on. The server keeps one room per conversation, hands out the room
id with the invitation, and fans every message out to all members.
"""
import hashlib,http.client,json,os,pathlib,re,socket,struct,subprocess,sys,tempfile,threading,time
from http.server import BaseHTTPRequestHandler,ThreadingHTTPServer
bin=str(pathlib.Path(sys.argv[1]).resolve()); isape=bin.endswith('.com'); exe=(['/bin/sh',bin] if isape else [bin])
def port():
 s=socket.socket();s.bind(('127.0.0.1',0));p=s.getsockname()[1];s.close();return p
class Mock(BaseHTTPRequestHandler):
 def do_POST(self):
  self.rfile.read(int(self.headers['content-length']));data=b'{"choices":[{"message":{"role":"assistant","content":"mock reply"}}]}'
  self.send_response(200);self.send_header('Content-Length',str(len(data)));self.end_headers();self.wfile.write(data)
 def log_message(self,*a):pass
llm=ThreadingHTTPServer(('127.0.0.1',0),Mock)
threading.Thread(target=llm.serve_forever,daemon=True).start()

def wait_log(path,pattern,timeout=20):
 """Wait until the server log contains the pattern."""
 deadline=time.time()+timeout
 while time.time()<deadline:
  text=path.read_text(errors='replace')
  if pattern in text:return text
  time.sleep(.2)
 raise AssertionError(('log line not found',pattern))

import sys as _sys,pathlib as _pathlib
_sys.path.insert(0,str(_pathlib.Path(__file__).resolve().parent))
from smoke_ports import wait_ports_free as _wait_ports_free
def wait_ports_free(ports=None,timeout=30):
 """Wait until no server of a previous run still listens on these ports."""
 return _wait_ports_free(ports if ports is not None else (1863,25999,5190,15190,15191),timeout)

def line(f):
 l=f.readline();assert l,l;return l.decode().strip()

def payload(text):
 return ('MIME-Version: 1.0\r\nContent-Type: text/plain; charset=UTF-8\r\n\r\n'+text).encode()

class Client:
 """A Messenger client with its own notification server connection."""
 def __init__(self,email,http_port):
  self.email=email
  self.ns=socket.create_connection(('127.0.0.1',1863),timeout=10);self.ns.settimeout(10);self.nf=self.ns.makefile('rb')
  self.cmd('VER 1 MSNP8 CVR0')
  self.cmd('USR 2 TWN I '+email)
  token=self.passport(email,http_port)
  reply=self.cmd('USR 3 TWN S '+token)
  assert reply.startswith('USR 3 OK'),reply
  self.cmd('CHG 4 NLN 0')
 def passport(self,email,http_port):
  c=http.client.HTTPConnection('127.0.0.1',http_port,timeout=10)
  c.request('GET','http://login.passport.com/login',headers={'Host':'login.passport.com','Authorization':'Passport1.4 sign-in='+email.replace('@','%40')+',pwd=secret'})
  r=c.getresponse();r.read();hdr=dict(r.getheaders());c.close()
  token=re.search("from-PP='([^']+)'",str(hdr));assert token,str(hdr)
  return token.group(1)
 def cmd(self,x):
  if not x.endswith('\r\n'):x=x+'\r\n'
  self.ns.sendall(x.encode());expected=x.split()[0]+' '+x.split()[1]
  while True:
   l=line(self.nf)
   if l.startswith('MSG '):self.nf.read(int(l.split()[-1]));continue
   if l.startswith(expected):return l
 def read_until(self,prefix,timeout=15):
  deadline=time.time()+timeout
  while time.time()<deadline:
   l=line(self.nf)
   if l.startswith(prefix):return l
  raise AssertionError(('no line starting with',prefix))
 def switchboard(self):
  xfr=self.cmd('XFR 5 SB');ticket=xfr.split()[-1]
  sb=socket.create_connection(('127.0.0.1',1863),timeout=10);sb.settimeout(10);sf=sb.makefile('rb')
  sb.sendall(f'USR 1 {self.email} {ticket}\r\n'.encode())
  reply=line(sf);assert reply.startswith('USR 1 OK'),reply
  return sb,sf

def send_msg(sb,sf,trid,text):
 body=payload(text);sb.sendall(f'MSG {trid} A {len(body)}\r\n'.encode()+body)
 while True:
  l=line(sf)
  if l.startswith('ACK '):return l
  if l.startswith('MSG '):return l

def read_msg(sf,timeout=15):
 deadline=time.time()+timeout
 while time.time()<deadline:
  l=line(sf)
  if l.startswith('MSG '):
   return l,sf.read(int(l.split()[-1]))
 return None

def read_line(sf,prefix,timeout=15):
 deadline=time.time()+timeout
 while time.time()<deadline:
  l=line(sf)
  if l.startswith(prefix):return l
 raise AssertionError(('no line starting with',prefix))

with tempfile.TemporaryDirectory(prefix='retroweb-msn-room-') as tmp:
 root=pathlib.Path(tmp);data=root/'data';(data/'mail').mkdir(parents=True)
 salt='test-salt';pw=hashlib.sha256((salt+':retroweb-mail:secret').encode()).hexdigest()
 accounts={}
 for user in ['alice','bob','carol']:
  email=user+'@hotmail.com'
  accounts[email]=dict(email=email,username=user,domain='hotmail.com',full_name=user.title(),provider='hotmail',salt=salt,password_hash=pw,created_date='1998-11-28')
 (data/'mail/accounts.json').write_text(json.dumps(accounts));(data/'bots.json').write_text(json.dumps([]))
 (data/'aim-screen-names.json').write_text(json.dumps({'version':1,'entries':{}}))
 http_port=port();cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{http_port}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\n')
 env=dict(os.environ,NO_COLOR='1')
 wait_ports_free([1863, 25999, 5190, 15190, 15191])
 log=(root/'server.log').open('w+');p=subprocess.Popen(exe+['run','-c',str(cfg)],cwd=root,stdout=log,stderr=log,env=env)
 try:
  for i in range(400):
   if p.poll() is not None:raise RuntimeError((root/'server.log').read_text())
   try:socket.create_connection(('127.0.0.1',1863),.2).close();break
   except OSError:time.sleep(.1)
  else:raise RuntimeError((root/'server.log').read_text())
  startup=wait_log(root/'server.log','native MSN TCP listener ready')
  alice=Client('alice@hotmail.com',http_port)
  bob=Client('bob@hotmail.com',http_port)
  carol=Client('carol@hotmail.com',http_port)
  print('PASS three Messenger clients signed in',flush=True)
  # Alice opens a switchboard and invites Bob.
  alice_sb,alice_sf=alice.switchboard()
  alice_sb.sendall(b'CAL 2 bob@hotmail.com\r\n')
  ringing=line(alice_sf);assert ringing.startswith('CAL 2 RINGING'),ringing
  room=ringing.split()[3]
  # Bob receives the invitation on his notification connection.
  rng=bob.read_until('RNG ');parts=rng.split();assert len(parts)==7,parts
  assert parts[1]==room,(parts,room)
  ticket=parts[4]
  # Bob accepts and joins the room.
  bob_sb=socket.create_connection(('127.0.0.1',1863),timeout=10);bob_sb.settimeout(10);bob_sf=bob_sb.makefile('rb')
  bob_sb.sendall(f'ANS 1 bob@hotmail.com {ticket} {room}\r\n'.encode())
  iro=read_line(bob_sf,'IRO ');assert 'alice@hotmail.com' in iro,iro
  ans=read_line(bob_sf,'ANS ');assert ans=='ANS 1 OK',ans
  # Alice sees the new member of the room.
  join=read_line(alice_sf,'JOI ');assert join.startswith('JOI bob@hotmail.com'),join
  print('PASS a second member joined the switchboard room',flush=True)
  # Alice speaks; Bob hears it on his switchboard.
  send_msg(alice_sb,alice_sf,3,'Hello Bob, this is the group')
  got=read_msg(bob_sf);assert got is not None,'bob did not receive the group message'
  head,body=got;assert head.startswith('MSG alice@hotmail.com'),head
  assert b'Hello Bob, this is the group' in body,body
  # Bob answers; Alice hears it.
  send_msg(bob_sb,bob_sf,2,'Hello Alice from the group')
  got=read_msg(alice_sf);assert got is not None,'alice did not receive the reply'
  head,body=got;assert head.startswith('MSG bob@hotmail.com'),head
  assert b'Hello Alice from the group' in body,body
  print('PASS group messages reach every member of the room',flush=True)
  # A third member joins the same room.
  alice_sb.sendall(b'CAL 4 carol@hotmail.com\r\n')
  ringing=line(alice_sf);assert ringing.startswith('CAL 4 RINGING'),ringing
  assert ringing.split()[3]==room,(ringing,room)
  rng=carol.read_until('RNG ');parts=rng.split();assert parts[1]==room,(parts,room)
  carol_sb=socket.create_connection(('127.0.0.1',1863),timeout=10);carol_sb.settimeout(10);carol_sf=carol_sb.makefile('rb')
  carol_sb.sendall(f'ANS 1 carol@hotmail.com {parts[4]} {room}\r\n'.encode())
  members=[];answer=None
  while True:
   l=line(carol_sf)
   if l.startswith('IRO '):members.append(l.split()[4])
   elif l.startswith('ANS '):answer=l;break
  assert answer=='ANS 1 OK',answer
  assert 'alice@hotmail.com' in members and 'bob@hotmail.com' in members,members
  join=read_line(alice_sf,'JOI ');assert join.startswith('JOI carol@hotmail.com'),join
  print('PASS a third member joined the same room',flush=True)
  # Carol speaks; Alice and Bob both hear her.
  send_msg(carol_sb,carol_sf,3,'Hello everyone')
  for who,sf in (('alice',alice_sf),('bob',bob_sf)):
   got=read_msg(sf);assert got is not None,f'{who} did not receive the third member message'
   head,body=got;assert head.startswith('MSG carol@hotmail.com'),head
   assert b'Hello everyone' in body,body
  print('PASS the message of the third member reached the whole room',flush=True)
  # When Bob leaves, the others are told.
  bob_sb.sendall(b'OUT\r\n')
  bye=read_line(alice_sf,'BYE ');assert 'bob@hotmail.com' in bye,bye
  print('PASS leaving the room notifies the other members',flush=True)
  alice_sb.close();carol_sb.close();bob_sb.close()
  alice.ns.close();bob.ns.close();carol.ns.close()
 finally:
  p.terminate()
  try:p.wait(timeout=5)
  except subprocess.TimeoutExpired:p.kill();p.wait()
  log.close()
  if sys.exc_info()[0]:print((root/'server.log').read_text(errors='replace')[-12000:],file=sys.stderr)
llm.shutdown()
