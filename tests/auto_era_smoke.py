#!/usr/bin/env python3
"""Verify per-client archive era selection with isolated, distinct cached snapshots.
Usage: python3 tests/auto_era_smoke.py PATH_TO_RETROWEB
"""
import hashlib,http.client,json,os,pathlib,socket,ssl,subprocess,sys,tempfile,time
binary=str(pathlib.Path(sys.argv[1]).resolve())
UAS={
 '1996':['Mozilla/2.0 (compatible; MSIE 3.0; Windows 3.11)', 'Mozilla/4.0 (compatible; MSIE 5.5; Windows 95)', 'Mozilla/4.0 (compatible; MSIE 5.0; Windows NT 4.0)'],
 '1999':['Mozilla/4.0 (compatible; MSIE 5.5; Windows 98)', 'Mozilla/4.0 (compatible; MSIE 5.5; Win 9x 4.90)', 'Mozilla/4.0 (compatible; MSIE 6.0; Windows NT 5.0)'],
 '2004':['Mozilla/4.0 (compatible; MSIE 6.0; Windows NT 5.1)', 'Mozilla/5.0 (Windows NT 5.2; Win64; x64)', 'Mozilla/4.0 (compatible; MSIE 6.0; Windows XP)', 'Mozilla/4.0 (compatible; MSIE 6.0; WinXP)', 'Mozilla/5.0 (X11; Linux x86_64)'],
 '2007':['Mozilla/5.0 (Windows NT 6.0)'],
 '2010':['Mozilla/5.0 (Windows NT 10.0; Win64; x64)'],
 '1998':['Mozilla/4.0 (compatible; MSIE 5.0; Win32)', '']}
def port():
 with socket.socket() as s:s.bind(('127.0.0.1',0));return s.getsockname()[1]
def cache(data,host,years):
 url='http://'+host+'/index.html';key=hashlib.sha256(url.encode()).hexdigest()
 for year in years:
  d=data/'cache'/'wayback'/year/host;d.mkdir(parents=True,exist_ok=True)
  m={'original_url':url,'host':host,'requested_era':year,'snapshot_ts':year+'1201000000','status':200,'content_type':'text/plain','redirect_location':None,'cached_unix':1}
  (d/(key+'.meta.json')).write_text(json.dumps(m));(d/(key+'.body')).write_bytes(('snapshot-'+year).encode())
def launch(root,settings):
 cfg=root/'config.toml'
 if cfg.exists():
  import tomllib
  p=int(tomllib.loads(cfg.read_text())['listen'].rsplit(':',1)[1])
 else:
  p=port();cfg.write_text(f'listen="127.0.0.1:{p}"\ndata_dir="{root}/data"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\nmodem_profile="unlimited"\npipeline_order=["archive_org"]\n'+settings)
 log=(root/'log').open('a+');proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(cfg)],cwd=root,stdout=log,stderr=subprocess.STDOUT,env=dict(os.environ,NO_COLOR='1'))
 for _ in range(500):
  if proc.poll() is not None:raise RuntimeError((root/'log').read_text())
  try:
   s=socket.create_connection(('127.0.0.1',p),timeout=1);s.close();return p,proc,log
  except OSError:time.sleep(.05)
 raise RuntimeError('startup timed out')
def stop(proc,log):
 proc.terminate()
 try:proc.wait(timeout=5)
 except subprocess.TimeoutExpired:proc.kill();proc.wait()
 log.close()
def req(p,path,ua='',cookie=None,method='GET',body=None):
 h={'User-Agent':ua,'Connection':'close'}
 if cookie:h['Cookie']=cookie
 if body is not None:h['Content-Type']='application/json';body=json.dumps(body)
 c=http.client.HTTPConnection('127.0.0.1',p,timeout=15);c.request(method,path,body=body,headers=h);r=c.getresponse();b=r.read();headers={k.lower():v for k,v in r.getheaders()};c.close();return r.status,headers,b
def check(p,path,ua,year,cookie=None):
 status,h,b=req(p,path,ua,cookie);assert status==200 and h['x-retroweb-source'].startswith('wayback-cache') and b==('snapshot-'+year).encode(),(path,ua,year,status,h,b)

