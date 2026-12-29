#!/usr/bin/env python3
"""LAN destination raw-cache bypass, including existing old cache entries.
Usage: python3 tests/raw_lan_cache_smoke.py NEW_APE PREVIOUS_APE
"""
import hashlib,http.client,http.server,json,os,pathlib,socket,subprocess,sys,tempfile,threading,time
new=str(pathlib.Path(sys.argv[1]).resolve());old=str(pathlib.Path(sys.argv[2]).resolve())
state={'v':1,'failed':False}
class Fixture(http.server.BaseHTTPRequestHandler):
 def log_message(self,*a):pass
 def do_GET(self):
  if not state['failed'] and (self.path=='/redirect' or self.path.endswith('/redirect')):
   self.send_response(302);self.send_header('Location',f'http://127.0.0.1:{self.server.server_port}/redirect-target');self.send_header('Content-Length','0');self.end_headers();return
  body=('fixture version '+str(state['v'])).encode();self.send_response(503 if state['failed'] else 200);self.send_header('Content-Type','text/plain');self.send_header('Content-Length',str(len(body)));self.end_headers();self.wfile.write(body)
 def do_CONNECT(self): self.send_response(502);self.send_header('Content-Length','0');self.end_headers()
class Server(http.server.ThreadingHTTPServer):daemon_threads=True
def free_port():
 with socket.socket() as s:s.bind(('127.0.0.1',0));return s.getsockname()[1]
def fetch(port,url,method='GET',data=None):
 c=http.client.HTTPConnection('127.0.0.1',port,timeout=30);headers={'Connection':'close','User-Agent':'Retro test browser'}
 if data is not None:headers['Content-Type']='application/json'
 c.request(method,url,data,headers);r=c.getresponse();x=(r.status,dict((k.lower(),v) for k,v in r.getheaders()),r.read());c.close();return x
def launch(binary,root,port,fixtureport):
 cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{port}"\ndata_dir="{root}/data"\nmail_enabled=false\nrss_feeds=[]\nmodem_profile="unlimited"\nbrowservice_enabled=false\npipeline_order=["raw_live"]\n')
 env=dict(os.environ,NO_COLOR='1',HTTP_PROXY=f'http://127.0.0.1:{fixtureport}',HTTPS_PROXY=f'http://127.0.0.1:{fixtureport}',http_proxy=f'http://127.0.0.1:{fixtureport}',https_proxy=f'http://127.0.0.1:{fixtureport}',NO_PROXY='',no_proxy='')
 log=(root/'log').open('a+');proc=subprocess.Popen(([binary] if pathlib.Path(binary).read_bytes()[:4]==b'\x7fELF' else ['/bin/sh',binary])+['run','-c',str(cfg)],cwd=root,env=env,stdout=log,stderr=log)
 for _ in range(400):
  if proc.poll() is not None:raise RuntimeError((root/'log').read_text())
  try:socket.create_connection(('127.0.0.1',port),1).close();return proc,log
  except OSError:time.sleep(.05)
 raise RuntimeError('startup failed')
def stop(proc,log):
 proc.terminate()
 try:proc.wait(timeout=5)
 except subprocess.TimeoutExpired:proc.kill();proc.wait()
 log.close()
def meta(f):
 b=f.read_bytes();n=int.from_bytes(b[:4],'big');return json.loads(b[4:4+n]) if n else {'final_url':''}
