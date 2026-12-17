#!/usr/bin/env python3
"""AIM automatically uses existing and newly-created RetroWeb account passwords."""
import hashlib,http.client,json,os,pathlib,socket,struct,subprocess,sys,tempfile,time,urllib.parse
import sys as _sys,pathlib as _pathlib
_sys.path.insert(0,str(_pathlib.Path(__file__).resolve().parent))
from smoke_ports import wait_ports_free
# Reuse the OSCAR wire helpers, but not the other test's top-level scenario.
prelude=pathlib.Path(__file__).with_name('aim_network_smoke.py').read_text().split("with tempfile.TemporaryDirectory(prefix='retroweb-aim-test-')")[0]
exec(prelude,globals())
def post(web,action,fields):
 c=http.client.HTTPConnection('127.0.0.1',web,timeout=10)
 c.request('POST','http://www.aol.com/netmail/'+action,urllib.parse.urlencode(fields),{'Content-Type':'application/x-www-form-urlencoded','User-Agent':'Mozilla/4.0 (compatible; MSIE 6.0; Windows NT 5.1)'})
 r=c.getresponse();body=r.read();status=r.status;c.close();assert status==200;return body

def roasted(p,name,pw,valid):
 a=Oscar(p);key=bytes.fromhex('f32681c43986db9271a3b9e6537a957c');v=bytes(x^key[i%len(key)] for i,x in enumerate(pw.encode()))
 a.send(1,b'\0\0\0\1'+tlv(1,name.encode())+tlv(2,v));ch,reply=a.recv();a.close();assert ch==4;reply=tlvs(reply)
 if valid:assert 5 in reply and 6 in reply,reply
 else:assert reply.get(8)==b'\0\1',reply

def weak_login(p,name,pw,valid=True,replay=None):
 a=Oscar(p);a.send(1,b'\0\0\0\1');a.send(2,snac(0x17,6,tlv(1,name.encode())))
 frame=a.get(0x17,7);n=struct.unpack('!H',frame[:2])[0];key=frame[2:2+n]
 digest=replay or hashlib.md5(key+pw.encode()+b'AOL Instant Messenger (SM)').digest()
 a.send(2,snac(0x17,2,tlv(1,name.encode())+tlv(0x25,digest),2));reply=tlvs(a.get(0x17,3));a.close()
 if valid: assert 5 in reply and 6 in reply,reply
 else: assert reply.get(8)==b'\0\1',reply
 return key,digest

with tempfile.TemporaryDirectory(prefix='rw-aim-shared-') as tmp:
 root=pathlib.Path(tmp);data=root/'data';(data/'mail').mkdir(parents=True)
 salt='test-salt';passwd='secret';ph=hashlib.sha256((salt+':retroweb-mail:'+passwd).encode()).hexdigest()
 accounts={}
 for u in ('henk','jan'):
  e=u+'@aol.com';accounts[e]=dict(email=e,username=u,domain='aol.com',full_name=u,provider='aol',salt=salt,password_hash=ph,created_date='2002-01-01')
 (data/'mail/accounts.json').write_text(json.dumps(accounts)); web,aim=port(),port();cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{web}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\n')
 env=dict(os.environ,RETROWEB_AIM_LISTEN=f'127.0.0.1:{aim}',RETROWEB_AIM_ADVERTISED=f'127.0.0.1:{aim}',NO_COLOR='1');log=(root/'server.log').open('w+')
 def start():
  wait_ports_free()
  p=subprocess.Popen(exe+['run','-c',str(cfg)],cwd=root,stdout=log,stderr=log,env=env)
  for _ in range(300):
   if p.poll() is not None:raise AssertionError((root/'server.log').read_text(errors='replace'))
   try:socket.create_connection(('127.0.0.1',aim),.2).close();return p
   except OSError:time.sleep(.1)
  raise AssertionError('listener timeout')
 p=start()
 try:
  # Old accounts need no migration for clients sending a roasted password.
  roasted(aim,'jan','wrong',False);roasted(aim,'jan',passwd,True)
  # Existing strong-challenge account: salted mail hash alone cannot answer MD5.
  login(aim,'henk',passwd,False)
  assert b'Invalid Sign-In' in post(web,'login',{'login':'henk','passwd':'wrong'})
  login(aim,'henk',passwd,False)
  assert b'New Mail' in post(web,'login',{'login':'henk','passwd':passwd})
  c=login(aim,'henk@aol.com',passwd);c.close();time.sleep(.3)
  key,digest=weak_login(aim,'henk',passwd)
  key2,_=weak_login(aim,'henk',passwd,False,replay=digest)
  assert key != key2
  weak_login(aim,'henk','wrong',False)
  weak_login(aim,'unknown',passwd,False)
  # Signup captures the original password automatically, including short ones.
  assert b'Congratulations' in post(web,'signup',{'username':'newuser','password':'short','password2':'short','full_name':'New User'})
  c=login(aim,'newuser','short');c.close();time.sleep(.3)
  weak_login(aim,'newuser','short')
  p.terminate();p.wait(timeout=5);p=start()
  c=login(aim,'henk','secret');c.close();login(aim,'henk','incorrect',False)
  weak_login(aim,'henk','secret');weak_login(aim,'henk','secret',False,replay=digest)
  print('PASS: shared AOL password, roasted existing account, automatic webmail migration, signup, weak/strong, wrong password, replay and restart',flush=True)
 finally:
  p.terminate();p.wait(timeout=5);log.close()
  if sys.exc_info()[0]:print((root/'server.log').read_text(errors='replace')[-12000:],file=sys.stderr)
llm.shutdown()
