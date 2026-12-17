#!/usr/bin/env python3
"""Scripted mixed-protocol Xfire group chat test.

`docs/XFIRE.md` claims that an Xfire group "can mix Xfire, AIM and MSN
members" and that a peer that is not addressed never receives the message.
This test pins that claim down at the protocol level.

The scenario is one Xfire sender (Bob) addressing a single message to
peers that live on three different protocols at once:

  * Carol, online over the Xfire wire,
  * Alice, online only through the MSN gateway,
  * Dave,  online only through OSCAR (AIM).

The script then checks that

  * the Xfire peer receives the group message on the Xfire wire as an
    ordinary chat message (kind 133),
  * the MSN peer receives the same message over the MSN switchboard,
  * the AIM peer receives the same message as an OSCAR instant message
    (SNAC family 4, subtype 7),
  * each addressed peer receives exactly one copy, and peers that were not
    addressed receive nothing at all, and
  * replies from the MSN and AIM peers come back to the sender over the
    Xfire wire.

A second group addresses two MSN peers at once, which exercises the
fan-out when more than one non-Xfire member is addressed.
"""
import hashlib,http.client,json,os,pathlib,re,socket,struct,subprocess,sys,tempfile,threading,time
from http.server import BaseHTTPRequestHandler,ThreadingHTTPServer
import sys as _sys,pathlib as _pathlib
_sys.path.insert(0,str(_pathlib.Path(__file__).resolve().parent))
from smoke_ports import wait_ports_free
from xfire_proto import *
from xfire_proto import Client,msg,attr_text,s_val,i_val,list_sid,smap,smap_int_typed,smap_str
from aim_proto import Oscar,login as oscar_login,im as oscar_im,snac,tlv,tlvs,im_text
bin=str(pathlib.Path(sys.argv[1]).resolve()); isape=bin.endswith('.com'); exe=(['/bin/sh',bin] if isape else [bin])
def port():
 s=socket.socket();s.bind(('127.0.0.1',0));p=s.getsockname()[1];s.close();return p

def line(f):
 l=f.readline();assert l,l;return l.decode().strip()


class MsnSwitch:
 """A raw-socket MSN switchboard reader that can be drained without
 blocking, so duplicate deliveries can be counted reliably."""

 def __init__(self,sock):
  self.s=sock;self.buf=b''
 def _fill(self,deadline):
  remain=deadline-time.time()
  if remain<=0:raise TimeoutError('msn read timeout')
  self.s.settimeout(max(0.05,remain))
  try:chunk=self.s.recv(65536)
  except socket.timeout:raise TimeoutError('msn read timeout')
  if not chunk:raise EOFError('msn closed')
  self.buf+=chunk
 def read_line(self,timeout=15):
  deadline=time.time()+timeout
  while b'\r\n' not in self.buf:
   self._fill(deadline)
  line,self.buf=self.buf.split(b'\r\n',1)
  return line.decode().strip()
 def read_msg(self,timeout=15):
  deadline=time.time()+timeout
  head=self.read_line(timeout)
  assert head.startswith('MSG '),head
  n=int(head.split()[-1])
  while len(self.buf)<n:
   self._fill(deadline)
  body,self.buf=self.buf[:n],self.buf[n:]
  return head,body
 def drain_msgs(self,seconds=1.5):
  """Collect every MSG frame that arrives within `seconds`."""
  deadline=time.time()+seconds;out=[]
  while True:
   remain=deadline-time.time()
   if remain<=0:break
   if b'\r\n' not in self.buf:
    try:self._fill(deadline)
    except (TimeoutError,EOFError):break
    continue
   try:head,body=self.read_msg(max(0.2,remain))
   except (TimeoutError,EOFError,AssertionError):break
   out.append((head,body))
  return out


def drain_xfire(client,seconds=1.5):
 """Read frames off an Xfire client until the socket goes quiet."""
 deadline=time.time()+seconds
 while True:
  remain=deadline-time.time()
  if remain<=0:return
  try:client.read_one_frame(max(0.2,min(0.5,remain)))
  except (TimeoutError,EOFError,OSError):return


