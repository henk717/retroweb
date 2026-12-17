#!/usr/bin/env python3
"""Scripted OSCAR/NS/SB end-to-end test; not a substitute for Netscape 7."""
import hashlib,http.client,json,os,pathlib,re,socket,struct,subprocess,sys,tempfile,threading,time
from http.server import BaseHTTPRequestHandler,ThreadingHTTPServer
import sys as _sys,pathlib as _pathlib
_sys.path.insert(0,str(_pathlib.Path(__file__).resolve().parent))
from smoke_ports import wait_ports_free
bin=str(pathlib.Path(sys.argv[1]).resolve()); isape=bin.endswith('.com'); exe=(['/bin/sh',bin] if isape else [bin])
def port():
 s=socket.socket();s.bind(('127.0.0.1',0));p=s.getsockname()[1];s.close();return p
class Mock(BaseHTTPRequestHandler):
 def do_POST(self):
  self.rfile.read(int(self.headers['content-length']));data=b'{"choices":[{"message":{"role":"assistant","content":"mock reply"}}]}'
  self.send_response(200);self.send_header('Content-Length',str(len(data)));self.end_headers();self.wfile.write(data)
 def log_message(self,*a):pass
llm=ThreadingHTTPServer(('127.0.0.1',0),Mock);threading.Thread(target=llm.serve_forever,daemon=True).start()
def tlv(k,b):return struct.pack('!HH',k,len(b))+b
def tlvs(b):
 d={}
 while b:
  assert len(b)>=4;(k,n)=struct.unpack('!HH',b[:4]);assert len(b)>=4+n;d[k]=b[4:4+n];b=b[4+n:]
 return d
def snac(f,s,body=b'',id=1):return struct.pack('!HHHI',f,s,0,id)+body
def readn(s,n):
 b=b''
 while len(b)<n:
  x=s.recv(n-len(b))
  if not x:raise EOFError((n,b))
  b+=x
 return b
class Oscar:
 def __init__(self,p):
  self.s=socket.create_connection(('127.0.0.1',p),timeout=10);self.s.settimeout(10);self.seq=1;assert self.recv()[0]==1
 def send(self,ch,body):self.s.sendall(struct.pack('!BBHH',42,ch,self.seq,len(body))+body);self.seq+=1
 def recv(self):
  magic,ch,seq,n=struct.unpack('!BBHH',readn(self.s,6));assert magic==42;return ch,readn(self.s,n)
 def get(self,f,t):
  for i in range(30):
   ch,b=self.recv()
   if ch==2 and struct.unpack('!HH',b[:4])==(f,t):return b[10:]
  raise AssertionError((f,t))
 def close(self):self.s.close()
def login(p,name,password,expect_success=True,expected_host=None):
 a=Oscar(p);a.send(1,b'\0\0\0\1');a.send(2,snac(0x17,6,tlv(1,name.encode())))
 challenge=a.get(0x17,7);n=struct.unpack('!H',challenge[:2])[0];challenge=challenge[2:2+n]
 digest=hashlib.md5(challenge+hashlib.md5(password.encode()).digest()+b'AOL Instant Messenger (SM)').digest()
 a.send(2,snac(0x17,2,tlv(1,name.encode())+tlv(0x25,digest),2));reply=tlvs(a.get(0x17,3));a.close()
 if not expect_success:assert reply[8]==b'\0\1';return
 assert 5 in reply and 6 in reply,reply
 if expected_host is not None: assert reply[5]==expected_host,(reply[5],expected_host)
 b=Oscar(p);b.cookie=reply[6];b.send(1,b'\0\0\0\1'+tlv(6,reply[6]));assert b.get(1,3)
 b.send(2,snac(1,0x17,struct.pack('!HHHHHHHHHHHH',1,3,2,1,3,1,4,1,9,1,19,4)))
 assert b.get(1,0x18);b.send(2,snac(1,6));assert b.get(1,7)
 b.send(2,snac(1,2));return b
def im(name,msg):
 b=msg.encode();f=b'\x05\x01\x00\x03\x01\x01\x02'+b'\x01\x01'+struct.pack('!H',len(b)+4)+b'\0\0\0\0'+b
 name=name.encode();return b'12345678\0\1'+bytes([len(name)])+name+tlv(2,f)
def line(f):
 l=f.readline();assert l,l;return l.decode().strip()
