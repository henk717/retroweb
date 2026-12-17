#!/usr/bin/env python3
"""Scripted Xfire end-to-end test; not a substitute for the real 2006 client."""
import hashlib,http.client,json,os,pathlib,re,socket,struct,subprocess,sys,tempfile,threading,time
from http.server import BaseHTTPRequestHandler,ThreadingHTTPServer
import sys as _sys,pathlib as _pathlib
_sys.path.insert(0,str(_pathlib.Path(__file__).resolve().parent))
from smoke_ports import wait_ports_free
from xfire_proto import *
from xfire_proto import Client,msg,attr_text,s_val,i_val,list_sid,smap,smap_int_typed,smap_str
bin=str(pathlib.Path(sys.argv[1]).resolve()); isape=bin.endswith('.com'); exe=(['/bin/sh',bin] if isape else [bin])
def port():
 s=socket.socket();s.bind(('127.0.0.1',0));p=s.getsockname()[1];s.close();return p
class Mock(BaseHTTPRequestHandler):
 def do_POST(self):
  self.rfile.read(int(self.headers['content-length']));data=b'{"choices":[{"message":{"role":"assistant","content":"mock reply"}}]}'
  self.send_response(200);self.send_header('Content-Length',str(len(data)));self.end_headers();self.wfile.write(data)
 def log_message(self,*a):pass
llm=ThreadingHTTPServer(('127.0.0.1',0),Mock);threading.Thread(target=llm.serve_forever,daemon=True).start()

