#!/usr/bin/env python3
"""Wayback exclusions must fall through, while real captures are preserved."""
import hashlib,http.client,http.server,json,os,pathlib,socket,subprocess,sys,tempfile,threading,time,urllib.parse
binary=str(pathlib.Path(sys.argv[1]).resolve());seen=[];proto=[]
MESSAGE=b'This URL has been excluded from the Wayback Machine.'
# Like the real Wayback response, the message may occur well after a large banner.
EXCLUSION=b'<!DOCTYPE html><html><head><title>Wayback Machine</title></head><body>'+b'x'*155000+b'<div id="error"><div class="error-text">'+MESSAGE+b'</div></div></body></html>'
class Server(http.server.ThreadingHTTPServer):daemon_threads=True
class Archive(http.server.BaseHTTPRequestHandler):
 def log_message(self,*a):pass
 def do_GET(self):
  assert self.path.startswith('/web/'),self.path
  url=self.path.split('/',3)[3];host=urllib.parse.urlsplit(url).hostname;seen.append(host)
  code=200;ctype='text/html';payload=EXCLUSION
  if host in ('excluded403.test','cached.test','year.test'):code=403
  elif host=='realfixture.test':
   fixture=pathlib.Path('/home/user/.cache/wb-body.html');payload=fixture.read_bytes() if fixture.exists() else EXCLUSION;code=403
  elif host=='plain.test':ctype='text/plain';payload=b'Sorry. '+MESSAGE
  elif host=='variant.test':payload=b'<html><title> Wayback   Machine </title><div class = \"error-text\"> This URL has been excluded\nfrom the Wayback Machine. </div></html>'
  elif host=='cached-live.test':code=200;payload=b'REAL FIXED CAPTURE'
  elif host in ('article.test','article403.test'):
   if host=='article403.test':code=403
   payload=b'<html><title>Article on archival</title><p>The error says: '+MESSAGE+b'</p></html>'
  elif host=='ordinary403.test':code=403;payload=b'<html>Original site says access denied.</html>'
  elif host=='binary.test':ctype='application/octet-stream';payload=b'\x00\xff'+MESSAGE+b'\x00'
  elif host=='textarticle.test':ctype='text/plain';payload=b'Analysis: '+MESSAGE+b' This is a quote.'
  self.send_response(code);self.send_header('Content-Type',ctype);self.send_header('Content-Length',str(len(payload)));self.end_headers();self.wfile.write(payload)
class Proto(http.server.BaseHTTPRequestHandler):
 def log_message(self,*a):pass
 def do_GET(self):
  proto.append(self.path);data=b'PROTO FALLBACK';self.send_response(200);self.send_header('Content-Type','text/plain');self.send_header('Content-Length',str(len(data)));self.end_headers();self.wfile.write(data)
def req(port,url,method='GET',data=None):
 c=http.client.HTTPConnection('127.0.0.1',port,timeout=20);c.request(method,url,body=data,headers={'Connection':'close','User-Agent':'wayback-exclusion-test','Content-Type':'application/json'});r=c.getresponse();body=r.read();out=r.status,dict((k.lower(),v) for k,v in r.getheaders()),body;c.close();return out
def write_cache(root,host,path,body,ctype='text/html',status=200,version=2):
 target=f'http://{host}{path}';folder=root/'cache'/'wayback'/'1998'/host;folder.mkdir(parents=True,exist_ok=True);key=hashlib.sha256(target.encode()).hexdigest()
 bodyfile=folder/(key+'.body');metafile=folder/(key+'.meta.json');bodyfile.write_bytes(body);metafile.write_text(json.dumps({'original_url':target,'routing_version':version,'host':host,'requested_era':'1998','snapshot_ts':'19980101000000','status':status,'content_type':ctype,'redirect_location':None,'cached_unix':1}));return bodyfile,metafile
