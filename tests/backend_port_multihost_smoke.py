#!/usr/bin/env python3
"""Exercise backend IP:port and Host routing against local reverse proxies."""
import http.client,http.server,json,os,pathlib,socket,ssl,subprocess,sys,tempfile,threading,time
binary=str(pathlib.Path(sys.argv[1]).resolve())
class Server(http.server.ThreadingHTTPServer):daemon_threads=True
class Handler(http.server.BaseHTTPRequestHandler):
 protocol_version='HTTP/1.1'
 def log_message(self,*a): pass
 def respond(self):
  length=int(self.headers.get('Content-Length','0'));data=self.rfile.read(length)
  payload=json.dumps({'backend':self.server.name,'host':self.headers.get('Host'),'path':self.path,'method':self.command,'cookie':self.headers.get('Cookie'),'body':data.decode()}).encode()
  self.send_response(503 if self.server.fail else 200);self.send_header('Content-Type','application/json');self.send_header('Content-Length',str(len(payload)));self.end_headers()
  if self.command!='HEAD': self.wfile.write(payload)
 do_GET=do_POST=do_HEAD=respond
class Server6(Server):address_family=socket.AF_INET6
def port():
 with socket.socket() as s:s.bind(('127.0.0.1',0));return s.getsockname()[1]
def request(p,path,method='GET',body=None,headers=None):
 c=http.client.HTTPConnection('127.0.0.1',p,timeout=30); h={'User-Agent':'Backend test','Connection':'close'};h.update(headers or {})
 c.request(method,path,body=body,headers=h);r=c.getresponse();b=r.read();result=(r.status,dict((k.lower(),v) for k,v in r.getheaders()),b);c.close();return result
def make_server(address,cls=Server):
 server=cls(address,Handler);server.name='A';server.fail=False;threading.Thread(target=server.serve_forever,daemon=True).start();return server
def rule(host,backend,mode='raw'):
 return {'domain':host,'mode':mode,'upstream_ip':backend,'era':'1998','category':'Tests','title':host}
with tempfile.TemporaryDirectory(prefix='retroweb-backend-port-') as tmp:
 root=pathlib.Path(tmp);a=make_server(('127.0.0.1',0));b=make_server(('127.0.0.1',0));b.name='B'; servers=[a,b]
 v6=None
 try:
  try: v6=make_server(('::1',0),Server6);v6.name='V6';servers.append(v6)
  except OSError: pass
  p=port();cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{p}"\ndata_dir="{root}/data"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\nmodem_profile="unlimited"\n')
  log=(root/'log').open('a+');proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(cfg)],cwd=root,stdout=log,stderr=subprocess.STDOUT,env=dict(os.environ,NO_COLOR='1'))
  try:
   for _ in range(500):
    if proc.poll() is not None:raise RuntimeError((root/'log').read_text())
    try:s=socket.create_connection(('127.0.0.1',p),1);s.close();break
    except OSError:time.sleep(.05)
   else: raise AssertionError('startup timeout')
   _,_,payload=request(p,'/_api/status');settings=json.loads(payload)['settings']
   settings['domain_rules']=[rule('alpha.example.test',f'127.0.0.1:{a.server_port}'),rule('beta.example.test',f'127.0.0.1:{a.server_port}'),rule('other.example.test',f'127.0.0.1:{b.server_port}'),rule('live.example.test',f'127.0.0.1:{a.server_port}','live')]
   if v6:settings['domain_rules'].append(rule('v6.example.test',f'[::1]:{v6.server_port}'))
   status,_,payload=request(p,'/_api/settings','POST',json.dumps(settings).encode(),{'Content-Type':'application/json'});assert status==200,(status,payload)
   _,_,payload=request(p,'/_api/status');settings=json.loads(payload)['settings'];assert settings['domain_rules'][0]['upstream_ip']==f'127.0.0.1:{a.server_port}'
   for host,backend in [('alpha.example.test','A'),('beta.example.test','A'),('sub.alpha.example.test','A'),('other.example.test','B'),('live.example.test','A')]:
    st,h,body=request(p,'http://'+host+'/endpoint');assert st==200,(host,st,h,body)
    data=json.loads(body);assert data['host']==host and data['backend']==backend,(host,data)
   # Backend port beats the client's explicit port, but the original authority
   # remains in Host, not the private backend port.
   st,h,body=request(p,'http://alpha.example.test:19090/explicit');assert st==200 and json.loads(body)['host']=='alpha.example.test:19090' and json.loads(body)['backend']=='A',(st,h,body)
   st,h,body=request(p,'http://alpha.example.test/submit','POST',b'x=5',{'Cookie':'session=ok'});d=json.loads(body);assert st==200 and d['method']=='POST' and d['body']=='x=5' and d['cookie']=='session=ok' and d['host']=='alpha.example.test',d
   st,h,body=request(p,'/_proxy/http://beta.example.test/portal');assert st==200 and json.loads(body)['host']=='beta.example.test',(st,h,body)
   if v6:
    st,h,body=request(p,'http://v6.example.test/');assert st==200 and json.loads(body)['backend']=='V6' and json.loads(body)['host']=='v6.example.test',(st,h,body)
   # The cache key must include the backend port, or a new backend could receive
   # an old backend's saved representation after it fails.
   settings['domain_rules'][0]['upstream_ip']=f'127.0.0.1:{b.server_port}';b.fail=True
   assert request(p,'/_api/settings','POST',json.dumps(settings).encode(),{'Content-Type':'application/json'})[0]==200
   st,h,body=request(p,'http://alpha.example.test/endpoint');assert st==503 and h.get('x-retroweb-source')=='domain-raw',(st,h,body)
   b.fail=False
   # Bad addresses must be rejected, not persisted or silently stripped.
   for value in ('127.0.0.1:0','127.0.0.1:65536','not-an-ip:8080','[::1]:bad'):
    settings['domain_rules'][0]['upstream_ip']=value
    assert request(p,'/_api/settings','POST',json.dumps(settings).encode(),{'Content-Type':'application/json'})[0]==400,value
   _,_,body=request(p,'/_api/status');assert json.loads(body)['settings']['domain_rules'][0]['upstream_ip']==f'127.0.0.1:{b.server_port}'
   print('PASS: per-domain IP:port, same-port virtual hosts, subdomains, client authority, POST/cookies, portal, IPv6' if v6 else 'PASS: per-domain IP:port, virtual hosts, subdomains, client authority, POST/cookies, portal (IPv6 unavailable)')
  finally:
   proc.terminate()
   try:proc.wait(timeout=5)
   except subprocess.TimeoutExpired:proc.kill();proc.wait()
   log.close()
  # Settings serialize as strings and survive restart.
  proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(cfg)],cwd=root,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,env=dict(os.environ,NO_COLOR='1'))
  try:
   for _ in range(500):
    try:st,_,body=request(p,'/_api/status');break
    except OSError:time.sleep(.05)
   else:raise AssertionError('restart timeout')
   assert json.loads(body)['settings']['domain_rules'][0]['upstream_ip']==f'127.0.0.1:{b.server_port}'
   assert json.loads(request(p,'http://alpha.example.test/persist')[2])['backend']=='B'
   print('PASS: backend port and virtual-host routing survive restart; cache isolated by port')
  finally:
   proc.terminate()
   try:proc.wait(timeout=5)
   except subprocess.TimeoutExpired:proc.kill();proc.wait()
 finally:
  for srv in servers:srv.shutdown();srv.server_close()