with tempfile.TemporaryDirectory(prefix='retroweb-aim-test-') as tmp:
 root=pathlib.Path(tmp);data=root/'data';(data/'mail').mkdir(parents=True)
 salt='test-salt';pw=hashlib.sha256((salt+':retroweb-mail:secret').encode()).hexdigest()
 accounts={}
 for user,domain,provider in [('alice','hotmail.com','hotmail'),('bob','aol.com','aol'),('carol','aol.com','aol')]:
  email=user+'@'+domain;accounts[email]=dict(email=email,username=user,domain=domain,full_name=user.title(),provider=provider,salt=salt,password_hash=pw,created_date='1998-11-28')
 (data/'mail/accounts.json').write_text(json.dumps(accounts));(data/'bots.json').write_text(json.dumps([dict(email='helper@hotmail.com',url=f'http://127.0.0.1:{llm.server_port}',model='test'),dict(email='alice@aol.com',url=f'http://127.0.0.1:{llm.server_port}',model='test')]))
 # Preserve mappings from earlier releases while adding friendly names.
 (data/'aim-screen-names.json').write_text(json.dumps({'version':1,'entries':{'alice@hotmail.com':'alice0d582c4b','helper@hotmail.com':'helper7550ecac','echo@hotmail.com':'echo733803d3'}}))
 http_port,aim=port(),(5190 if os.environ.get('AIM_TEST_DEFAULT') else port());cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{http_port}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\n')
 for name in ['bob@aol.com','carol@aol.com','alice@hotmail.com']:
  r=subprocess.run(exe+['--config',str(cfg),'aim-enroll',name],input=b'aim-only-password\n',stdout=subprocess.PIPE,stderr=subprocess.PIPE);assert r.returncode==0,(r.stdout,r.stderr)
 credential=json.loads((data/'aim-credentials.json').read_text());assert credential['bob@aol.com']['account_salt']==salt and 'verifier' in credential['bob@aol.com']
 r=subprocess.run(exe+['--config',str(cfg),'aim-names'],capture_output=True,check=True,text=True);aliases={line.split()[1]:line.split()[0] for line in r.stdout.splitlines() if len(line.split())==2 and '@' in line};assert aliases['bob@aol.com']=='bob';assert aliases['carol@aol.com']=='carol';print('aliases',aliases,flush=True)
 env=dict(os.environ,RETROWEB_AIM_LISTEN=f'127.0.0.1:{aim}',RETROWEB_AIM_ADVERTISED=f'127.0.0.1:{aim}',NO_COLOR='1')
 if os.environ.get('AIM_TEST_DEFAULT'):
  env.pop('RETROWEB_AIM_LISTEN',None);env.pop('RETROWEB_AIM_ADVERTISED',None)
 wait_ports_free()
 log=(root/'server.log').open('w+');p=subprocess.Popen(exe+['run','-c',str(cfg)],cwd=root,stdout=log,stderr=log,env=env)
 try:
  for i in range(400):
   if p.poll() is not None:raise RuntimeError((root/'server.log').read_text())
   try:socket.create_connection(('127.0.0.1',aim),.2).close();break
   except OSError:time.sleep(.1)
  else:raise RuntimeError((root/'server.log').read_text())
  startup=(root/'server.log').read_text(errors='replace')
  assert re.search(r'INFO[^\n]*native AIM TCP listener ready',startup),startup
  assert 'experimental AIM listener active' not in startup,startup
  c=http.client.HTTPConnection('127.0.0.1',http_port,timeout=10);c.request('GET','/_admin');r=c.getresponse();page=r.read().decode();assert r.status==200,r.status;c.close()
  assert 'MSN, AIM &amp; E-mail Chatbots' in page and 'alice@aol.com' in page and 'helperMSN' in page and 'aim-names' in page
  print('PASS AIM listener info log and AIM guidance in served bot settings',flush=True)
  # This loopback socket is the NAT's PPP-side service; verify redirect and
  # that the same cookie store accepts the subsequent BOS connection.
  ppp_bob=login(15190,'bob','aim-only-password',expected_host=b'10.3.3.1:5190');ppp_bob.close();time.sleep(.3)
  print('PASS PPP-side AIM login and gateway BOS redirect',flush=True)
  login(aim,'bob','bad-password',False)
  carol=login(aim,'carol','aim-only-password')
  if os.environ.get('AIM_PURPLE_CLIENT'):
   purple_log=root/'purple.log'
   with purple_log.open('w+') as out:
    c=subprocess.Popen([os.environ['AIM_PURPLE_CLIENT'],str(aim)],stdout=out,stderr=out,env=os.environ.copy())
    try:
     for _ in range(150):
      if 'Account connected:' in purple_log.read_text(errors='replace'):break
      if c.poll() is not None:raise AssertionError('libpurple exited: '+purple_log.read_text(errors='replace')[-8000:])
      time.sleep(.1)
     else:raise AssertionError('libpurple failed: '+purple_log.read_text(errors='replace')[-8000:])
     assert b'Hello from libpurple' in carol.get(4,7)
     carol.send(2,snac(4,6,im('bob','Reply from scripted Carol')))
     for _ in range(100):
      if 'Reply from scripted Carol' in purple_log.read_text(errors='replace'):break
      time.sleep(.1)
     else:raise AssertionError('libpurple did not receive message: '+purple_log.read_text(errors='replace')[-4000:])
     print('PASS independent libpurple OSCAR sign-on and bidirectional IM',flush=True)
    finally:c.terminate();c.wait(timeout=5)
   time.sleep(.4)
  bob=login(aim,'bob@aim.com','aim-only-password')
  # BOS login cookies are one use; reusing one must be rejected.
  replay=Oscar(aim);replay.send(1,b'\0\0\0\1'+tlv(6,bob.cookie))
  try:replay.recv();raise AssertionError('cookie reuse unexpectedly accepted')
  except EOFError:pass
  replay.close()
  bob.send(2,snac(4,6,im('carol','Hello Carol')));assert b'Hello Carol' in carol.get(4,7)
  carol.send(2,snac(4,6,im('bob','Hello Bob')));assert b'Hello Bob' in bob.get(4,7)
  # Both short AIM and legacy allocated alias reach the built-in MSN echo bot.
  for echo_name in ['echo','echo@aol.com','echo@aim.com','echo733803d3']:
   bob.send(2,snac(4,6,im(echo_name,'Echo test for '+echo_name)))
   answer=bob.get(4,7); assert b'Echo test for ' in answer and echo_name.encode() in answer,answer
   n=answer[10];assert answer[11:11+n].lower()==echo_name.lower().encode(),answer
  print('PASS AIM echo short names, existing alias, matching sender and reply',flush=True)
  assert aliases['alice@aol.com']=='alice',aliases
  for alice in ['alice','alice@aol.com','alice@aim.com']:
   bob.send(2,snac(4,6,im(alice,'Hello Alice')))
   reply=bob.get(4,7);assert b'mock reply' in reply and alice.encode() in reply,reply
  print('PASS AOL chatbot local part and AOL/AIM aliases',flush=True)
  # Add another AOL bot after Bob has already completed AIM sign-in.
  c=http.client.HTTPConnection('127.0.0.1',http_port,timeout=10)
  payload=json.dumps(dict(email='newbot@aol.com',url=f'http://127.0.0.1:{llm.server_port}',model='test'))
  c.request('POST','/_api/bots',payload,{'Content-Type':'application/json'});r=c.getresponse();response=r.read();assert r.status==200,(r.status,response);c.close()
  bob.send(2,snac(4,6,im('newbot','Newly added bot')));reply=bob.get(4,7);assert b'mock reply' in reply,reply
  print('PASS newly added AOL bot reachable without AIM reconnect',flush=True)

  assert aliases['helper@hotmail.com']=='helpermsn',aliases
  bob.send(2,snac(4,6,im('helper-msn','Hello bot')));answer=bob.get(4,7);assert b'mock reply' in answer and b'helper-msn' in answer,answer
  bob.send(2,snac(4,6,im('helper7550ecac','Old alias')));assert b'mock reply' in bob.get(4,7)
  # Exercise a complete SSI list, including the master group, membership
  # TLVs, updates, a conditional query, and a fresh server process.
  def ssi(name,gid,bid,kind,attrs=b''):
   name=name.encode();return struct.pack('!H',len(name))+name+struct.pack('!HHHH',gid,bid,kind,len(attrs))+attrs
  root_group=ssi('',0,0,1,tlv(0xc8,struct.pack('!H',1)))
  friends=ssi('Friends',1,0,1,tlv(0xc8,struct.pack('!HH',7,8)))
  echo_buddy=ssi('echo',1,7,0)
  alice_buddy=ssi('alice',1,8,0)
  # Real Netscape modifies a group after adding a buddy. The store then has
  # buddies before their group; the response must put parent groups first.
  for item in [root_group,friends,echo_buddy,alice_buddy]:
   bob.send(2,snac(19,8,item,33));assert bob.get(19,14)==b'\0\0'
  bob.send(2,snac(19,9,friends,33));assert bob.get(19,14)==b'\0\0'
  bob.close();carol.close();time.sleep(.4)
  p.terminate();p.wait(timeout=5)
  wait_ports_free()
  p=subprocess.Popen(exe+['run','-c',str(cfg)],cwd=root,stdout=log,stderr=log,env=env)
  for i in range(400):
   if p.poll() is not None:raise RuntimeError((root/'server.log').read_text())
   try:socket.create_connection(('127.0.0.1',aim),.2).close();break
   except OSError:time.sleep(.1)
  else:raise RuntimeError('AIM restart failed')
  bob=login(aim,'bob','aim-only-password');carol=login(aim,'carol','aim-only-password')
  for subtype,body in [(4,b''),(5,struct.pack('!IB',0,0))]:
   bob.send(2,snac(19,subtype,body,34));listing=bob.get(19,6)
   assert listing[0]==0 and struct.unpack('!H',listing[1:3])[0]==4,listing
   for item in [root_group,friends,echo_buddy,alice_buddy]:assert item in listing,listing
   assert listing.index(root_group)<listing.index(friends)<listing.index(echo_buddy),listing
   assert listing.index(friends)<listing.index(alice_buddy),listing
   assert struct.unpack('!I',listing[-4:])[0]>0,listing
  # Delete one contact and check that a subsequent reconnect retains the other.
  bob.send(2,snac(19,10,alice_buddy,35));assert bob.get(19,14)==b'\0\0'
  bob.close();time.sleep(.4);bob=login(aim,'bob','aim-only-password')
  bob.send(2,snac(19,4,b'',36));listing=bob.get(19,6);assert echo_buddy in listing and alice_buddy not in listing,listing
  print('PASS full buddy list, conditional query, deletion, reconnect and server restart',flush=True)
  # Sign into the existing MSN service using its Passport endpoint.
  accounts=json.loads((data/'mail/accounts.json').read_text())
  assert accounts['bob@aol.com'].get('messenger_contacts')==['echo@hotmail.com'],accounts['bob@aol.com'].get('messenger_contacts')
  print('PASS AIM buddy adds/deletes mirror into the shared contact list',flush=True)
  ns=socket.create_connection(('127.0.0.1',1863),timeout=10);ns.settimeout(10);nf=ns.makefile('rb')
  def cmd(x):
   ns.sendall(x.encode()); expected=x.split()[0]+' '+x.split()[1]
   while True:
    l=line(nf)
    if l.startswith('MSG '):nf.read(int(l.split()[-1]));continue
    if l.startswith(expected):return l

  assert cmd('VER 1 MSNP8 CVR0\r\n').startswith('VER 1')
  assert cmd('USR 2 TWN I alice@hotmail.com\r\n').startswith('USR 2 TWN S')
  c=http.client.HTTPConnection('127.0.0.1',http_port,timeout=10);c.request('GET','http://login.passport.com/login',headers={'Host':'login.passport.com','Authorization':'Passport1.4 sign-in=alice%40hotmail.com,pwd=secret'});r=c.getresponse();r.read();hdr=dict(r.getheaders());c.close();token=re.search("from-PP='([^']+)'",str(hdr)).group(1)
  assert cmd('USR 3 TWN S '+token+'\r\n').startswith('USR 3 OK');assert cmd('CHG 4 NLN 0\r\n').startswith('CHG 4')
  # AIM initiates a conversation, MSN accepts it and replies over SB.
  assert aliases['alice@hotmail.com']=='alicemsn',aliases
  bob.send(2,snac(4,6,im('alice-msn','Hello from AIM')))
  rng=line(nf).split();assert rng[0]=='RNG',rng
  sb=socket.create_connection(('127.0.0.1',1863),timeout=10);sb.settimeout(10);sf=sb.makefile('rb');sb.sendall(f'ANS 1 alice@hotmail.com {rng[4]} {rng[1]}\r\n'.encode())
  assert line(sf).startswith('IRO ');assert line(sf)=='ANS 1 OK';head=line(sf);assert head.startswith('MSG bob@aol.com'),head;assert b'Hello from AIM' in sf.read(int(head.split()[-1]))
  payload=b'MIME-Version: 1.0\r\nContent-Type: text/plain; charset=UTF-8\r\n\r\nHello from MSN'
  sb.sendall(f'MSG 2 A {len(payload)}\r\n'.encode()+payload);assert line(sf)=='ACK 2';reply=bob.get(4,7);assert b'Hello from MSN' in reply and b'alice-msn' in reply,reply
  # MSN can also initiate a new conversation using the @aim.com alias.
  xfr=cmd('XFR 5 SB\r\n');ticket=xfr.split()[-1]
  sb2=socket.create_connection(('127.0.0.1',1863),timeout=10);sb2.settimeout(10);sf2=sb2.makefile('rb')
  sb2.sendall(f'USR 1 alice@hotmail.com {ticket}\r\nCAL 2 bob@aim.com\r\n'.encode())
  assert line(sf2).startswith('USR 1 OK');assert line(sf2).startswith('CAL 2 RINGING');assert line(sf2).startswith('JOI bob@aim.com')
  payload=b'MIME-Version: 1.0\r\nContent-Type: text/plain; charset=UTF-8\r\n\r\nMSN started this'
  sb2.sendall(f'MSG 3 A {len(payload)}\r\n'.encode()+payload);assert line(sf2)=='ACK 3';reply=bob.get(4,7);assert b'MSN started this' in reply,reply;assert reply[11:11+reply[10]]==b'aliceMSN',reply
  print('PASS MSN-initiated message displays aliceMSN even after previous AIM-initiated chat',flush=True)
  sb2.close()
  def aim_items(body):
   rest=body[3:-4];out=[]
   while rest:
    n=struct.unpack('!H',rest[:2])[0];name=rest[2:2+n].decode();p=2+n
    gid,bid,kind,alen=struct.unpack('!HHHH',rest[p:p+8]);out.append((name,gid,bid,kind));rest=rest[p+8+alen:]
   return out
  r=cmd('ADD 8 FL bob@aol.com Bob\r\n');assert r.startswith('ADD 8'),r
  alice3=login(aim,'alicemsn','aim-only-password')
  alice3.send(2,snac(19,4,b'',38));listing=alice3.get(19,6)
  assert any(name=='bob' and kind==0 for name,_,_,kind in aim_items(listing)),listing
  print('PASS MSN-added contact is mirrored into the AIM buddy list',flush=True)
  # A shared contact that is an MSN identity is mirrored into the AIM buddy
  # list under the same readable alias the Xfire contact list and the
  # Messenger bridge use, not under the generated primary name.
  r=cmd('ADD 8 FL helper@hotmail.com Helper\r\n');assert r.startswith('ADD 8'),r
  alice_alias=login(aim,'alicemsn','aim-only-password')
  alice_alias.send(2,snac(19,4,b'',40));listing=alice_alias.get(19,6)
  assert any(name=='helperMSN' and kind==0 for name,_,_,kind in aim_items(listing)),listing
  assert not any(name=='helpermsn' and kind==0 for name,_,_,kind in aim_items(listing)),listing
  alice_alias.close()
  print('PASS AIM buddy list mirrors an MSN contact under its readable alias',flush=True)
  r=cmd('REM 9 FL bob@aol.com\r\n');assert r.startswith('REM 9'),r
  alice3.close()
  alice4=login(aim,'alicemsn','aim-only-password')
  alice4.send(2,snac(19,4,b'',39));listing=alice4.get(19,6)
  assert not any(name=='bob' and kind==0 for name,_,_,kind in aim_items(listing)),listing
  alice4.close()
  print('PASS MSN-removed contact disappears from the AIM buddy list',flush=True)
  # Offline recipients must not be acknowledged as delivered.
  bob.send(2,snac(4,6,im('unknownname','lost message'),71));assert bob.get(4,1)==b'\0\4'
  print('PASS scripted OSCAR auth/reject, AIM/AIM, bot, SSI persistence, AIM/MSN bidirectional initiation',flush=True)
  bob.close();carol.close();sb.close();ns.close()
 finally:
  p.terminate()
  try:p.wait(timeout=5)
  except subprocess.TimeoutExpired:p.kill();p.wait()
  log.close()
  if sys.exc_info()[0]:print((root/'server.log').read_text(errors='replace')[-12000:],file=sys.stderr)
llm.shutdown()
