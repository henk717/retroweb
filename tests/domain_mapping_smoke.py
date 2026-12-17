#!/usr/bin/env python3
"""Real HTTP proxy regression tests for mapped domains; no external network."""
import gzip,http.client,http.server,json,os,pathlib,socket,subprocess,sys,tempfile,threading,time
binary=str(pathlib.Path(sys.argv[1]).resolve())
class Server(http.server.ThreadingHTTPServer):daemon_threads=True
class Handler(http.server.BaseHTTPRequestHandler):
 protocol_version='HTTP/1.1'
 def log_message(self,*a):pass
 def handle_req(self):
  data=self.rfile.read(int(self.headers.get('Content-Length','0')))
  self.server.last={'method':self.command,'host':self.headers.get('Host'),'path':self.path,'cookie':self.headers.get('Cookie'),'origin':self.headers.get('Origin'),'referer':self.headers.get('Referer'),'body':data.decode(),'encoding':self.headers.get('Accept-Encoding'),'range':self.headers.get('Range')}
  code=200;headers=[];ct='text/html; charset=windows-1252'
  if self.path.startswith('/echo'):ct='application/json';body=json.dumps(self.server.last).encode()
  elif self.path.startswith('/redirect'):
   code=302;ct='text/plain';body=b'';headers=[('Location','https://sub.xf1re.com/welcome?q=5'),('Set-Cookie','auth=42; Domain=.xf1re.com; Path=/; HttpOnly'),('Set-Cookie','other=x; Path=/')]
  elif self.path.startswith('/relative'):code=302;body=b'';headers=[('Location','/welcome')]
  elif self.path.startswith('/gzip'):
   body=gzip.compress(b'<a href="http://xf1re.com/gzip">hello</a>');headers=[('Content-Encoding','gzip')]
  elif self.path.startswith('/binary'):
   ct='application/octet-stream';body=b'\0\xffhttp://xf1re.com/payload\x00';headers=[('Content-Disposition','attachment; filename="test.bin"')]
  elif self.path.startswith('/evil'):
   body=b'<a href="https://xf1re.com.evil.test/">no</a> <a href="https://xf1re.com@evil.test/">no</a>'
  else:
   body=b'<html>\x80<a href="https://xf1re.com/home">home</a> <a href="//www.xf1re.com:9090/foo">www</a> <img src="/img.png"><form action="http://xf1re.com/send"></form><script>var x="https:\\/\\/xf1re.com\\/a"</script></html>'
   headers=[('Content-Security-Policy','default-src https://xf1re.com'),('ETag','"target-etag"'),('Link','<https://xf1re.com/style>; rel=preload')]
  self.send_response(code);self.send_header('Content-Type',ct)
  for k,v in headers:self.send_header(k,v)
  self.send_header('Content-Length',str(len(body)));self.end_headers()
  if self.command!='HEAD':self.wfile.write(body)
 do_GET=do_POST=do_HEAD=handle_req

def port():
 with socket.socket() as s:s.bind(('127.0.0.1',0));return s.getsockname()[1]
def request(p,path,method='GET',body=None,headers=None):
 c=http.client.HTTPConnection('127.0.0.1',p,timeout=20);h={'User-Agent':'Map test','Connection':'close'};h.update(headers or {});c.request(method,path,body,h);r=c.getresponse();data=r.read();out=(r.status,r.getheaders(),data);c.close();return out
def values(h,k):return [v for n,v in h if n.lower()==k.lower()]
def start(binary,cfg,root,p):
 log=(root/'log').open('a+');proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(cfg)],cwd=root,stdout=log,stderr=log,env=dict(os.environ,NO_COLOR='1'))
 for _ in range(500):
  if proc.poll() is not None:raise RuntimeError((root/'log').read_text())
  try:request(p,'/_api/status');return proc,log
  except OSError:time.sleep(.05)
 raise AssertionError('startup timeout')
def stop(proc,log):
 proc.terminate()
 try:proc.wait(timeout=5)
 except subprocess.TimeoutExpired:proc.kill();proc.wait()
 log.close()
