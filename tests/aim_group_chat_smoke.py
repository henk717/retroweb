#!/usr/bin/env python3
"""Scripted OSCAR chat-room (group chat) test; not a substitute for a real client.

The AIM client of the era offered a chat room where every member saw the
messages of the others. The wire format is the OSCAR ChatNav food group
(0x0d) for room negotiation and the Chat food group (0x0e) for the room
traffic.
"""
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

# Food groups and subtypes.
NAV,CHAT=0x0d,0x0e
NAV_REQUEST_CHAT_RIGHTS=0x02;NAV_REQUEST_EXCHANGE_INFO=0x03;NAV_REQUEST_ROOM_INFO=0x04;NAV_CREATE_ROOM=0x08;NAV_INFO=0x09
CHAT_ROOM_INFO_UPDATE=0x02;CHAT_USERS_JOINED=0x03;CHAT_USERS_LEFT=0x04;CHAT_MSG_TO_HOST=0x05;CHAT_MSG_TO_CLIENT=0x06
NAV_TLV_MAX_CONCURRENT_ROOMS=0x0002;NAV_TLV_EXCHANGE_INFO=0x0003;NAV_TLV_ROOM_INFO=0x0004
ROOM_TLV_ROOM_NAME=0x00d3
CHAT_TLV_SENDER_INFO=0x0003;CHAT_TLV_MESSAGE_INFO=0x0005;CHAT_TLV_ENABLE_REFLECTION=0x0006
MESSAGE_TLV_TEXT=0x0001;MESSAGE_TLV_ENCODING=0x0002;MESSAGE_TLV_LANG=0x0003
PRIVATE_EXCHANGE=5

class Oscar:
 def __init__(self,p):
  self.s=socket.create_connection(('127.0.0.1',p),timeout=10);self.s.settimeout(10);self.seq=1;self.stash=[];assert self.recv()[0]==1
 def send(self,ch,body):self.s.sendall(struct.pack('!BBHH',42,ch,self.seq,len(body))+body);self.seq+=1
 def recv(self):
  magic,ch,seq,n=struct.unpack('!BBHH',readn(self.s,6));assert magic==42;return ch,readn(self.s,n)
 def get(self,f,t,timeout=10):
  found=self.try_get(f,t,timeout)
  if found is None:raise AssertionError(('no SNAC',f,t))
  return found
 def try_get(self,f,t,timeout=10):
  deadline=time.time()+timeout
  for i,(sf,st,body) in enumerate(self.stash):
   if (sf,st)==(f,t):return self.stash.pop(i)[2]
  while time.time()<deadline:
   try:
    self.s.settimeout(max(0.2,min(1.0,deadline-time.time())))
    ch,b=self.recv()
   except TimeoutError:
    continue
   finally:
    self.s.settimeout(10)
   if ch!=2:continue
   sf,st=struct.unpack('!HH',b[:4])
   if (sf,st)==(f,t):return b[10:]
   self.stash.append((sf,st,b[10:]))
  return None
 def close(self):self.s.close()

def login(p,name,password):
 a=Oscar(p);a.send(1,b'\0\0\0\1');a.send(2,snac(0x17,6,tlv(1,name.encode())))
 challenge=a.get(0x17,7);n=struct.unpack('!H',challenge[:2])[0];challenge=challenge[2:2+n]
 digest=hashlib.md5(challenge+hashlib.md5(password.encode()).digest()+b'AOL Instant Messenger (SM)').digest()
 a.send(2,snac(0x17,2,tlv(1,name.encode())+tlv(0x25,digest),2));reply=tlvs(a.get(0x17,3));a.close()
 assert 5 in reply and 6 in reply,reply
 b=Oscar(p);b.cookie=reply[6];b.send(1,b'\0\0\0\1'+tlv(6,reply[6]));b.groups=b.get(1,3)
 b.send(2,snac(1,0x17,struct.pack('!HHHHHHHHHHHH',1,3,2,1,3,1,4,1,9,1,19,4)))
 assert b.get(1,0x18);b.send(2,snac(1,6));assert b.get(1,7)
 b.send(2,snac(1,2));return b

def room_info(body):
 """Parse the chat room information structure."""
 exchange=struct.unpack('!H',body[:2])[0]
 n=body[2];cookie=body[3:3+n].decode();p=3+n
 instance,detail=struct.unpack('!HB',body[p:p+3]);p+=3
 attrs=tlvs(body[p:])
 return dict(exchange=exchange,cookie=cookie,instance=instance,detail=detail,attrs=attrs)

