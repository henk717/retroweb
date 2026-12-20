#!/usr/bin/env python3
"""Offline end-to-end ProtoWeb misses and Wayback redirects through the release APE."""
import concurrent.futures, hashlib, http.client, http.server, json, os, pathlib, socket, socketserver, subprocess, sys, tempfile, threading, time, urllib.parse
binary=str(pathlib.Path(sys.argv[1]).resolve()); restricted="--restricted" in sys.argv[2:]; records=[]; archive=[]; lock=threading.Lock()
class Server(socketserver.ThreadingTCPServer):allow_reuse_address=True;daemon_threads=True
class Proto(http.server.BaseHTTPRequestHandler):
 def log_message(self,*a):pass
 def do_GET(self):
  url=urllib.parse.urlsplit(self.path);host=url.hostname;path=url.path or '/'
  with lock:records.append((host,path,self.headers.get('User-Agent','')))
  if host in ('available.test','timeout.test') and path=='/good':status=200;body=b'PROTO-AVAILABLE';ctype='text/plain'
  elif host=='available.test':status=404;body=b'<title>Protoweb - Page Not Found</title>';ctype='text/html'
  elif host=='timeout.test':status=503;body=b'transient service failure';ctype='text/plain'
  elif host=='www.amd.test':status=200;body=b'WRONG-PROTOWEB';ctype='text/plain'
  else:
   if host=='many.test':time.sleep(.2)
   status=503;body=b'<html><title>Protoweb - Host Not Found</title>The host you have tried to access does not exist on Protoweb</html>';ctype='text/html'
  self.send_response(status);self.send_header('Content-Type',ctype);self.send_header('Content-Length',len(body));self.end_headers();self.wfile.write(body)
 def do_POST(self):
  with lock:records.append(('POST',self.path,''))
  body=b'no post replay';self.send_response(503);self.send_header('Content-Length',str(len(body)));self.end_headers();self.wfile.write(body)
class Archive(http.server.BaseHTTPRequestHandler):
 def log_message(self,*a):pass
 def do_GET(self):
  with lock:archive.append(self.path)
  prefix='/web/';assert self.path.startswith(prefix),self.path
  timestamp,target=self.path[len(prefix):].split('/',1);u=urllib.parse.urlsplit(target);host=u.hostname;path=u.path or '/'
  base='http://127.0.0.1:'+str(self.server.server_address[1]);captured=timestamp.startswith('19980102030405')
  status=200;extra=[]
  if host=='amd.test':status=302;body=b'';extra=[('Location',base+'/web/19980102030405id_/http://www.amd.test/')]
  elif host=='same.test' and not captured:status=302;body=b'';extra=[('Location','/web/19980102030405id_/http://same.test'+path)]
  elif host=='redir.test' and not captured:status=302;body=b'';extra=[('Location',base+'/web/19980102030405id_/http://redir.test'+path)]
  elif host=='redir.test' and captured and path=='/dir/page':status=301;body=b'';extra=[('Location','../next')]
  elif host=='external.test':status=302;body=b'';extra=[('Location','https://live-target.test/start')]
  elif host=='offline.test':status=503;body=b'unavailable'
  else:body=('ARCHIVE:'+host+path).encode()
  self.send_response(status);self.send_header('Content-Type','text/plain');self.send_header('Content-Length',str(len(body)))
  for k,v in extra:self.send_header(k,v)
  self.end_headers();self.wfile.write(body)
def port():
 with socket.socket() as s:s.bind(('127.0.0.1',0));return s.getsockname()[1]
def request(port,path,ua='Browser A',method='GET',body=None):
 c=http.client.HTTPConnection('127.0.0.1',port,timeout=35);c.request(method,path,body=body,headers={'User-Agent':ua,'Connection':'close'});r=c.getresponse();b=r.read();h={k.lower():v for k,v in r.getheaders()};c.close();return r.status,h,b
def count(host):
 with lock:return sum(r[0]==host for r in records)