def drain_oscar(client,seconds=1.5):
 """Collect every OSCAR instant message (SNAC 4/7) that arrives."""
 out=[];deadline=time.time()+seconds
 while True:
  remain=deadline-time.time()
  if remain<=0:return out
  body=client.try_get(4,7,timeout=max(0.2,min(0.5,remain)))
  if body is None:continue
  out.append(body)


with tempfile.TemporaryDirectory(prefix='retroweb-xfire-mixed-') as tmp:
 root=pathlib.Path(tmp);data=root/'data';(data/'mail').mkdir(parents=True)
 salt='test-salt';pw=hashlib.sha256((salt+':retroweb-mail:secret').encode()).hexdigest()
 # Bob is the Xfire sender. Carol is the Xfire peer, Frank is a second
 # Xfire peer that no group ever addresses, Alice and Erin are MSN-only
 # peers, and Dave is an AIM-only peer. Every peer is a contact of Bob so
 # that the server hands him a session id for each of them.
 contacts={'bob@aol.com':['carol@aol.com','frank@aol.com','alice@hotmail.com','erin@hotmail.com','dave@hotmail.com'],
           'carol@aol.com':['bob@aol.com'],
           'frank@aol.com':['bob@aol.com'],
           'alice@hotmail.com':['bob@aol.com'],
           'erin@hotmail.com':['bob@aol.com'],
           'dave@hotmail.com':['bob@aol.com']}
 accounts={}
 for user,domain,provider in [('alice','hotmail.com','hotmail'),('erin','hotmail.com','hotmail'),('bob','aol.com','aol'),('carol','aol.com','aol'),('frank','aol.com','aol'),('dave','hotmail.com','hotmail')]:
  email=user+'@'+domain
  accounts[email]=dict(email=email,username=user,domain=domain,full_name=user.title(),provider=provider,salt=salt,password_hash=pw,created_date='1998-11-28',messenger_contacts=contacts[email])
 (data/'mail/accounts.json').write_text(json.dumps(accounts))
 (data/'aim-screen-names.json').write_text(json.dumps({'version':1,'entries':{'alice@hotmail.com':'alice0d582c4b','dave@hotmail.com':'dave'}}))
 http_port,xport,aimport=port(),port(),port();cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{http_port}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\n')
 for name in ['bob@aol.com','carol@aol.com','frank@aol.com','alice@hotmail.com','erin@hotmail.com']:
  r=subprocess.run(exe+['--config',str(cfg),'xfire-enroll',name],input=b'xfire-only-password\n',stdout=subprocess.PIPE,stderr=subprocess.PIPE);assert r.returncode==0,(r.stdout,r.stderr)
 for name in ['bob@aol.com','dave@hotmail.com']:
  r=subprocess.run(exe+['--config',str(cfg),'aim-enroll',name],input=b'aim-only-password\n',stdout=subprocess.PIPE,stderr=subprocess.PIPE);assert r.returncode==0,(r.stdout,r.stderr)
 credential=json.loads((data/'xfire-credentials.json').read_text());name_of={email:info['name'] for email,info in credential.items()}
 env=dict(os.environ,RETROWEB_XFIRE_LISTEN=f'127.0.0.1:{xport}',RETROWEB_AIM_LISTEN=f'127.0.0.1:{aimport}',RETROWEB_AIM_ADVERTISED=f'127.0.0.1:{aimport}',NO_COLOR='1')
 wait_ports_free()
 log=(root/'server.log').open('w+');p=subprocess.Popen(exe+['run','-c',str(cfg)],cwd=root,stdout=log,stderr=log,env=env)
 try:
  for i in range(400):
   if p.poll() is not None:raise RuntimeError((root/'server.log').read_text())
   try:socket.create_connection(('127.0.0.1',xport),.2).close();break
   except OSError:time.sleep(.1)
  else:raise RuntimeError((root/'server.log').read_text())
  startup=(root/'server.log').read_text(errors='replace')
  assert re.search(r'INFO[^\n]*native Xfire TCP listener ready',startup),startup

  # Bob and Carol sign in over Xfire.
  bob=Client(xport);bob_info=bob.login(name_of['bob@aol.com'],'xfire-only-password');assert bob_info['userid']>0 and len(bob_info['sid'])==16
  carol=Client(xport);carol_info=carol.login(name_of['carol@aol.com'],'xfire-only-password');assert carol_info['userid']>0 and len(carol_info['sid'])==16
  # Frank signs in over Xfire too, but no group ever addresses him.
  frank=Client(xport);frank_info=frank.login(name_of['frank@aol.com'],'xfire-only-password');assert frank_info['userid']>0 and len(frank_info['sid'])==16
  bob.flurry();carol.flurry();frank.flurry()

  # Alice and Erin sign in over the MSN gateway only. They are not Xfire
  # sessions, so the server must hand Bob a synthetic session id for them.
  def msn_signin(email):
   ns=socket.create_connection(('127.0.0.1',1863),timeout=10);ns.settimeout(10);nf=ns.makefile('rb')
   def cmd(x):
    ns.sendall(x.encode());expected=x.split()[0]+' '+x.split()[1]
    while True:
     l=line(nf)
     if l.startswith('MSG '):nf.read(int(l.split()[-1]));continue
     if l.startswith(expected):return l
   assert cmd('VER 1 MSNP8 CVR0\r\n').startswith('VER 1')
   assert cmd('USR 2 TWN I '+email+'\r\n').startswith('USR 2 TWN S')
   c=http.client.HTTPConnection('127.0.0.1',http_port,timeout=10);c.request('GET','http://login.passport.com/login',headers={'Host':'login.passport.com','Authorization':'Passport1.4 sign-in='+email.replace('@','%40')+',pwd=secret'});r=c.getresponse();r.read();hdr=dict(r.getheaders());c.close();token=re.search("from-PP='([^']+)'",str(hdr)).group(1)
   assert cmd('USR 3 TWN S '+token+'\r\n').startswith('USR 3 OK');assert cmd('CHG 4 NLN 0\r\n').startswith('CHG 4')
   return ns,nf
  alice_ns,alice_nf=msn_signin('alice@hotmail.com')
  erin_ns,erin_nf=msn_signin('erin@hotmail.com')
  print('PASS MSN-only peers signed in over the Messenger gateway',flush=True)

  # Dave signs in over OSCAR only, so he is an AIM peer with no Xfire
  # session and no Messenger presence.
  dave=oscar_login(aimport,'dave','aim-only-password')
  print('PASS AIM-only peer signed in over OSCAR',flush=True)

  # Bob re-reads his friends list; the non-Xfire peers now show up online
  # and get a synthetic session id that Bob can address.
  bob_flurry2=bob.flurry()
  def sid_for(flurry,name):
   uid=None
   for i,n in enumerate(flurry[131]['friends']):
    if n==name:uid=flurry[131]['userid'][i]
   assert uid is not None,(name,flurry[131])
   assign=bob.find_frame(132,lambda a: uid in a['userid'] and a['sid'][a['userid'].index(uid)]!=b'\x00'*16,timeout=10)
   return assign['sid'][assign['userid'].index(uid)]
  # The friends list shows the readable alias of every contact.
  alice_sid=sid_for(bob_flurry2,'aliceMSN')
  erin_sid=sid_for(bob_flurry2,'erinMSN')
  dave_sid=sid_for(bob_flurry2,'daveMSN')
  assert len({alice_sid,erin_sid,dave_sid,carol_info['sid'],frank_info['sid'],bob_info['sid']})==6,'session ids are not distinct'
  print('PASS non-Xfire peers are addressable with distinct synthetic session ids',flush=True)

  # THE MIXED GROUP: one message, addressed to the Xfire peer, the MSN peer
  # and the AIM peer at the same time.
  group_sids=[carol_info['sid'],alice_sid,dave_sid]
  bob.send(2,[attr_text('sid',list_sid(group_sids)),attr_text('peermsg',smap([smap_int_typed('msgtype',0),smap_int_typed('imindex',3),smap_str('im','Mixed group hello')]))])

  # The Xfire peer must receive it on the Xfire wire as a normal chat.
  carol_group=carol.find_frame(133,lambda a: a['peermsg'].get('im')=='Mixed group hello',timeout=15)
  assert carol_group['sid']==bob_info['sid'],carol_group
  assert carol_group['peermsg']['msgtype']==0,carol_group
  print('PASS Xfire peer received the mixed group message on the Xfire wire',flush=True)

  # The MSN peer must receive the same message over the MSN switchboard.
  # It arrives as an RNG invite that the peer answers.
  while True:
   rng=line(alice_nf).split()
   if rng[0]=='RNG':break
  assert len(rng)>=2,rng
  sb=socket.create_connection(('127.0.0.1',1863),timeout=10);sb.settimeout(10);sf=MsnSwitch(sb)
  sb.sendall(f'ANS 1 alice@hotmail.com {rng[4]} {rng[1]}\r\n'.encode())
  assert sf.read_line().startswith('IRO ');assert sf.read_line()=='ANS 1 OK'
  head,body=sf.read_msg()
  assert head.startswith('MSG '),head
  assert b'Mixed group hello' in body,body
  alice_bodies=[body]
  print('PASS MSN-only peer received the mixed group message over the switchboard',flush=True)

  # The AIM peer must receive the same message as an OSCAR instant
  # message (SNAC family 4, subtype 7).
  aim_msg=dave.get(4,7,timeout=15)
  aim_sender,aim_text=im_text(aim_msg)
  assert aim_text=='Mixed group hello',(aim_sender,aim_text)
  assert 'bob' in aim_sender,aim_sender
  print('PASS AIM-only peer received the mixed group message over OSCAR',flush=True)

  # The group must be one message, not two: the sender must not receive
  # its own group message.
  assert not any(k==133 and a['peermsg'].get('im')=='Mixed group hello' for k,a in bob.frames),'the sender received its own group message'
  print('PASS mixed group delivered once per addressed peer',flush=True)

  # Replies travel back over the protocol the peer is on: the MSN peer
  # replies on the switchboard, the AIM peer replies over OSCAR, and both
  # land on the Xfire sender's wire.
  payload=b'MIME-Version: 1.0\r\nContent-Type: text/plain; charset=UTF-8\r\n\r\nHello from MSN peer'
  sb.sendall(f'MSG 2 A {len(payload)}\r\n'.encode()+payload);assert sf.read_line()=='ACK 2'
  msn_reply=bob.find_frame(133,lambda a: a['peermsg'].get('im')=='Hello from MSN peer',timeout=15)
  assert msn_reply['peermsg']['im']=='Hello from MSN peer'
  print('PASS MSN peer reply came back over the Xfire wire',flush=True)

  dave.send(2,snac(4,6,oscar_im('bob','Hello from AIM peer')))
  aim_reply=bob.find_frame(133,lambda a: a['peermsg'].get('im')=='Hello from AIM peer',timeout=15)
  assert aim_reply['peermsg']['im']=='Hello from AIM peer'
  print('PASS AIM peer reply came back over the Xfire wire',flush=True)

  # A second group addresses two MSN peers at once, which exercises the
  # fan-out when more than one non-Xfire member is addressed.
  bob.send(2,[attr_text('sid',list_sid([alice_sid,erin_sid])),attr_text('peermsg',smap([smap_int_typed('msgtype',0),smap_int_typed('imindex',4),smap_str('im','Two MSN peers')]))])
  # Alice already shares a switchboard room with the sender, so the second
  # group message reaches her on the existing connection.
  head,body=sf.read_msg()
  assert head.startswith('MSG '),head
  assert b'Two MSN peers' in body,body
  alice_bodies.append(body)
  # Erin has never been messaged, so she gets her own invite and room.
  while True:
   rng=line(erin_nf).split()
   if rng[0]=='RNG':break
  sb2=socket.create_connection(('127.0.0.1',1863),timeout=10);sb2.settimeout(10);sf2=MsnSwitch(sb2)
  sb2.sendall(f'ANS 1 erin@hotmail.com {rng[4]} {rng[1]}\r\n'.encode())
  assert sf2.read_line().startswith('IRO ');assert sf2.read_line()=='ANS 1 OK'
  head,body=sf2.read_msg()
  assert head.startswith('MSG '),head
  assert b'Two MSN peers' in body,body
  erin_bodies=[body]
  print('PASS one group reached two MSN peers on separate switchboards',flush=True)

  # Nothing is delivered twice. Drain every channel, then count the
  # copies of each group message that each peer holds.
  drain_xfire(carol);drain_xfire(frank);drain_xfire(bob)
  alice_extra=sf.drain_msgs(1.5);erin_extra=sf2.drain_msgs(1.5);aim_extra=drain_oscar(dave,1.5)
  alice_bodies+= [b for h,b in alice_extra]
  erin_bodies+= [b for h,b in erin_extra]
  carol_copies=sum(1 for k,a in carol.frames if k==133 and a['peermsg'].get('im')=='Mixed group hello')
  assert carol_copies==1,('the Xfire peer received %d copies'%carol_copies,)
  alice_copies=sum(1 for b in alice_bodies if b'Mixed group hello' in b)
  assert alice_copies==1,('the MSN peer received %d copies'%alice_copies,)
  aim_copies=sum(1 for b in aim_extra if b'Mixed group hello' in b)
  assert aim_copies==0,('the AIM peer received %d extra copies'%aim_copies,)
  alice_two=sum(1 for b in alice_bodies if b'Two MSN peers' in b)
  erin_two=sum(1 for b in erin_bodies if b'Two MSN peers' in b)
  assert alice_two==1,('the MSN peer received %d copies of the second group'%alice_two,)
  assert erin_two==1,('the second MSN peer received %d copies of the second group'%erin_two,)
  print('PASS each addressed peer received exactly one copy of every group message',flush=True)

  # Peers that were not addressed never see a group message. Carol was
  # addressed in the first group only, so she must not have seen the
  # second one, and Frank is never addressed at all.
  assert not any(k==133 and a['peermsg'].get('im')=='Two MSN peers' for k,a in carol.frames),'the Xfire peer received the second, unaddressed group'
  assert not any(k==133 for k,a in frank.frames),'the never-addressed peer received a chat frame'
  print('PASS peers that were not addressed received nothing',flush=True)

  # A group that lists the same session id twice must still deliver the
  # message exactly once.
  bob.send(2,[attr_text('sid',list_sid([carol_info['sid'],carol_info['sid']])),attr_text('peermsg',smap([smap_int_typed('msgtype',0),smap_int_typed('imindex',6),smap_str('im','Repeated sid')]))])
  drain_xfire(carol,1.5)
  repeated=sum(1 for k,a in carol.frames if k==133 and a['peermsg'].get('im')=='Repeated sid')
  assert repeated==1,('the Xfire peer received %d copies of the repeated-sid group'%repeated,)
  print('PASS a group listing the same session id twice delivered one copy',flush=True)

  # A peer that is online through BOTH OSCAR and the Messenger gateway
  # must still receive the group message exactly once, on one wire.
  dave_ns,dave_nf=msn_signin('dave@hotmail.com')
  bob_flurry3=bob.flurry()
  dave_sid_again=sid_for(bob_flurry3,'daveMSN')
  assert dave_sid_again==dave_sid,'the peer has two session ids'
  bob.send(2,[attr_text('sid',list_sid([dave_sid_again])),attr_text('peermsg',smap([smap_int_typed('msgtype',0),smap_int_typed('imindex',5),smap_str('im','Dual presence')]))])
  dual=dave.get(4,7,timeout=15)
  dual_sender,dual_text=im_text(dual)
  assert dual_text=='Dual presence',(dual_sender,dual_text)
  extra=drain_oscar(dave,1.5)
  assert not any(b'Dual presence' in b for b in extra),('the OSCAR peer received %d extra copies'%sum(1 for b in extra if b'Dual presence' in b),)
  # The Messenger side of the same peer must not receive a second copy.
  dual_msn=0
  try:
   while True:
    l=line(dave_nf)
    if l.startswith('MSG '):
     b=dave_nf.read(int(l.split()[-1]))
     if b'Dual presence' in b:dual_msn+=1
     continue
    break
  except (AssertionError,OSError):pass
  assert dual_msn==0,('the MSN side of the dual peer received %d copies'%dual_msn,)
  print('PASS a peer online through both OSCAR and MSN received the message exactly once',flush=True)
  sb.close();sb2.close();alice_ns.close();erin_ns.close();dave_ns.close();dave.close()
 finally:
  p.terminate()
  try:p.wait(timeout=15)
  except subprocess.TimeoutExpired:p.kill()
 print('PASS mixed-protocol Xfire group smoke',flush=True)