with tempfile.TemporaryDirectory(prefix='retroweb-auto-era-') as d:
 root=pathlib.Path(d);data=root/'data';years=['1996','1998','1999','2001','2002','2004','2007','2010']
 for host in ['era.example.test','rule.example.test']:cache(data,host,years)
 # An old persisted state without the new setting migrates to auto.
 (data/'runtime_state.json').write_text(json.dumps({'pipeline_order':['archive_org'],'browservice_enabled':False,'modem_profile':'unlimited','domain_rules':[{'domain':'rule.example.test','mode':'wayback','era':'2001'}]}))
 p,proc,log=launch(root,'')
 try:
  for year,agents in UAS.items():
   for ua in agents:
    check(p,'http://era.example.test/index.html',ua,year)
    check(p,'/_proxy/http://era.example.test/index.html',ua,year)
  xp=UAS['2004'][0];check(p,'http://rule.example.test/index.html',xp,'2001')
  # Intercepted HTTPS still uses the actual request's User-Agent.
  sock=socket.create_connection(('127.0.0.1',p),timeout=10);sock.sendall(b'CONNECT era.example.test:443 HTTP/1.1\r\nHost: era.example.test:443\r\n\r\n')
  connect=b''
  while not connect.endswith(b'\r\n\r\n'):connect+=sock.recv(1)
  assert b' 200 ' in connect,connect
  tls=ssl._create_unverified_context().wrap_socket(sock,server_hostname='era.example.test')
  tls.sendall(('GET /index.html HTTP/1.0\r\nHost: era.example.test\r\nUser-Agent: '+xp+'\r\nConnection: close\r\n\r\n').encode())
  raw=b''
  while True:
   chunk=tls.recv(65536)
   if not chunk:break
   raw+=chunk
  tls.close();header,body=raw.split(b'\r\n\r\n',1);assert header.startswith(b'HTTP/1.0 200 ') and body==b'snapshot-2004',(header,body)
  check(p,'http://era.example.test:1996/index.html',xp,'1996')
  check(p,'http://era.example.test:2002/index.html',xp,'2002')
  check(p,'/_proxy/http://era.example.test:1996/index.html',xp,'1996')
  check(p,'/_proxy/http://era.example.test/index.html',xp,'2001','rw_era=2001')
  check(p,'/_proxy/http://era.example.test/index.html',xp,'2004','rw_era=auto')
  status,h,b=req(p,'/_api/status');state=json.loads(b);assert state['settings']['auto_era'] is True,state['settings']
  status,h,html=req(p,'/');assert b'Automatic (client OS)' in html and b'<option value="2002">' in html and b'<option value="2004">' in html and b'<option value="2007">' in html
  settings=state['settings'];settings['auto_era']=False;settings['default_era']='2001'
  status,h,b=req(p,'/_api/settings',method='POST',body=settings);assert status==200,(status,b)
  check(p,'http://era.example.test/index.html',xp,'2001')
  check(p,'/_proxy/http://era.example.test/index.html',xp,'1999','rw_era=1999')
  settings['auto_era']=True;status,h,b=req(p,'/_api/settings',method='POST',body=settings);assert status==200,(status,b)
  check(p,'http://era.example.test/index.html',xp,'2004')
  # Unknown clients use the configurable fallback, not an invented Windows OS.
  check(p,'http://era.example.test/index.html','', '2001')
  print('PASS: client years, unknown fallback, old state migration, domain/year-port/portal overrides, UI, settings')
 finally:stop(proc,log)
 # Persisted auto setting survives restart; no mixing clients at same proxy.
 p,proc,log=launch(root,'')
 try:check(p,'http://era.example.test/index.html',UAS['2004'][0],'2004');check(p,'http://era.example.test/index.html',UAS['1999'][0],'1999');print('PASS: persisted auto mode and separate clients after restart')
 finally:stop(proc,log)

# An explicit config override works on a fresh install.
with tempfile.TemporaryDirectory(prefix='retroweb-manual-era-') as d:
 root=pathlib.Path(d);data=root/'data';cache(data,'era.example.test',['1998','2001','2002'])
 p,proc,log=launch(root,'auto_era=false\ndefault_era="2001"\n')
 try:
  check(p,'http://era.example.test/index.html',UAS['2004'][0],'2001')
  assert json.loads(req(p,'/_api/status')[2])['settings']['auto_era'] is False
  print('PASS: fresh config can explicitly disable auto and choose fixed default')
 finally:stop(proc,log)