def nav_room(body):
 """Extract the room information from a navigation answer."""
 block=tlvs(body);assert NAV_TLV_ROOM_INFO in block,block
 return room_info(block[NAV_TLV_ROOM_INFO])

def users(body):
 """Parse the bare user information structures of a chat SNAC."""
 out=[];p=0
 while p<len(body):
  n=body[p];p+=1;name=body[p:p+n].decode();p+=n
  p+=4  # flags
  p+=2;alen=struct.unpack('!H',body[p:p+2])[0];p+=2+alen
  out.append(name)
 return out

def message_info(text):
 return tlv(MESSAGE_TLV_TEXT,text.encode())+tlv(MESSAGE_TLV_ENCODING,b'us-ascii')+tlv(MESSAGE_TLV_LANG,b'en')

def chat_message(cookie,channel,text,reflect=False):
 body=struct.pack('!QH',cookie,channel)
 body+=tlv(CHAT_TLV_MESSAGE_INFO,message_info(text))
 if reflect:body+=tlv(CHAT_TLV_ENABLE_REFLECTION,b'')
 return snac(CHAT,CHAT_MSG_TO_HOST,body)

def message_text(body):
 """Extract the text and the sender of a chat message that the server sent."""
 cookie,channel=struct.unpack('!QH',body[:10]);p=10
 block={}
 while p+4<=len(body):
  (k,n)=struct.unpack('!HH',body[p:p+4]);p+=4
  block[k]=body[p:p+n];p+=n
 info=tlvs(block.get(CHAT_TLV_MESSAGE_INFO,b''))
 text=info.get(MESSAGE_TLV_TEXT,b'').decode()
 sender=users(block[CHAT_TLV_SENDER_INFO])[0] if CHAT_TLV_SENDER_INFO in block else None
 return dict(cookie=cookie,channel=channel,text=text,sender=sender)