with tempfile.TemporaryDirectory(prefix='retroweb-archive-test-') as tmp:
 root=pathlib.Path(tmp);data=root/'data';pw=Server(('127.0.0.1',0),Proto);wb=Server(('127.0.0.1',0),Archive)
 for s in (pw,wb):threading.Thread(target=s.serve_forever,daemon=True).start()
 # A legacy cache previously stored the target page under the wrong host.
 d=data/'cache'/'wayback'/'1998'/'amd.test';d.mkdir(parents=True);key=hashlib.sha256(b'http://amd.test/').hexdigest()
 # An empty proxy list intentionally blocks arbitrary Internet access, but
 # the trusted archive upstreams must continue to be reached directly.
 if restricted:(data/'proxylist.txt').write_text('# no working SOCKS endpoints\n')
 (d/(key+'.body')).write_bytes(b'LEGACY-WRONG-BASE');(d/(key+'.meta.json')).write_text(json.dumps({'original_url':'http://amd.test/','host':'amd.test','requested_era':'1998','snapshot_ts':'1998','status':200,'content_type':'text/html','redirect_location':None,'cached_unix':1}))
 p=port();cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{p}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\nmodem_profile="unlimited"\ndefault_era="1998"\nauto_era=false\npipeline_order=["real_protoweb","archive_org"]\nprotoweb_proxy="127.0.0.1:{pw.server_address[1]}"\n')
 log=(root/'log').open('w+');env=dict(os.environ,NO_COLOR='1',RETROWEB_TEST_WAYBACK_ORIGIN='http://127.0.0.1:'+str(wb.server_address[1]));proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(cfg)],cwd=root,stdout=log,stderr=subprocess.STDOUT,env=env)
 try:
  for _ in range(500):
   if proc.poll() is not None:raise RuntimeError((root/'log').read_text())
   try:s=socket.create_connection(('127.0.0.1',p),timeout=1);s.close();break
   except OSError:time.sleep(.05)
  else:raise RuntimeError('not ready')
  # Concurrent images should wait for one discovery, then skip ProtoWeb.
  with concurrent.futures.ThreadPoolExecutor(max_workers=8) as ex:r=list(ex.map(lambda i:request(p,f'http://many.test/image{i}.gif'),range(8)))
  assert all(status==200 and b.startswith(b'ARCHIVE:many.test') for status,_,b in r),r
  assert count('many.test')==1,records
  assert request(p,'http://many.test/another')[2]==b'ARCHIVE:many.test/another' and count('many.test')==1
  # Other browsers use independent negative-cache entries; other hosts unaffected.
  assert request(p,'http://many.test/different',ua='Browser B')[0]==200 and count('many.test')==2
  assert request(p,'http://available.test/missing')[2]==b'ARCHIVE:available.test/missing'
  assert request(p,'http://available.test/good')[2]==b'PROTO-AVAILABLE' and count('available.test')==2
  assert request(p,'http://timeout.test/fail')[2]==b'ARCHIVE:timeout.test/fail'
  assert request(p,'http://timeout.test/good')[2]==b'PROTO-AVAILABLE' and count('timeout.test')==2
  # Historic capture selection changes host: client must receive redirect and
  # the new host must go to Wayback, never the unrelated live/ProtoWeb page.
  st,h,b=request(p,'http://amd.test/');assert st==302 and h['location']=='http://www.amd.test/',(st,h,b)
  st,h,b=request(p,h['location']);assert st==200 and b==b'ARCHIVE:www.amd.test/',(st,h,b)
  assert count('www.amd.test')==0,records
  assert request(p,'http://www.amd.test/images/a.gif')[2]==b'ARCHIVE:www.amd.test/images/a.gif' and count('www.amd.test')==0
  # A separate browser is not pinned to this redirect destination.
  assert request(p,'http://www.amd.test/other',ua='Browser B')[2]==b'WRONG-PROTOWEB'
  st,h,b=request(p,'http://same.test/page');assert st==200 and b==b'ARCHIVE:same.test/page',(st,h,b)
  st,h,b=request(p,'http://redir.test/dir/page');assert st==301 and h['location']=='http://redir.test/next',(st,h,b)
  st,h,b=request(p,'/_proxy/http://redir.test/dir/page',ua='Portal');assert st==301 and h['location']=='/_proxy/http://redir.test/next',(st,h,b)
  st,h,b=request(p,'http://redir.test:1998/dir/page');assert st==301 and h['location']=='http://redir.test:1998/next',(st,h,b)
  st,h,b=request(p,'http://external.test/start');assert st==302 and h['location']=='http://live-target.test/start',(st,h,b)
  # No state-changing POST is replayed to Wayback.
  before=len(archive); prior=count('many.test');st,_,_=request(p,'http://many.test/post',method='POST',body=b'x=1');assert st==405 and len(archive)==before and count('many.test')==prior and not any(r[0]=='POST' and 'many.test' in r[1] for r in records),(st,records)
  if restricted:print('PASS: trusted archives remain directly reachable with an empty SOCKS pool')
  print('PASS: session-scoped missing hosts, single-flight, safe page failures, Wayback selection/redirects, year/portal, legacy cache, POST safety')
 finally:
  proc.terminate()
  try:proc.wait(timeout=5)
  except subprocess.TimeoutExpired:proc.kill();proc.wait()
  log.close()
  for s in (pw,wb):s.shutdown();s.server_close()