with tempfile.TemporaryDirectory(prefix='retroweb-wb-excluded-') as tmp:
 root=pathlib.Path(tmp);data=root/'data';cache_body,cache_meta=write_cache(data,'cached.test','/bad',EXCLUSION);old_body=cache_body.read_bytes();old_meta=cache_meta.read_bytes()
 replaced_body,_=write_cache(data,'cached-live.test','/bad',EXCLUSION)
 cached_binary=b'\x00\xff'+MESSAGE+b'\x00';write_cache(data,'binarycache.test','/x',cached_binary,'application/octet-stream')
 archive=Server(('127.0.0.1',0),Archive);pw=Server(('127.0.0.1',0),Proto)
 for s in (archive,pw):threading.Thread(target=s.serve_forever,daemon=True).start()
 with socket.socket() as s:s.bind(('127.0.0.1',0));port=s.getsockname()[1]
 cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{port}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\nmodem_profile="unlimited"\ndefault_era="1998"\nauto_era=false\npipeline_order=["archive_org","real_protoweb"]\nprotoweb_proxy="127.0.0.1:{pw.server_port}"\n')
 log=(root/'log').open('w+');env=dict(os.environ,NO_COLOR='1',RETROWEB_TEST_WAYBACK_ORIGIN=f'http://127.0.0.1:{archive.server_port}')
 proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(cfg)],cwd=root,stdout=log,stderr=log,env=env)
 try:
  for _ in range(500):
   if proc.poll() is not None:raise RuntimeError((root/'log').read_text())
   try:
    with socket.create_connection(('127.0.0.1',port),1):break
   except OSError:time.sleep(.05)
  else:raise AssertionError('startup timeout')
  for host in ('excluded403.test','excluded200.test','plain.test','variant.test','realfixture.test'):
   st,h,b=req(port,f'http://{host}/');assert st==200 and b==b'PROTO FALLBACK' and h['x-retroweb-source']=='real-protoweb',(host,st,h,b[:200])
  for host in ('excluded403.test','excluded200.test','plain.test','variant.test','realfixture.test'):
   d=data/'cache'/'wayback'/'1998'/host;assert not d.exists() or not any(d.iterdir()),list(d.iterdir())
  st,h,b=req(port,'http://cached.test/bad');assert st==200 and b==b'PROTO FALLBACK',(st,h,b[:200]);assert cache_body.read_bytes()==old_body and cache_meta.read_bytes()==old_meta
  st,h,b=req(port,'http://cached-live.test/bad');assert st==200 and b==b'REAL FIXED CAPTURE' and replaced_body.read_bytes()==b'REAL FIXED CAPTURE',(st,h,b[:200])
  st,h,b=req(port,'http://article.test/');assert st==200 and MESSAGE in b and h['x-retroweb-source'].startswith('wayback-'),(st,h,b[:200])
  st,h,b=req(port,'http://article403.test/');assert st==403 and MESSAGE in b and h['x-retroweb-source'].startswith('wayback-'),(st,h,b[:200])
  st,h,b=req(port,'http://textarticle.test/');assert st==200 and b.startswith(b'Analysis:') and h['x-retroweb-source'].startswith('wayback-'),(st,h,b)
  st,h,b=req(port,'http://ordinary403.test/');assert st==403 and b==b'<html>Original site says access denied.</html>',(st,h,b)
  st,h,b=req(port,'http://binary.test/');assert st==200 and b==cached_binary,(st,h,b)
  st,h,b=req(port,'http://binarycache.test/x');assert st==200 and b==cached_binary and h['x-retroweb-source'].startswith('wayback-cache'),(st,h,b)
  # Explicit year ports remain archive-only: do not unexpectedly switch to live/protoweb.
  before=len(proto);st,h,b=req(port,'http://year.test:1998/path');assert st==404 and len(proto)==before,(st,h,b)
  # Request in portal context must also continue to the next pipeline stage.
  st,h,b=req(port,'/_proxy/http://excluded403.test/portal');assert st==200 and b==b'PROTO FALLBACK',(st,h,b[:200])
  # Old cached errors must never be promoted to the user's editable site.
  st,h,b=req(port,'/_api/wayback/fork','POST',json.dumps({'domain':'cached.test'}));assert st==200 and json.loads(b)['files']==[],(st,h,b)
  st,h,b=req(port,'/_api/wayback/import','POST',json.dumps({'domain':'excluded200.test','era':'1998','max_pages':1}));assert st==200 and json.loads(b)['saved']==[],(st,h,b)
  logs=(root/'log').read_text();assert 'Wayback reports the requested URL is excluded' in logs and 'ignoring cached Wayback exclusion response' in logs,logs
  print('PASS: 403/200 Wayback exclusions and stale errors fall through; article quotes, ordinary 403, binary, portal, cache and year port preserved')
 finally:
  proc.terminate()
  try:proc.wait(timeout=5)
  except subprocess.TimeoutExpired:proc.kill();proc.wait()
  log.close()
  for s in (archive,pw):s.shutdown();s.server_close()