with tempfile.TemporaryDirectory(prefix='retroweb-xfire-test-') as tmp:
 root=pathlib.Path(tmp);data=root/'data';(data/'mail').mkdir(parents=True)
 salt='test-salt';pw=hashlib.sha256((salt+':retroweb-mail:secret').encode()).hexdigest()
 contacts={'bob@aol.com':['carol@aol.com','alice@aol.com','helper@hotmail.com','echo@hotmail.com'],
           'carol@aol.com':['bob@aol.com'],
           'alice@hotmail.com':[]}
 accounts={}
 for user,domain,provider in [('alice','hotmail.com','hotmail'),('bob','aol.com','aol'),('carol','aol.com','aol')]:
  email=user+'@'+domain
  accounts[email]=dict(email=email,username=user,domain=domain,full_name=user.title(),provider=provider,salt=salt,password_hash=pw,created_date='1998-11-28',messenger_contacts=contacts[email])
 (data/'mail/accounts.json').write_text(json.dumps(accounts));(data/'bots.json').write_text(json.dumps([dict(email='helper@hotmail.com',url=f'http://127.0.0.1:{llm.server_port}',model='test'),dict(email='alice@aol.com',url=f'http://127.0.0.1:{llm.server_port}',model='test')]))
 (data/'aim-screen-names.json').write_text(json.dumps({'version':1,'entries':{'alice@hotmail.com':'alice0d582c4b','helper@hotmail.com':'helper7550ecac','echo@hotmail.com':'echo733803d3'}}))
 http_port,xport=port(),port();cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{http_port}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\n')
 for name in ['bob@aol.com','carol@aol.com','alice@hotmail.com']:
  r=subprocess.run(exe+['--config',str(cfg),'xfire-enroll',name],input=b'xfire-only-password\n',stdout=subprocess.PIPE,stderr=subprocess.PIPE);assert r.returncode==0,(r.stdout,r.stderr)
 credential=json.loads((data/'xfire-credentials.json').read_text());assert credential['bob@aol.com']['account_salt']==salt and len(credential['bob@aol.com']['inner'])==40
 name_of={email:info['name'] for email,info in credential.items()}
 r=subprocess.run(exe+['--config',str(cfg),'aim-names'],capture_output=True,check=True,text=True);aliases={line.split()[1]:line.split()[0] for line in r.stdout.splitlines() if len(line.split())==2 and '@' in line};assert aliases['bob@aol.com']=='bob';assert aliases['carol@aol.com']=='carol';print('aliases',aliases,flush=True)
 env=dict(os.environ,RETROWEB_XFIRE_LISTEN=f'127.0.0.1:{xport}',NO_COLOR='1')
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
  print('PASS Xfire listener info log',flush=True)
  # Bad password is rejected with a login failure.
  bad=Client(xport);bad.login(name_of['bob@aol.com'],'not-the-password',expect_success=False);bad.close()
  print('PASS bad password rejected',flush=True)
  bob=Client(xport);bob_info=bob.login(name_of['bob@aol.com'],'xfire-only-password');assert bob_info['userid']>0 and len(bob_info['sid'])==16
  carol=Client(xport);carol_info=carol.login(name_of['carol@aol.com'],'xfire-only-password');assert carol_info['userid']>0 and len(carol_info['sid'])==16
  bob_flurry=bob.flurry();carol_flurry=carol.flurry()
  assert list(bob_flurry[131]['userid']).count(carol_info['userid'])==1 and carol_info['userid'] in bob_flurry[131]['userid']
  assert 'carol' in bob_flurry[131]['friends'] and len(bob_flurry[131]['nick'])==len(bob_flurry[131]['userid'])
  assert 'bob' in carol_flurry[131]['friends'] and bob_info['userid'] in carol_flurry[131]['userid']
  assert bob_flurry[132]['sid'] and any(s!=b'\x00'*16 for s in bob_flurry[132]['sid']),bob_flurry[132]
  assert carol_flurry[132]['sid'] and any(s!=b'\x00'*16 for s in carol_flurry[132]['sid']),carol_flurry[132]
  pref_keys=set(bob_flurry[141][0x4c].keys()) if isinstance(bob_flurry[141].get(0x4c),dict) else set()
  assert pref_keys=={1,2,3,4,5,6,7,8,9,10,11,12,16,17,18,19,20,21},pref_keys
  assert 0 in bob_flurry[151][0x19] and 'Buddies' in bob_flurry[151][0x1a]
  assert bob_info['userid'] not in bob_flurry[152][0x01]
  assert bob_flurry[148]['max']==25 and bob_flurry[155][0x04]==[]
  bob.send(16,[attr_text('lang',s_val('en')),attr_text('skin',s_val('default')),attr_text('theme',s_val('')),attr_text('partner',s_val(''))])
  did=bob.expect(400);assert len(did['did'])==21
  print('PASS login flurry: prefs, groups, server list, chat rooms, friends list and session assign',flush=True)
  # Bidirectional direct chat through the server.
  def chat(client,target_sid,index,text):
   client.send(2,[attr_text('sid',sid_val(target_sid)),attr_text('peermsg',smap([smap_int_typed('msgtype',0),smap_int_typed('imindex',index),smap_str('im',text)]))])
  chat(bob,carol_info['sid'],1,'Hello Carol')
  msg1=carol.expect(133);assert msg1['sid']==bob_info['sid'] and msg1['peermsg']['im']=='Hello Carol' and msg1['peermsg']['msgtype']==0,msg1
  chat(carol,bob_info['sid'],1,'Hello Bob')
  msg2=bob.expect(133);assert msg2['sid']==carol_info['sid'] and msg2['peermsg']['im']=='Hello Bob',msg2
  print('PASS Xfire-to-Xfire chat through the Xfire server',flush=True)
  # The built-in MSN echo bot answers over the same wire. The friends
  # list shows the readable alias, while the generated primary name stays
  # valid for signing in and for addressing the contact.
  echo_name='echo733803d3'
  echo_alias='echo'
  def sid_for(flurry, name):
   uid=None
   for i,n in enumerate(flurry[131]['friends']):
    if n==name:uid=flurry[131]['userid'][i]
   assert uid is not None, name
   for i,u in enumerate(flurry[132]['userid']):
    if u==uid:return flurry[132]['sid'][i]
   return None
  def online_sid(flurry, uid):
   frame=bob.find_frame(132,lambda a: uid in a['userid'],timeout=10)
   return frame['sid'][frame['userid'].index(uid)]
  echo_uid=bob_flurry[131]['userid'][bob_flurry[131]['friends'].index(echo_alias)]
  # consume through any possibly-stashed stale assign frames until the full one shows up
  echo_sid=online_sid(bob_flurry,echo_uid)
  assert echo_sid and echo_sid!=b'\x00'*16
  chat(bob,echo_sid,2,'Echo round trip')
  echo_msg=bob.expect(133);assert echo_msg['peermsg']['im']=='Echo round trip' and echo_msg['sid']==echo_sid,echo_msg
  print('PASS echo bot reply over Xfire',flush=True)
  # The AOL chatbot is reachable the same way.
  alice_uid=bob_flurry[131]['userid'][bob_flurry[131]['friends'].index('alice')]
  alice_sid=online_sid(bob_flurry,alice_uid)
  assert alice_sid and alice_sid!=b'\x00'*16
  chat(bob,alice_sid,3,'Hello Alice')
  alice_msg=bob.expect(133);assert b'mock reply' in alice_msg['peermsg']['im'].encode() and alice_msg['sid']==alice_sid,alice_msg
  print('PASS AOL chatbot reply over Xfire',flush=True)
  # Nickname change reaches online friends with their own refreshed list.
  bob.send(14,[attr_text('nick',s_val('Biff'))])
  refresh=carol.expect(131)
  assert 'bob' in refresh['friends'] and refresh['nick'][refresh['friends'].index('bob')]=='Biff',refresh
  print('PASS nickname change pushed to an online friend',flush=True)
  # Friend request flow: bob invites the unrelated hotmail account.
  alice=Client(xport);alice_info=alice.login(name_of['alice@hotmail.com'],'xfire-only-password');alice.flurry()
  bob.send(6,[attr_text('name',s_val(name_of['alice@hotmail.com'])),attr_text('msg',s_val('will you be my friend?'))])
  invite=alice.expect(138)
  assert invite['name']==[name_of['bob@aol.com']] and invite['msg']==['will you be my friend?'],invite
  alice.send(7,[attr_text('name',s_val(name_of['bob@aol.com']))])
  alice_refresh=alice.expect(131);assert name_of['bob@aol.com'] in alice_refresh['friends'],alice_refresh
  bob_refresh=bob.expect(131);assert 'aliceMSN' in bob_refresh['friends'],bob_refresh
  # Both sides now assign each other an online session.
  assign_bob=bob.find_frame(132,lambda a: alice_info['userid'] in a['userid'],timeout=10);assert alice_info['userid'] in assign_bob['userid']
  assign_alice=alice.find_frame(132,lambda a: bob_info['userid'] in a['userid'],timeout=10);assert bob_info['userid'] in assign_alice['userid']
  print('PASS friend invitation, accept, mutual contact and online assignment',flush=True)
  # Group chat: one message addressed to several session ids reaches every
  # member of the group, and nobody outside it.
  def group_chat(client,sids,index,text):
   client.send(2,[attr_text('sid',list_sid(sids)),attr_text('peermsg',smap([smap_int_typed('msgtype',0),smap_int_typed('imindex',index),smap_str('im',text)]))])
  group_sids=[carol_info['sid'],alice_info['sid']]
  group_chat(bob,group_sids,7,'Group hello everybody')
  carol_group=carol.find_frame(133,lambda a: a['peermsg'].get('im')=='Group hello everybody',timeout=10)
  alice_group=alice.find_frame(133,lambda a: a['peermsg'].get('im')=='Group hello everybody',timeout=10)
  assert carol_group['sid']==bob_info['sid'],carol_group
  assert alice_group['sid']==bob_info['sid'],alice_group
  chat(bob,carol_info['sid'],8,'Solo to Carol')
  solo=carol.find_frame(133,lambda a: a['peermsg'].get('im')=='Solo to Carol',timeout=10)
  assert solo['peermsg']['im']=='Solo to Carol'
  assert not any(k==133 and a['peermsg'].get('im')=='Solo to Carol' for k,a in alice.frames),'a message that was not addressed to alice reached alice'
  print('PASS Xfire group chat fans one message out to every addressed member only',flush=True)
  # Adding a chatbot as a friend auto-accepts; the bot appears online at once.
  echo_name='echo733803d3'
  alice.send(6,[attr_text('name',s_val(echo_name)),attr_text('msg',s_val('please chat'))])
  add_refresh=alice.expect(131)
  assert echo_alias in add_refresh['friends'], add_refresh
  echo_uid=add_refresh['userid'][add_refresh['friends'].index(echo_alias)]
  echo_assign=alice.find_frame(132,lambda a: echo_uid in a['userid'] and a['sid'][a['userid'].index(echo_uid)]!=b'\x00'*16,timeout=5)
  echo_sid=echo_assign['sid'][echo_assign['userid'].index(echo_uid)]
  chat(alice,echo_sid,5,'Hello Echo Bot')
  alice_echo=alice.find_frame(133,lambda a: a['peermsg'].get('im')=='Hello Echo Bot',timeout=5)
  assert alice_echo['peermsg']['im']=='Hello Echo Bot'
  print('PASS adding the echo bot auto-accepts and replies',flush=True)
  # Xfire initiates a chat with an MSN-online friend; the message rides the MSN switchboard.
  alice.close()
  time.sleep(.5)
  ns=socket.create_connection(('127.0.0.1',1863),timeout=10);ns.settimeout(10);nf=ns.makefile('rb')
  def cmd(x):
   ns.sendall(x.encode());expected=x.split()[0]+' '+x.split()[1]
   while True:
    l=line(nf)
    if l.startswith('MSG '):nf.read(int(l.split()[-1]));continue
    if l.startswith(expected):return l
  assert cmd('VER 1 MSNP8 CVR0\r\n').startswith('VER 1')
  assert cmd('USR 2 TWN I alice@hotmail.com\r\n').startswith('USR 2 TWN S')
  c=http.client.HTTPConnection('127.0.0.1',http_port,timeout=10);c.request('GET','http://login.passport.com/login',headers={'Host':'login.passport.com','Authorization':'Passport1.4 sign-in=alice%40hotmail.com,pwd=secret'});r=c.getresponse();r.read();hdr=dict(r.getheaders());c.close();token=re.search("from-PP='([^']+)'",str(hdr)).group(1)
  assert cmd('USR 3 TWN S '+token+'\r\n').startswith('USR 3 OK');assert cmd('CHG 4 NLN 0\r\n').startswith('CHG 4')
  bob_flurry2=bob.flurry()
  alice_uid=None
  for i,n in enumerate(bob_flurry2[131]['friends']):
   if n=='aliceMSN':alice_uid=bob_flurry2[131]['userid'][i]
  assert alice_uid is not None, bob_flurry2[131]
  alice_assign=bob.find_frame(132,lambda a: alice_uid in a['userid'] and a['sid'][a['userid'].index(alice_uid)]!=b'\x00'*16,timeout=5)
  alice_sid=alice_assign['sid'][alice_assign['userid'].index(alice_uid)]
  chat(bob,alice_sid,4,'Hello from Xfire')
  while True:
   rng=line(nf).split()
   if rng[0]=='RNG':break
  sb=socket.create_connection(('127.0.0.1',1863),timeout=10);sb.settimeout(10);sf=sb.makefile('rb');sb.sendall(f'ANS 1 alice@hotmail.com {rng[4]} {rng[1]}\r\n'.encode())
  assert line(sf).startswith('IRO ');assert line(sf)=='ANS 1 OK';head=line(sf);assert head.startswith('MSG bob@aol.com'),head
  assert b'Hello from Xfire' in sf.read(int(head.split()[-1]))
  payload=b'MIME-Version: 1.0\r\nContent-Type: text/plain; charset=UTF-8\r\n\r\nHello from MSN'
  sb.sendall(f'MSG 2 A {len(payload)}\r\n'.encode()+payload);assert line(sf)=='ACK 2'
  reply=bob.find_frame(133,lambda a: a['peermsg'].get('im')=='Hello from MSN',timeout=10)
  assert reply['peermsg']['im']=='Hello from MSN'
  print('PASS Xfire-initiated message rides the MSN switchboard and MSN reply returns over Xfire',flush=True)
  sb.close();ns.close()
  # Logout drops the session and friends are told.
  bob.send(36,[])
  bob.close()
  offline=carol.find_frame(132,lambda a: bob_info['userid'] in a['userid'] and a['sid'][a['userid'].index(bob_info['userid'])]==b'\x00'*16,timeout=15)
  print('PASS logout pushed as offline session assign',flush=True)
  # Standalone Xfire account: no mail/AIM identity required at all.
  r=subprocess.run(exe+['--config',str(cfg),'xfire-local-add','henksolo'],input=b'solo-pass-123\n',stdout=subprocess.PIPE,stderr=subprocess.PIPE);assert r.returncode==0,(r.stdout,r.stderr)
  solo=Client(xport);solo_info=solo.login('henksolo','solo-pass-123');assert solo_info['userid']>0 and len(solo_info['sid'])==16
  solo_flurry=solo.flurry();assert list(solo_flurry[131]['friends'])==[],solo_flurry[131]
  solo.send(6,[attr_text('name',s_val('echo733803d3')),attr_text('msg',s_val('hi solo'))])
  add_refresh=solo.expect(131)
  assert 'echo' in add_refresh['friends'],add_refresh
  echo_uid=add_refresh['userid'][add_refresh['friends'].index('echo')]
  echo_assign=solo.find_frame(132,lambda a: echo_uid in a['userid'] and any(bytes(s)!=b'\x00'*16 for s in a['sid']),timeout=5)
  echo_sid=echo_assign['sid'][echo_assign['userid'].index(echo_uid)]
  chat(solo,echo_sid,5,'Hello from solo')
  solo_echo=solo.find_frame(133,lambda a: a['peermsg'].get('im')=='Hello from solo',timeout=5)
  assert solo_echo['peermsg']['im']=='Hello from solo'
  solo.send(9,[attr_text('userid',i_val(echo_uid))])
  rem=solo.expect(139);assert rem['userid']==echo_uid,rem
  solo.close()
  print('PASS standalone Xfire account logs in, auto-accepts the bot, chats and removes it',flush=True)
  # Wrong password rejected, removed account can no longer log in.
  bad=Client(xport);bad.login('henksolo','wrong-solo-pass',expect_success=False);bad.close()
  r=subprocess.run(exe+['--config',str(cfg),'xfire-local-remove','henksolo'],capture_output=True);assert r.returncode==0,(r.stdout,r.stderr)
  gone=Client(xport);gone.login('henksolo','solo-pass-123',expect_success=False);gone.close()
  print('PASS standalone Xfire account is rejected after removal',flush=True)
  # The PPP-facing internal socket also serves logins.
  ppp=Client(15191);ppp.login(name_of['bob@aol.com'],'xfire-only-password');ppp.close()
  print('PASS PPP-side internal Xfire socket accepts logins',flush=True)
  carol.close();alice.close()
 finally:
  p.terminate()
  try:p.wait(timeout=5)
  except subprocess.TimeoutExpired:p.kill();p.wait()
  log.close()
  if sys.exc_info()[0]:print((root/'server.log').read_text(errors='replace')[-12000:],file=sys.stderr)
llm.shutdown()
