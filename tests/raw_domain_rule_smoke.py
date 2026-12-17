#!/usr/bin/env python3
"""Real APE: direct-raw domain selection, sessions, headers and persistence.
Usage: python3 tests/raw_domain_rule_smoke.py PATH_TO_RETROWEB
All upstream traffic is local. No browser or external service is required.
"""
import gzip,http.client,http.server,json,os,pathlib,socket,subprocess,sys,tempfile,threading,time
binary=str(pathlib.Path(sys.argv[1]).resolve());seen=[]
COMP=gzip.compress(b'compressed vintage page',mtime=0)
class Upstream(http.server.BaseHTTPRequestHandler):
 protocol_version='HTTP/1.1'
 def log_message(self,*args):pass
 def serve(self):
  n=int(self.headers.get('Content-Length','0'));body=self.rfile.read(n)
  seen.append((self.command,self.path,dict((k.lower(),v) for k,v in self.headers.items()),body))
  if self.path.startswith('/redirect'):
   payload=b'redirect body';self.send_response(302);self.send_header('Location','/after');self.send_header('Set-Cookie','redirect=1; Path=/')
  elif self.path.startswith('/gzip'):
   payload=COMP;self.send_response(200);self.send_header('Content-Encoding','gzip')
  elif self.path.startswith('/submit'):
   payload=b'post:'+body;self.send_response(201);self.send_header('Set-Cookie','session=ok; Path=/');self.send_header('Set-Cookie','pref=yes; Path=/')
  elif self.path.startswith('/missing'):
   payload=b'not found';self.send_response(404)
  else:
   payload=b'<html><a href="/next">next</a>\x80</html>';self.send_response(200)
  self.send_header('Content-Type','text/html' if not self.path.startswith('/gzip') else 'application/octet-stream')
  self.send_header('Content-Length',str(len(payload)));self.send_header('X-Origin','real-site');self.end_headers()
  if self.command!='HEAD':self.wfile.write(payload)
 def do_GET(self):self.serve()
 def do_POST(self):self.serve()
 def do_HEAD(self):self.serve()
class Server(http.server.ThreadingHTTPServer):daemon_threads=True

def port():
 with socket.socket() as s:s.bind(('127.0.0.1',0));return s.getsockname()[1]
def request(p,path,method='GET',body=None,headers=None):
 c=http.client.HTTPConnection('127.0.0.1',p,timeout=20);h={'User-Agent':'Mozilla/4.0 (compatible; MSIE 6.0; Windows NT 5.1)','Connection':'close'};h.update(headers or {})
 c.request(method,path,body=body,headers=h);r=c.getresponse();data=r.read();st=r.status;hs=r.getheaders();c.close();return st,hs,data
def vals(h,k):return [v for x,v in h if x.lower()==k.lower()]
def launch(root,p):
 cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{p}"\ndata_dir="{root}/data"\nmail_enabled=false\nrss_feeds=[]\nmodem_profile="unlimited"\nbrowservice_enabled=true\npipeline_order=["browservice"]\n')
 log=(root/'log').open('a+');proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(cfg)],cwd=root,stdout=log,stderr=subprocess.STDOUT,env=dict(os.environ,NO_COLOR='1'))
 for _ in range(500):
  if proc.poll() is not None:raise RuntimeError((root/'log').read_text())
  try:s=socket.create_connection(('127.0.0.1',p),1);s.close();return proc,log
  except OSError:time.sleep(.05)
 raise RuntimeError('startup timeout')
def stop(proc,log):
 proc.terminate()
 try:proc.wait(timeout=5)
 except subprocess.TimeoutExpired:proc.kill();proc.wait()
 log.close()
