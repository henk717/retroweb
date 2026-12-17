#!/usr/bin/env python3
"""Scripted Xfire chat room test.

This is the regression for the "Create Group Chat" button that did nothing.

Xfire group chat is not a fan-out of transient addressed messages: it is a
server-side room with its own identity (a 21-byte DID), its own membership
list and its own routing. The real client drives it with wire kind 25
(0x19), whose two attributes are `climsg` (the command code) and `msg` (an
integer-keyed attribute map with the arguments). See `docs/XFIRE-ROOMS.md`.

The script checks, at the protocol level, that

  * a create request with the all-zero identifier gets a join-info answer
    (kind 351) that carries a server assigned 21-byte identifier,
  * the room survives a restart of the server,
  * the room information (kind 368) lists the members the server keeps,
  * an invitation (kind 356) reaches the invited client,
  * a room message (kind 355) reaches the other members and is not echoed
    back to the sender,
  * a member that leaves is announced (kind 354),
  * a room with a password asks for it (result 4) and rejects a wrong one
    (result 5),
  * a client that is not a member cannot talk into the room,
  * and the readable `msn` suffixed alias is what the friends list shows.
"""
import hashlib,http.client,json,os,pathlib,re,socket,struct,subprocess,sys,tempfile,time
import sys as _sys,pathlib as _pathlib
_sys.path.insert(0,str(_pathlib.Path(__file__).resolve().parent))
from smoke_ports import wait_ports_free
from xfire_proto import *
from xfire_proto import (Client,attr_text,s_val,i_val,b_val,did_val,list_did,imap,
                         list_int,list_str,smap,smap_int_typed,smap_str)
bin=str(pathlib.Path(sys.argv[1]).resolve()); isape=bin.endswith('.com'); exe=(['/bin/sh',bin] if isape else [bin])

def port():
 s=socket.socket();s.bind(('127.0.0.1',0));p=s.getsockname()[1];s.close();return p

# Room command codes and attribute ids, as the real client uses them.
CMD_CREATE_JOIN=0x4CF4;CMD_LEAVE=0x4CF5;CMD_SEND=0x4CF6;CMD_TOPIC=0x4CF8
CMD_MEMBER_PERM=0x4CF9;CMD_ROOM_INFO=0x4CFA;CMD_KICK=0x4CFB;CMD_INVITE=0x4CFC
CMD_SAVE=0x4CFD
A_USERID=0x01;A_USERNAME=0x02;A_DID=0x04;A_ROOM_NAME=0x05;A_REQUEST_INDEX=0x0B;A_RESULT=0x0C
A_NICK=0x0D;A_PERMISSION=0x12;A_USERID_LIST=0x18;A_MESSAGE=0x2E;A_PASSWORD=0x5F
A_MEMBER_IDS=0x33;A_MEMBER_PERMISSIONS=0x44;A_MEMBER_NAMES=0x42;A_MEMBER_NICKS=0x43
K_TOPIC=350;K_JOIN_INFO=351;K_USER_JOINED=353;K_USER_LEFT=354;K_ROOM_MESSAGE=355
K_INVITATION=356;K_MEMBER_PERMISSION=357;K_ROOM_INFO=368

def room_request(client,command,entries):
 """Send one kind 25 room command."""
 client.send(25,[attr_text('climsg',i_val(command)),attr_text('msg',imap(entries))])

def create_join(client,did,name,password=''):
 room_request(client,CMD_CREATE_JOIN,[
  (A_DID,did_val(did)),
  (A_REQUEST_INDEX,i_val(1)),
  (0xAA,i_val(1)),
  (A_ROOM_NAME,s_val(name)),
  (A_PASSWORD,s_val(password)),
  (0xA7,b_val(0)),
 ])

def room_message_send(client,did,text):
 room_request(client,CMD_SEND,[(A_DID,did_val(did)),(A_MESSAGE,s_val(text))])

