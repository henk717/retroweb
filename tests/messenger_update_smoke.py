#!/usr/bin/env python3
"""CVR0/CVQ updates through HTTP gateway + native TCP, using inert MZ fixtures only."""
import http.client,json,os,pathlib,socket,subprocess,sys,tempfile,time,urllib.parse
binary=str(pathlib.Path(sys.argv[1]).resolve())
def port():
 with socket.socket() as s:s.bind(('127.0.0.1',0));return s.getsockname()[1]
def req(p,url,method='GET',body=None,head=None):
 c=http.client.HTTPConnection('127.0.0.1',p,timeout=10);h={'Connection':'close'};h.update(head or {});c.request(method,url,body,headers=h);r=c.getresponse();result=(r.status,{k.lower():v for k,v in r.getheaders()},r.read());c.close();return result
with tempfile.TemporaryDirectory(prefix='retroweb-msn-update-') as tmp:
 root=pathlib.Path(tmp);data=root/'data';p=port();cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{p}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\n')
 with (root/'log').open('w+') as log:
  proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(cfg)],cwd=root,stdout=log,stderr=log,env=dict(os.environ,NO_COLOR='1'))
  try:
   for _ in range(200):
    try:
     if req(p,'/_api/status')[0]==200:break
    except OSError:pass
    if proc.poll() is not None:raise RuntimeError((root/'log').read_text())
    time.sleep(.05)
   else:raise RuntimeError('start failed')
   d=data/'messenger-updates';assert d.is_dir();f=d/'setup.exe';ver=d/'version.txt'
   def gateway(body,sid=None):
    path='http://gateway.messenger.hotmail.com/gateway/gateway.dll?'+('Action=open&Server=NS' if sid is None else 'SessionID='+urllib.parse.quote(sid))
    st,h,b=req(p,path,'POST',body.encode(),{'Content-Type':'application/x-msn-messenger'});assert st==200,(st,b)
    sid=h['x-msn-messenger'].split('SessionID=')[1].split(';')[0];return sid,b.decode()
   legacy='VER 1 MSNP7 MSNP6 MSNP5 MSNP4 CVR0\r\n'
   sid,b=gateway(legacy);assert b=='VER 1 0\r\n',b
   url='http://messenger.hotmail.com/retroweb-messenger-update/setup.exe'
   assert req(p,url)[0]==404
   f.write_bytes(b'not an exe');sid,b=gateway(legacy);assert b=='VER 1 0\r\n'
   f.write_bytes(b'MZ'+b'INERT FIXTURE\0\xff');sid,b=gateway(legacy);assert b=='VER 1 0\r\n',b
   ver.write_text('5.0.0544\n');sid,b=gateway(legacy);assert b=='VER 1 CVR0\r\n',b
   _,b=gateway('USR 3 MD5 I alice@example.com\r\n',sid);assert b=='715 3\r\n',b
   sid,b=gateway('CVQ 2 0x0409 winnt 5.1 i386 XMSMSGS 4.7.0041\r\n',sid);assert b==f'CVQ 2 5.0.0544 5.0.0544 5.0.0544 {url} http://messenger.hotmail.com/retroweb-messenger-update/\r\n',b
   assert 'Session=close' in req(p,'http://gateway.messenger.hotmail.com/gateway/gateway.dll?Action=open&Server=NS','POST',(legacy+'CVQ 2 0x0409 win 4.10 i386 MSMSGS 4.6.0083\r\n').encode())[1]['x-msn-messenger']
   sid,b=gateway(legacy+'CVQ 2 0x0409 win 4.10 i386 MSMSGS 4.6.0083\r\n');assert 'CVQ 2 5.0.0544' in b,b
   st,h,b=req(p,url);assert st==200 and b==f.read_bytes() and h['content-type']=='application/octet-stream' and h['cache-control']=='no-store',(st,h,b)
   st,h,b=req(p,url,'HEAD');assert st==200 and int(h['content-length'])==f.stat().st_size and not b,(st,h,b)
   assert req(p,url,'POST')[0]==405
   st,h,b=req(p,'/_proxy/'+url);assert st==200 and b==f.read_bytes(),(st,h,b)
   st,h,b=req(p,'http://messenger.hotmail.com/retroweb-messenger-update/');assert st==200 and b'setup.exe' in b
   ver.write_text('6.0.0602\n');sid,b=gateway(legacy);sid,b=gateway('CVQ 4 0x0409 win 4.10 i386 MSMSGS 4.6.0083\r\n',sid);assert 'CVQ 4 6.0.0602 6.0.0602 6.0.0602' in b,b
   ver.write_text('6.0\r\nX-Evil: y');sid,b=gateway(legacy);assert b=='VER 1 0\r\n',b
   ver.unlink();f.unlink();(root/'outside.exe').write_bytes(b'MZoutside');f.symlink_to(root/'outside.exe');sid,b=gateway(legacy);assert b=='VER 1 0\r\n';assert req(p,url)[0]==404;f.unlink()
   f.write_bytes(b'MZ'+b'fixture');ver.write_text('5.0.0544');sid,b=gateway('VER 1 MSNP9 MSNP8 CVR0\r\n');assert b=='VER 1 MSNP9\r\n',b
   sid,b=gateway('VER 1 MSNP8 CVR0\r\n');assert b=='VER 1 MSNP8 CVR0\r\n',b
   sid,b=gateway('VER 1 MSNP18 CVR0\r\n');assert b=='VER 1 0\r\n',b
   # Native TCP uses the same core (the PPP listener binds 1863).
   for _ in range(100):
    try:ns=socket.create_connection(('127.0.0.1',1863),timeout=2);break
    except OSError:time.sleep(.05)
   else:raise AssertionError('native Messenger listener not ready')
   ns.settimeout(5);stream=ns.makefile('rb');ns.sendall(legacy.encode());assert stream.readline()==b'VER 1 CVR0\r\n';ns.sendall(b'CVQ 2 0x0409 win 4.10 i386 MSMSGS 4.6.0083\r\n');assert b'CVQ 2 5.0.0544' in stream.readline();assert stream.read(1)==b'', 'native update-only connection must close after CVQ';stream.close();ns.close()
   # The checked-in fixture is a synthetic MSI wrapped in a CAB and prefixed
   # with an inert MZ marker; it contains no real executable or user installer.
   import shutil
   ver.unlink();shutil.copyfile(pathlib.Path(__file__).parent/'fixtures/messenger-update-inert.bin',f)
   sid,b=gateway(legacy);assert b=='VER 1 CVR0\r\n',b
   sid,b=gateway('CVQ 2 0x0409 win 4.10 i386 MSMSGS 4.6.0083\r\n',sid);assert 'CVQ 2 6.0.0602 6.0.0602 6.0.0602' in b,b
   # A truncated or unrecognized installer cannot inherit the old cached version.
   f.write_bytes(b'MZbroken');sid,b=gateway(legacy);assert b=='VER 1 0\r\n',b
   sample=os.environ.get('RETROWEB_TEST_MESSENGER_INSTALLER')
   if sample:
    shutil.copyfile(sample,f);sid,b=gateway(legacy);assert b=='VER 1 CVR0\r\n',b
    sid,b=gateway('CVQ 2 0x0409 win 4.10 i386 MSMSGS 4.6.0083\r\n',sid);assert 'CVQ 2 5.0.0544 5.0.0544 5.0.0544' in b,b
    assert req(p,url)[2]==f.read_bytes();print('PASS: supplied inert inspection sample: MSI ProductVersion 5.0.0544 (not executed)')
   f.unlink();sid,b=gateway(legacy);assert b=='VER 1 0\r\n' and req(p,url)[0]==404
   print('PASS: legacy CVR0/CVQ gateway and native, single installer, version, bytes, HEAD, portal, hot reload, invalid and missing files, existing MSNP8/9')
  finally:
   proc.terminate();proc.wait(timeout=10)