with tempfile.TemporaryDirectory(prefix='retroweb-aim-room-') as tmp:
 root=pathlib.Path(tmp);data=root/'data';(data/'mail').mkdir(parents=True)
 salt='test-salt';pw=hashlib.sha256((salt+':retroweb-mail:secret').encode()).hexdigest()
 accounts={}
 for user,domain,provider in [('bob','aol.com','aol'),('carol','aol.com','aol')]:
  email=user+'@'+domain;accounts[email]=dict(email=email,username=user,domain=domain,full_name=user.title(),provider=provider,salt=salt,password_hash=pw,created_date='1998-11-28')
 (data/'mail/accounts.json').write_text(json.dumps(accounts));(data/'bots.json').write_text(json.dumps([]))
 (data/'aim-screen-names.json').write_text(json.dumps({'version':1,'entries':{}}))
 http_port,aim=port(),port();cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{http_port}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\n')
 for name in ['bob@aol.com','carol@aol.com']:
  r=subprocess.run(exe+['--config',str(cfg),'aim-enroll',name],input=b'aim-only-password\n',stdout=subprocess.PIPE,stderr=subprocess.PIPE);assert r.returncode==0,(r.stdout,r.stderr)
 env=dict(os.environ,RETROWEB_AIM_LISTEN=f'127.0.0.1:{aim}',RETROWEB_AIM_ADVERTISED=f'127.0.0.1:{aim}',NO_COLOR='1')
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
  bob=login(aim,'bob','aim-only-password');carol=login(aim,'carol','aim-only-password')
  # The chat food groups are advertised in the supported group list.
  families=struct.unpack('!%dH'%(len(bob.groups)//2),bob.groups)
  assert NAV in families and CHAT in families,families
  print('PASS the chat food groups are advertised to the client',flush=True)
  # Chat rights: the server answers with the navigation limits.
  bob.send(2,snac(NAV,NAV_REQUEST_CHAT_RIGHTS,id=7));rights=tlvs(bob.get(NAV,NAV_INFO))
  assert NAV_TLV_MAX_CONCURRENT_ROOMS in rights,rights
  assert rights[NAV_TLV_MAX_CONCURRENT_ROOMS][0]>=1,rights
  print('PASS chat rights answer with the navigation limits',flush=True)
  # Exchange info for the public exchange.
  bob.send(2,snac(NAV,NAV_REQUEST_EXCHANGE_INFO,struct.pack('!H',4),id=8));info=tlvs(bob.get(NAV,NAV_INFO))
  assert NAV_TLV_EXCHANGE_INFO in info,info
  exchange_id=struct.unpack('!H',info[NAV_TLV_EXCHANGE_INFO][:2])[0]
  assert exchange_id==4,exchange_id
  print('PASS exchange information for the public exchange',flush=True)
  # Bob creates a room; the answer carries the room cookie and its name.
  create=struct.pack('!H',PRIVATE_EXCHANGE)+bytes([len('create')])+b'create'+struct.pack('!HB',1,2)+tlv(ROOM_TLV_ROOM_NAME,b'RetroWeb Lobby')
  bob.send(2,snac(NAV,NAV_CREATE_ROOM,create,id=9))
  room=nav_room(bob.get(NAV,NAV_INFO))
  assert room['exchange']==PRIVATE_EXCHANGE,room
  assert room['attrs'][ROOM_TLV_ROOM_NAME]==b'RetroWeb Lobby',room
  cookie=int(room['cookie']);assert cookie>0,room
  print('PASS room creation returns the room cookie and name',flush=True)
  # Carol joins the room; Bob is told that a member joined.
  join=struct.pack('!H',PRIVATE_EXCHANGE)+bytes([len(room['cookie'])])+room['cookie'].encode()+struct.pack('!HB',1,2)
  carol.send(2,snac(NAV,NAV_REQUEST_ROOM_INFO,join,id=10))
  carol_room=nav_room(carol.get(NAV,NAV_INFO))
  assert carol_room['cookie']==room['cookie'],carol_room
  # Carol learns who is already in the room.
  joined=users(carol.get(CHAT,CHAT_USERS_JOINED))
  assert joined==['bob'],joined
  # The room information update follows the user list.
  update=room_info(carol.get(CHAT,CHAT_ROOM_INFO_UPDATE))
  assert update['cookie']==room['cookie'],update
  assert update['exchange']==PRIVATE_EXCHANGE,update
  assert update['attrs'][ROOM_TLV_ROOM_NAME]==b'RetroWeb Lobby',update
  # Bob is told that Carol joined.
  joined=users(bob.get(CHAT,CHAT_USERS_JOINED))
  assert joined==['carol'],joined
  print('PASS a second member joins the room and both sides learn about it',flush=True)
  print('PASS the join sequence carries the room information update',flush=True)
  # Bob speaks; Carol receives the message with the sender attached.
  bob.send(2,chat_message(cookie,7,'Hello room',reflect=True))
  delivered=message_text(carol.get(CHAT,CHAT_MSG_TO_CLIENT))
  assert delivered['text']=='Hello room',delivered
  assert delivered['sender']=='bob',delivered
  assert delivered['cookie']==cookie and delivered['channel']==7,delivered
  # The reflection comes back to the sender.
  echoed=message_text(bob.get(CHAT,CHAT_MSG_TO_CLIENT))
  assert echoed['text']=='Hello room',echoed
  # Carol answers; Bob receives it.
  carol.send(2,chat_message(cookie,7,'Hello Bob'))
  answered=message_text(bob.get(CHAT,CHAT_MSG_TO_CLIENT))
  assert answered['text']=='Hello Bob',answered
  assert answered['sender']=='carol',answered
  print('PASS room messages reach every other member with the sender attached',flush=True)
  # A message for a room nobody joined stays inside that room.
  bob.send(2,chat_message(cookie+1,7,'Wrong room'))
  assert carol.try_get(CHAT,CHAT_MSG_TO_CLIENT,timeout=1.5) is None,'a message from another room leaked'
  print('PASS messages never cross room boundaries',flush=True)
  # When Carol disconnects, Bob is told that the member left.
  carol.close();time.sleep(.5)
  left=users(bob.get(CHAT,CHAT_USERS_LEFT,timeout=10))
  assert left==['carol'],left
  print('PASS leaving the room notifies the other members',flush=True)
  bob.close()
 finally:
  p.terminate()
  try:p.wait(timeout=5)
  except subprocess.TimeoutExpired:p.kill();p.wait()
  log.close()
  if sys.exc_info()[0]:print((root/'server.log').read_text(errors='replace')[-12000:],file=sys.stderr)
llm.shutdown()