with tempfile.TemporaryDirectory(prefix='retroweb-domain-map-') as tmp:
 root=pathlib.Path(tmp);srv=Server(('127.0.0.1',0),Handler);threading.Thread(target=srv.serve_forever,daemon=True).start()
 p=port();cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{p}"\ndata_dir="{root}/data"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\nmodem_profile="unlimited"\n')
 proc,log=start(binary,cfg,root,p)
 try:
  settings=json.loads(request(p,'/_api/status')[2])['settings']
  r={'domain':'xfire.com','mode':'map','target_domain':'xf1re.com','upstream_ip':f'127.0.0.1:{srv.server_port}','era':'1998','category':'Tests','title':'Xfire'}
  settings['domain_rules']=[r]
  def save():return request(p,'/_api/settings','POST',json.dumps(settings).encode(),{'Content-Type':'application/json'})
  assert save()[0]==200
  s,h,b=request(p,'http://xfire.com/page');assert s==200,(s,b)
  assert b'\x80' in b and b'https://xfire.com/home' in b and b'//www.xfire.com:9090/foo' in b and b'https:\\/\\/xfire.com\\/a' in b,b
  assert srv.last['host']=='xf1re.com' and srv.last['encoding']=='identity',srv.last
  assert values(h,'content-security-policy')==['default-src https://xfire.com'] and not values(h,'etag') and b'http://xfire.com/send' in b,(h,b)
  assert values(h,'link')==['<https://xfire.com/style>; rel=preload']
  s,h,b=request(p,'http://www.xfire.com:19090/echo?q=1','POST',b'k=v',{'Cookie':'session=ok','Origin':'http://www.xfire.com:19090','Referer':'http://www.xfire.com:19090/form','Range':'bytes=1-4'})
  d=json.loads(b);assert s==200 and srv.last=={'method':'POST','host':'www.xf1re.com:19090','path':'/echo?q=1','cookie':'session=ok','origin':'http://www.xf1re.com:19090','referer':'http://www.xf1re.com:19090/form','body':'k=v','encoding':'identity','range':None},srv.last
  assert d['origin']=='http://www.xfire.com:19090' and d['referer']=='http://www.xfire.com:19090/form',d
  s,h,b=request(p,'http://xfire.com/redirect');assert s==302 and values(h,'location')==['https://sub.xfire.com/welcome?q=5'] and values(h,'set-cookie')==['auth=42; Domain=.xfire.com; Path=/; HttpOnly','other=x; Path=/'],(s,h,b)
  s,h,b=request(p,'http://xfire.com/relative');assert s==302 and values(h,'location')==['/welcome']
  s,h,b=request(p,'http://xfire.com/gzip');assert s==200 and b'http://xfire.com/gzip' in b and not values(h,'content-encoding'),(s,h,b)
  s,h,b=request(p,'http://xfire.com/binary');assert s==200 and b==b'\0\xffhttp://xf1re.com/payload\x00',(s,h,b)
  s,h,b=request(p,'http://xfire.com/evil');assert b'xf1re.com.evil.test' in b and b'xf1re.com@evil.test' in b,b
  s,h,b=request(p,'/_proxy/http://xfire.com/page',headers={'Cookie':'studio=secret','Authorization':'Basic secret','Referer':'http://studio.invalid/'});assert s==200 and b'/_proxy/http://xfire.com/home' in b and srv.last['host']=='xf1re.com' and srv.last['cookie'] is None and srv.last['referer'] is None,(s,b,srv.last)
  s,h,b=request(p,'/_proxy/http://xfire.com/redirect');assert s==302 and values(h,'location')==['/_proxy/https://sub.xfire.com/welcome?q=5'] and not values(h,'set-cookie'),(s,h,b)
  for bad in ['http://xf1re.com','xf1re.com:80','xf1re.com/path','xf1re.com@evil.com','127.0.0.1','127.1','2130706433','a..b']:
   r['target_domain']=bad;assert save()[0]==400,bad
  r['target_domain']=None;assert save()[0]==400
  r['target_domain']='xf1re.com';r['docker_site']='site';assert save()[0]==400
  r['docker_site']=None
  # DNS lookup instead of explicit backend: localhost maps to local server,
  # and the client URL's port remains the destination port.
  settings['domain_rules'].insert(0,{'domain':'local-map.test','mode':'map','target_domain':'localhost','upstream_ip':None,'era':'1998','category':'Tests','title':'Local'})
  assert save()[0]==200
  s,h,b=request(p,f'http://local-map.test:{srv.server_port}/echo');assert s==200 and json.loads(b)['host']==f'localhost:{srv.server_port}',(s,h,b)
  # Explicit mapping overrides a built-in Messenger endpoint.
  settings['domain_rules'].insert(0,{'domain':'nexus.passport.com','mode':'map','target_domain':'xf1re.com','upstream_ip':f'127.0.0.1:{srv.server_port}','era':'1998','category':'Tests','title':'Nexus'})
  assert save()[0]==200
  s,h,b=request(p,'http://nexus.passport.com/rdr/pprdr.asp');assert s==200 and srv.last['host']=='xf1re.com' and values(h,'x-retroweb-source')==['domain-map'],(s,h,b)
  # Separate block rule remains authoritative for a subdomain.
  settings['domain_rules'].insert(0,{'domain':'blocked.xfire.com','mode':'block','era':'1998','category':'Tests','title':'Blocked'})
  assert save()[0]==200
  assert request(p,'http://blocked.xfire.com/page')[0]==403
  print('PASS: mapping, subdomains, Host, request headers/body, redirects, cookies, gzip, encodings, binary, portal isolation, validation, DNS and block precedence')
 finally:stop(proc,log)
 proc,log=start(binary,cfg,root,p)
 try:
  settings=json.loads(request(p,'/_api/status')[2])['settings'];assert settings['domain_rules'][3]['target_domain']=='xf1re.com'
  s,h,b=request(p,'http://xfire.com/page');assert s==200 and srv.last['host']=='xf1re.com' and b'https://xfire.com/home' in b
  print('PASS: mapped domain persists and routes after restart')
 finally:stop(proc,log);srv.shutdown();srv.server_close()