with tempfile.TemporaryDirectory(prefix='retroweb-raw-domain-') as d:
 root=pathlib.Path(d);server=Server(('127.0.0.1',0),Upstream);threading.Thread(target=server.serve_forever,daemon=True).start();p=port();proc,log=launch(root,p)
 try:
  st,h,ui=request(p,'/');assert st==200 and b'value="raw"' in ui and b'no Browservice' in ui
  st,h,b=request(p,'/_api/status');settings=json.loads(b)['settings'];settings['domain_rules']=[{'domain':'raw.example.test','mode':'raw','upstream_ip':'127.0.0.1','docker_site':None,'era':'1998','category':'Tests','title':'Raw test'},{'domain':'localhost','mode':'raw','upstream_ip':None,'docker_site':None,'era':'1998','category':'Tests','title':'Raw direct'}]
  st,h,b=request(p,'/_api/settings','POST',json.dumps(settings).encode(),{'Content-Type':'application/json'});assert st==200,(st,b)
  st,h,b=request(p,'/_api/status');assert json.loads(b)['settings']['domain_rules'][0]['mode']=='raw'
  base=f'http://raw.example.test:{server.server_port}'
  st,h,b=request(p,base+'/page?one=2',headers={'Accept-Language':'nl-NL','Cookie':'SID=one','Proxy-Authorization':'Basic do-not-leak'})
  assert st==200 and vals(h,'x-retroweb-source')==['domain-raw'] and b.endswith(b'\x80</html>'),(st,h,b)
  method,path,headers,body=seen[-1];assert (method,path)==('GET','/page?one=2') and headers['host']==f'raw.example.test:{server.server_port}' and headers['cookie']=='SID=one' and headers['accept-language']=='nl-NL' and 'proxy-authorization' not in headers,(method,path,headers)
  st,h,b=request(p,base+'/submit','POST',b'form=a%2Bb',{'Content-Type':'application/x-www-form-urlencoded','Cookie':'SID=one'})
  assert st==201 and b==b'post:form=a%2Bb' and vals(h,'set-cookie')==['session=ok; Path=/','pref=yes; Path=/'] and seen[-1][0]=='POST' and seen[-1][3]==b'form=a%2Bb',(st,h,b,seen[-1])
  count=len(seen);st,h,b=request(p,base+'/redirect');assert st==302 and vals(h,'location')==['/after'] and vals(h,'set-cookie')==['redirect=1; Path=/'] and len(seen)==count+1,(st,h,b,seen[-1])
  st,h,b=request(p,base+'/page','HEAD');assert st==200 and not b and vals(h,'content-length')==[str(len(b'<html><a href="/next">next</a>\x80</html>'))] and seen[-1][0]=='HEAD',(st,h,b,seen[-1])
  st,h,b=request(p,base+'/gzip',headers={'Accept-Encoding':'gzip'});assert st==200 and b==COMP and vals(h,'content-encoding')==['gzip'] and gzip.decompress(b)==b'compressed vintage page',(st,h,b)
  st,h,b=request(p,base+'/missing');assert st==404 and b==b'not found' and vals(h,'x-retroweb-source')==['domain-raw'],(st,h,b)
  # Same rule matches subdomains and preserves their Host; no backend IP required for localhost.
  st,h,b=request(p,f'http://sub.raw.example.test:{server.server_port}/page');assert st==200 and seen[-1][2]['host']==f'sub.raw.example.test:{server.server_port}',(st,h,b,seen[-1])
  st,h,b=request(p,f'http://localhost:{server.server_port}/page');assert st==200 and vals(h,'x-retroweb-source')==['domain-raw'],(st,h,b)
  # Portal shares Studio origin: do not send Studio credentials or expose site cookies.
  st,h,b=request(p,'/_proxy/'+base+'/submit','POST',b'x=1',{'Cookie':'rw_era=auto; SID=private','Authorization':'Basic private','Referer':'http://studio/private','Content-Type':'application/x-www-form-urlencoded'})
  assert st==201 and not vals(h,'set-cookie') and all(k not in seen[-1][2] for k in ('cookie','authorization','referer')),(st,h,b,seen[-1])
  st,h,b=request(p,'/_proxy/'+base+'/page');assert st==200 and ('/_proxy/'+base+'/next').encode() in b,(st,h,b)
  st,h,b=request(p,'/_proxy/'+base+'/redirect');assert st==302 and vals(h,'location')==['/_proxy/'+base+'/after'],(st,h,b)
  print('PASS: raw rule UI, origin/port/UA, GET/HEAD/POST, cookies, redirects, status, gzip, backend IP, subdomains, portal isolation')
 finally:stop(proc,log)
 proc,log=launch(root,p)
 try:
  st,h,b=request(p,f'http://raw.example.test:{server.server_port}/page');assert st==200 and vals(h,'x-retroweb-source')==['domain-raw'],(st,h,b)
  st,h,b=request(p,'/_api/status');rules=json.loads(b)['settings']['domain_rules'];assert rules[0]['mode']=='raw',rules
  print('PASS: raw rule and backend persist across restart')
 finally:stop(proc,log);server.shutdown();server.server_close()