with tempfile.TemporaryDirectory(prefix='retroweb-xfire-room-') as tmp:
 root=pathlib.Path(tmp);data=root/'data';(data/'mail').mkdir(parents=True)
 salt='test-salt';pw=hashlib.sha256((salt+':retroweb-mail:secret').encode()).hexdigest()
 contacts={'bob@aol.com':['carol@aol.com','alice@hotmail.com','dana@hotmail.com'],
           'carol@aol.com':['bob@aol.com'],
           'alice@hotmail.com':['bob@aol.com'],
           'dana@hotmail.com':['bob@aol.com']}
 accounts={}
 for user,domain,provider in [('bob','aol.com','aol'),('carol','aol.com','aol'),('alice','hotmail.com','hotmail'),('dana','hotmail.com','hotmail')]:
  email=user+'@'+domain
  accounts[email]=dict(email=email,username=user,domain=domain,full_name=user.title(),
                       provider=provider,salt=salt,password_hash=pw,created_date='1998-11-28',
                       messenger_contacts=contacts[email])
 (data/'mail/accounts.json').write_text(json.dumps(accounts))
 # The primary names stay the old generated ones; the readable alias is
 # allocated next to them.
 (data/'aim-screen-names.json').write_text(json.dumps({'version':1,'entries':{
   'bob@aol.com':'bob0d582c4b','carol@aol.com':'carol1a2b3c4d','alice@hotmail.com':'alice0d582c4b'},
   'friendly':{'alice@hotmail.com':'alicemsn'}}))
 http_port,xport=port(),port();cfg=root/'config.toml'
 cfg.write_text(f'listen="127.0.0.1:{http_port}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\n')
 for name in ['bob@aol.com','carol@aol.com','alice@hotmail.com']:
  r=subprocess.run(exe+['--config',str(cfg),'xfire-enroll',name],input=b'xfire-only-password\n',
                   stdout=subprocess.PIPE,stderr=subprocess.PIPE)
  assert r.returncode==0,(r.stdout,r.stderr)
 credential=json.loads((data/'xfire-credentials.json').read_text())
 name_of={email:info['name'] for email,info in credential.items()}
 env=dict(os.environ,RETROWEB_XFIRE_LISTEN=f'127.0.0.1:{xport}',NO_COLOR='1')

 def start():
  wait_ports_free()
  log=(root/'server.log').open('a+')
  proc=subprocess.Popen(exe+['run','-c',str(cfg)],cwd=root,stdout=log,stderr=log,env=env)
  for _ in range(400):
   if proc.poll() is not None:raise RuntimeError((root/'server.log').read_text())
   try:socket.create_connection(('127.0.0.1',xport),.2).close();break
   except OSError:time.sleep(.1)
  else:raise RuntimeError((root/'server.log').read_text())
  return proc,log

 proc,log=start()
 try:
  bob=Client(xport);bob_info=bob.login(name_of['bob@aol.com'],'xfire-only-password')
  bob_flurry=bob.flurry()
  carol=Client(xport);carol_info=carol.login(name_of['carol@aol.com'],'xfire-only-password')
  carol_flurry=carol.flurry()
  bob_uid=bob_info['userid'];carol_uid=carol_info['userid']
  assert bob_uid>0 and carol_uid>0 and bob_uid!=carol_uid

  # The readable alias is what the friends list shows, not the generated
  # primary name.
  assert 'aliceMSN' in bob_flurry[131]['friends'],bob_flurry[131]
  assert 'alice0d582c4b' not in bob_flurry[131]['friends'],bob_flurry[131]
  print('PASS friends list shows the readable msn alias',flush=True)

  # --- create a room ----------------------------------------------------
  create_join(bob,b'\x00'*21,'Lounge')
  join=bob.find_frame(K_JOIN_INFO,lambda a: True,timeout=10)
  did=join[A_DID]
  assert isinstance(did,bytes) and len(did)==21 and did!=b'\x00'*21,join
  assert join[A_RESULT]==0,join
  assert join[A_ROOM_NAME]=='Lounge',join
  assert join[A_PERMISSION]==5,join
  info=bob.find_frame(K_ROOM_INFO,lambda a: True,timeout=10)
  assert info[A_MEMBER_IDS]==[bob_uid],info
  assert info[A_MEMBER_NAMES]==[name_of['bob@aol.com']],info
  print('PASS create room answered with a server assigned 21-byte identifier',flush=True)

  # The room is on disk: the server keeps it, not the client.
  rooms_file=data/'xfire-rooms.json'
  assert rooms_file.exists(),'the room was not persisted'
  stored=json.loads(rooms_file.read_text())
  assert len(stored['entries'])==1,stored
  assert list(stored['entries'].values())[0]['name']=='Lounge',stored
  print('PASS room persisted on disk',flush=True)

  # --- invite a second member ------------------------------------------
  room_request(bob,CMD_INVITE,[(A_DID,did_val(did)),(A_USERID_LIST,list_int([carol_uid]))])
  invite=carol.find_frame(K_INVITATION,lambda a: True,timeout=10)
  assert invite[A_DID]==did,invite
  assert invite[A_ROOM_NAME]=='Lounge',invite
  assert invite[A_USERID]==bob_uid,invite
  print('PASS invitation delivered with the room identifier',flush=True)

  # --- the invited member joins ----------------------------------------
  create_join(carol,did,'Lounge')
  carol_join=carol.find_frame(K_JOIN_INFO,lambda a: a.get(A_RESULT)==0,timeout=10)
  assert carol_join[A_DID]==did,carol_join
  carol_info_frame=carol.find_frame(K_ROOM_INFO,lambda a: True,timeout=10)
  assert carol_info_frame[A_MEMBER_IDS]==[bob_uid,carol_uid],carol_info_frame
  assert carol_info_frame[A_MEMBER_PERMISSIONS]==[5,2],carol_info_frame
  joined=bob.find_frame(K_USER_JOINED,lambda a: True,timeout=10)
  assert joined[A_USERID]==carol_uid,joined
  assert joined[A_USERNAME]==name_of['carol@aol.com'],joined
  assert joined[A_PERMISSION]==2,joined
  print('PASS joining member sees the member list and the room announces the arrival',flush=True)

  # --- room messages ----------------------------------------------------
  room_message_send(bob,did,'Hello room')
  got=carol.find_frame(K_ROOM_MESSAGE,lambda a: a.get(A_MESSAGE)=='Hello room',timeout=10)
  assert got[A_USERID]==bob_uid,got
  assert got[A_DID]==did,got
  # The sender's own client shows the message as it is typed, so the room
  # copy must not come back to the sender.
  echoed=[a for k,a in bob.frames if k==K_ROOM_MESSAGE and a.get(A_MESSAGE)=='Hello room']
  assert not echoed,'the sender received its own room message'
  room_message_send(carol,did,'Hello back')
  back=bob.find_frame(K_ROOM_MESSAGE,lambda a: a.get(A_MESSAGE)=='Hello back',timeout=10)
  assert back[A_USERID]==carol_uid,back
  print('PASS room message reaches the other members only',flush=True)

  # --- room information request ----------------------------------------
  room_request(bob,CMD_ROOM_INFO,[(A_DID,list_did([did]))])
  req=bob.find_frame(K_ROOM_INFO,lambda a: a.get(A_MEMBER_IDS)==[bob_uid,carol_uid],timeout=10)
  assert req[A_DID]==did,req
  print('PASS room information request answered with the member list',flush=True)

  # --- a non member cannot talk into the room --------------------------
  outsider=Client(xport);outsider_info=outsider.login(name_of['alice@hotmail.com'],'xfire-only-password')
  outsider.flurry()
  room_message_send(outsider,did,'Let me in')
  assert not [a for k,a in carol.frames if k==K_ROOM_MESSAGE and a.get(A_MESSAGE)=='Let me in'],\
   'a client that is not a member reached the room'
  print('PASS a client that is not a member cannot post into the room',flush=True)

  # --- leaving ----------------------------------------------------------
  room_request(carol,CMD_LEAVE,[(A_DID,did_val(did))])
  left=bob.find_frame(K_USER_LEFT,lambda a: True,timeout=10)
  assert left[A_USERID]==carol_uid,left
  print('PASS leaving is announced to the remaining members',flush=True)

  # --- a room with a password ------------------------------------------
  create_join(bob,b'\x00'*21,'Locked','sekrit')
  locked=bob.find_frame(K_JOIN_INFO,lambda a: a.get(A_ROOM_NAME)=='Locked',timeout=10)
  locked_did=locked[A_DID]
  assert locked[A_RESULT]==0,locked
  # Joining without a password asks for it.
  create_join(outsider,locked_did,'Locked')
  need=outsider.find_frame(K_JOIN_INFO,lambda a: a.get(A_RESULT)==4,timeout=10)
  assert need[A_RESULT]==4,need
  # A wrong password is rejected.
  create_join(outsider,locked_did,'Locked','wrong')
  wrong=outsider.find_frame(K_JOIN_INFO,lambda a: a.get(A_RESULT)==5,timeout=10)
  assert wrong[A_RESULT]==5,wrong
  # The right password lets the member in.
  create_join(outsider,locked_did,'Locked','sekrit')
  ok=outsider.find_frame(K_JOIN_INFO,lambda a: a.get(A_RESULT)==0,timeout=10)
  assert ok[A_DID]==locked_did,ok
  print('PASS password protected room asks for the password and checks it',flush=True)

  # --- a room that mixes an Xfire member with an MSN member ------------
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
   c=http.client.HTTPConnection('127.0.0.1',http_port,timeout=10)
   c.request('GET','http://login.passport.com/login',headers={'Host':'login.passport.com',
             'Authorization':'Passport1.4 sign-in='+email.replace('@','%40')+',pwd=secret'})
   r=c.getresponse();r.read();hdr=dict(r.getheaders());c.close()
   token=re.search("from-PP='([^']+)'",str(hdr)).group(1)
   assert cmd('USR 3 TWN S '+token+'\r\n').startswith('USR 3 OK')
   assert cmd('CHG 4 NLN 0\r\n').startswith('CHG 4')
   return ns,nf
  def read_msn_msg(sf):
   head=line(sf);assert head.startswith('MSG '),head
   body=sf.read(int(head.split()[-1]));return head,body
  dana_ns,dana_nf=msn_signin('dana@hotmail.com')
  bob_flurry2=bob.flurry()
  dana_uid=None
  for i,n in enumerate(bob_flurry2[131]['friends']):
   if n=='danaMSN':dana_uid=bob_flurry2[131]['userid'][i]
  assert dana_uid is not None,bob_flurry2[131]
  create_join(bob,b'\x00'*21,'Mixed')
  mixed=bob.find_frame(K_JOIN_INFO,lambda a: a.get(A_ROOM_NAME)=='Mixed',timeout=10)
  mixed_did=mixed[A_DID]
  room_request(bob,CMD_INVITE,[(A_DID,did_val(mixed_did)),(A_USERID_LIST,list_int([dana_uid]))])
  # The invitation rides the Messenger switchboard to the peer that is not
  # on the Xfire wire.
  rng=None
  deadline=time.time()+20
  while time.time()<deadline:
   l=line(dana_nf).split()
   if l[0]=='RNG':rng=l;break
  assert rng is not None,'no switchboard request for the invited peer'
  sb=socket.create_connection(('127.0.0.1',1863),timeout=10);sb.settimeout(10);sf=sb.makefile('rb')
  sb.sendall(f'ANS 1 dana@hotmail.com {rng[4]} {rng[1]}\r\n'.encode())
  assert line(sf).startswith('IRO ');assert line(sf)=='ANS 1 OK'
  head,body=read_msn_msg(sf)
  assert b'invited you to the Xfire room' in body,body
  print('PASS invitation to a peer on another protocol reaches that protocol',flush=True)
  # A room message reaches that peer as well.
  room_message_send(bob,mixed_did,'Mixed room hello')
  head,body=read_msn_msg(sf)
  assert b'[Mixed] Mixed room hello' in body,body
  print('PASS room message reaches a member that is on another protocol',flush=True)
  # The reply of that peer comes back into the room.
  payload=b'MIME-Version: 1.0\r\nContent-Type: text/plain; charset=UTF-8\r\n\r\nReply from the room'
  sb.sendall(f'MSG 2 A {len(payload)}\r\n'.encode()+payload);assert line(sf)=='ACK 2'
  reply=bob.find_frame(K_ROOM_MESSAGE,lambda a: a.get(A_MESSAGE)=='Reply from the room',timeout=15)
  assert reply[A_DID]==mixed_did,reply
  print('PASS the reply of a member on another protocol returns into the room',flush=True)
  sb.close();dana_ns.close()

  # --- persistence across a restart -------------------------------------
  bob.close();carol.close();outsider.close()
  proc.terminate()
  try:proc.wait(timeout=5)
  except subprocess.TimeoutExpired:proc.kill();proc.wait()
  log.close()
  proc,log=start()
  bob=Client(xport);bob.login(name_of['bob@aol.com'],'xfire-only-password');bob.flurry()
  carol=Client(xport);carol.login(name_of['carol@aol.com'],'xfire-only-password');carol.flurry()
  create_join(carol,did,'Lounge')
  rejoined=carol.find_frame(K_JOIN_INFO,lambda a: a.get(A_RESULT)==0,timeout=10)
  assert rejoined[A_DID]==did,rejoined
  assert rejoined[A_ROOM_NAME]=='Lounge',rejoined
  print('PASS the room is still there after the server restarts',flush=True)

  # --- a saved room is listed again on the next login -------------------
  # The client asks the server to remember the room.
  room_request(carol,CMD_SAVE,[(A_DID,did_val(did)),(0x2A,b_val(1))])
  time.sleep(0.5)
  # An account that saved nothing is listed with no rooms.
  alice=Client(xport);alice.login(name_of['alice@hotmail.com'],'xfire-only-password');alice.flurry()
  saved=alice.find_frame(155,lambda a: A_DID in a,timeout=10)
  assert saved[A_DID]==[],saved
  print('PASS an account with no saved room is listed with none',flush=True)
  # The account that saved the room is given it back when it signs in.
  carol.close()
  carol=Client(xport);carol.login(name_of['carol@aol.com'],'xfire-only-password');carol.flurry()
  saved=carol.find_frame(155,lambda a: A_DID in a,timeout=10)
  assert saved[A_DID]==[did],saved
  print('PASS a saved room is listed again when the account signs in',flush=True)
  # And the client can ask for its details; the server answers with the
  # summary of the rooms and then the room itself.
  room_request(carol,CMD_ROOM_INFO,[(A_DID,list_did([did]))])
  summary=carol.find_frame(358,lambda a: A_DID in a,timeout=10)
  assert summary[A_DID]==[did],summary
  assert summary[A_ROOM_NAME]==['Lounge'],summary
  detail=carol.find_frame(K_ROOM_INFO,lambda a: a.get(A_DID)==did,timeout=10)
  assert detail[A_MEMBER_NAMES]==[name_of['bob@aol.com'],name_of['carol@aol.com']],detail
  print('PASS the client can ask a saved room for its details again',flush=True)
  bob.close();carol.close();alice.close()
 finally:
  proc.terminate()
  try:proc.wait(timeout=5)
  except subprocess.TimeoutExpired:proc.kill();proc.wait()
  log.close()
  if sys.exc_info()[0]:print((root/'server.log').read_text(errors='replace')[-12000:],file=sys.stderr)
print('ALL XFIRE ROOM TESTS PASSED',flush=True)