with tempfile.TemporaryDirectory(prefix='retroweb-lan-cache-') as tmp:
 root=pathlib.Path(tmp);fixture=Server(('127.0.0.1',0),Fixture);threading.Thread(target=fixture.serve_forever,daemon=True).start();port=free_port();fp=fixture.server_port
 proc,log=launch(old,root,port,fp)
 try:
  settings=json.loads(fetch(port,'/_api/status')[2])['settings'];settings['domain_rules']=[{'domain':'internal.example.test','mode':'raw','upstream_ip':f'127.0.0.1:{fp}','docker_site':None,'era':'1998','category':'Tests','title':'LAN'}]
  assert fetch(port,'/_api/settings','POST',json.dumps(settings).encode())[0]==200
  hosts=[f'http://127.0.0.1:{fp}/old',f'http://localhost:{fp}/old','http://internal.example.test/old']
  # A conventional-looking domain whose DNS answers with a LAN IP is also
  # a LAN destination. Skip only this external-DNS case if DNS is blocked.
  try:
   if socket.gethostbyname('127.0.0.1.nip.io')=='127.0.0.1': hosts.append(f'http://127.0.0.1.nip.io:{fp}/old')
  except OSError: pass
  public='http://public.example.test/old'
  redirect='http://public.example.test/redirect'
  for url in hosts+[public,redirect]:
   r=fetch(port,url);assert r[0]==200 and b'version 1' in r[2],(url,r)
  cache=root/'data/cache/raw-live';existing=list(cache.glob('*.cache'))
  if os.environ.get('SYNTHETIC_LEGACY_CACHE'):
   # An already-fixed executable no longer writes LAN cache entries. Synthesize
   # the same on-disk format and key variants so this regression remains runnable
   # without retaining a pre-fix binary. Check the key calculation against the
   # actual public entry before using it to create a redirect entry.
   def key(mode,url,backend,shared=False):
    h=hashlib.sha256()
    fields=['','','','',''] if shared else ['Retro test browser','','','identity','']
    for v in [mode,url,backend]+fields:
     v=v.encode();h.update(len(v).to_bytes(8,'big'));h.update(v)
    return h.hexdigest()
   assert any((cache/(key('live-raw',public,'',shared)+'.cache')).exists() for shared in (False,True)),'cache-key validation failed'
   body=b'fixture version 1'
   def seed(mode,url,backend,final):
    m=json.dumps({'content_type':'text/plain','headers':[],'final_url':final,'body_sha256':hashlib.sha256(body).hexdigest()},separators=(',',':')).encode()
    for shared in ((False,True) if mode=='live-raw' else (False,)):
     (cache/(key(mode,url,backend,shared)+'.cache')).write_bytes(len(m).to_bytes(4,'big')+m+body)
   for url in hosts:
    for mode in ('live-raw','domain-raw'):
     for backend in ('',f'127.0.0.1:{fp}'):seed(mode,url,backend,url)
   seed('live-raw',redirect,'',f'http://127.0.0.1:{fp}/redirect-target')
   existing=list(cache.glob('*.cache'))
  assert len(existing)>=4,(len(existing),[meta(f) for f in existing])
  assert any(meta(f)['final_url'].startswith('http://127.0.0.1:') and meta(f)['final_url'].endswith('/redirect-target') for f in existing),'old redirected LAN cache missing'
  stop(proc,log);proc,log=launch(new,root,port,fp);state['v']=2
  for url in hosts:
   r=fetch(port,url);assert r[0]==200 and b'version 2' in r[2] and r[1].get('x-retroweb-source')!='raw-live-cache',(url,r)
  # New local URLs must not add cache files; public URLs continue to cache.
  before={p.name for p in cache.glob('*.cache')}
  for url in hosts:
   r=fetch(port,url.replace('/old','/fresh'));assert r[0]==200,(url,r)
  assert {p.name for p in cache.glob('*.cache')}==before,'LAN responses were stored'
  r=fetch(port,public);assert b'version 2' in r[2]
  r=fetch(port,redirect);assert r[0]==200 and b'version 2' in r[2] and r[1].get('x-retroweb-source')!='raw-live-cache',r
  state['failed']=True
  r=fetch(port,redirect);assert r[0] in (502,503) and r[1].get('x-retroweb-source')!='raw-live-cache',r
  for url in hosts:
   r=fetch(port,url);assert r[0] in (502,503) and r[1].get('x-retroweb-source')!='raw-live-cache',(url,r)
  r=fetch(port,public);assert r[0]==200 and r[1].get('x-retroweb-source')=='raw-live-cache' and b'version 2' in r[2],r
  print('PASS: existing LAN cache not served, new LAN content not stored, backend override/local names/IP literals; public cache retained')
 finally:
  stop(proc,log);fixture.shutdown();fixture.server_close()
