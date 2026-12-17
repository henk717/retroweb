#!/usr/bin/env python3
"""Ensure archived forms never leak into other sources, offline using local servers."""
import http.client, http.server, os, pathlib, socket, socketserver, ssl, subprocess, sys, tempfile, threading, time, urllib.parse
binary=str(pathlib.Path(sys.argv[1]).resolve()); seen=[];lock=threading.Lock()
class Server(socketserver.ThreadingTCPServer): allow_reuse_address=True;daemon_threads=True
class Proto(http.server.BaseHTTPRequestHandler):
 def log_message(self,*a): pass
 def do_GET(self):
  u=urllib.parse.urlsplit(self.path)
  with lock: seen.append(('proto','GET',u.hostname,u.path))
  if u.hostname=='missing.test': status=503;data=b'<title>Protoweb - Host Not Found</title>The host you have tried to access does not exist on Protoweb'
  elif u.path=='/archived': status=404;data=b'<title>Protoweb - Page Not Found</title>'
  else: status=200;data=b'<html>ProtoWeb form</html>'
  self.send_response(status);self.send_header('Content-Type','text/html');self.send_header('Content-Length',str(len(data)));self.end_headers();self.wfile.write(data)
 def do_POST(self):
  u=urllib.parse.urlsplit(self.path); body=self.rfile.read(int(self.headers.get('Content-Length','0')))
  with lock:seen.append(('proto','POST',u.hostname,u.path,body))
  data=b'PROTO POST:'+body;self.send_response(200);self.send_header('Content-Type','text/plain');self.send_header('Content-Length',str(len(data)));self.end_headers();self.wfile.write(data)
class Archive(http.server.BaseHTTPRequestHandler):
 def log_message(self,*a):pass
 def do_GET(self):
  with lock:seen.append(('archive','GET',self.path))
  data=b'<html><form method="post" action="/send">Archived form</form></html>';self.send_response(200);self.send_header('Content-Type','text/html');self.send_header('Content-Length',str(len(data)));self.end_headers();self.wfile.write(data)
 def do_POST(self):
  with lock:seen.append(('archive','POST',self.path))
  self.send_error(501)
def port():
 with socket.socket() as s:s.bind(('127.0.0.1',0));return s.getsockname()[1]
def request(port,target,method='GET',referer=None,ua='Browser A',body=None):
 c=http.client.HTTPConnection('127.0.0.1',port,timeout=20);h={'User-Agent':ua,'Connection':'close'}
 if referer is not None:h['Referer']=referer
 if method=='POST':h['Content-Type']='application/x-www-form-urlencoded'
 c.request(method,target,body=body,headers=h);r=c.getresponse();data=r.read();headers={k.lower():v for k,v in r.getheaders()};st=r.status;c.close();return st,headers,data
def tls_request(port,host,path,method='GET',referer=None,ua='Browser TLS',body=b''):
 sock=socket.create_connection(('127.0.0.1',port),timeout=10);sock.sendall(f'CONNECT {host}:443 HTTP/1.1\r\nHost: {host}:443\r\n\r\n'.encode())
 reply=b''
 while not reply.endswith(b'\r\n\r\n'):reply+=sock.recv(1)
 assert b' 200 ' in reply,reply
 tls=ssl._create_unverified_context().wrap_socket(sock,server_hostname=host)
 headers=f'{method} {path} HTTP/1.0\r\nHost: {host}\r\nUser-Agent: {ua}\r\nConnection: close\r\n'
 if referer:headers+=f'Referer: {referer}\r\n'
 if method=='POST':headers+=f'Content-Length: {len(body)}\r\n'
 tls.sendall((headers+'\r\n').encode()+body);raw=b''
 while True:
  chunk=tls.recv(65536)
  if not chunk:break
  raw+=chunk
 tls.close();return raw
def post_count():
 with lock:return sum(x[1]=='POST' for x in seen)
def expect_block(result):
 status,headers,body=result;assert status==405 and headers['x-retroweb-source']=='archive-post-unavailable' and b'cannot' in body.lower(),(status,headers,body)
with tempfile.TemporaryDirectory(prefix='retroweb-post-source-') as temp:
 root=pathlib.Path(temp); (root/'data').mkdir(); (root/'data/noproto.txt').write_text('bypass.test\n'); pw=Server(('127.0.0.1',0),Proto); wb=Server(('127.0.0.1',0),Archive)
 for server in (pw,wb):threading.Thread(target=server.serve_forever,daemon=True).start()
 p=port();cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{p}"\ndata_dir="{root}/data"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\nmodem_profile="unlimited"\nauto_era=false\npipeline_order=["real_protoweb","archive_org"]\nprotoweb_proxy="127.0.0.1:{pw.server_address[1]}"\n')
 log=(root/'log').open('w+');env=dict(os.environ,NO_COLOR='1',RETROWEB_TEST_WAYBACK_ORIGIN=f'http://127.0.0.1:{wb.server_address[1]}');proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(cfg)],cwd=root,stdout=log,stderr=subprocess.STDOUT,env=env)
 try:
  for _ in range(500):
   if proc.poll() is not None:raise RuntimeError((root/'log').read_text())
   try:socket.create_connection(('127.0.0.1',p),1).close();break
   except OSError:time.sleep(.05)
  else:raise RuntimeError('startup timeout')
  # A definitively missing host skips ProtoWeb for the whole session including POST.
  a=request(p,'http://missing.test/');assert a[1]['x-retroweb-source'].startswith('wayback-'),a
  before=len(seen);a=request(p,'http://missing.test/page');assert a[1]['x-retroweb-source'].startswith('wayback-') and not any(x[:3]==('proto','GET','missing.test') for x in seen[before:]),(a,seen)
  before=post_count();expect_block(request(p,'http://missing.test/send','POST',body=b'password=test'));assert post_count()==before
  # Same document referrer across hostnames must never send its POST to another service.
  expect_block(request(p,'http://different.test/send','POST',referer='http://missing.test/',body=b'hello=world'));assert post_count()==before
  # Another browser has separate session and can POST to ProtoWeb normally.
  a=request(p,'http://missing.test/send','POST',ua='Browser B',body=b'hello=world');assert a[0]==200 and a[2]==b'PROTO POST:hello=world',a
  # Page-specific attribution survives another ProtoWeb page on the same host.
  a=request(p,'http://mixed.test/archived');assert a[1]['x-retroweb-source'].startswith('wayback-'),a
  a=request(p,'http://mixed.test/live');assert a[1]['x-retroweb-source']=='real-protoweb',a
  before=post_count();expect_block(request(p,'http://mixed.test/send','POST',referer='http://mixed.test/archived',body=b'example'));assert post_count()==before
  a=request(p,'http://mixed.test/send','POST',referer='http://mixed.test/live',body=b'example');assert a[0]==200 and a[2]==b'PROTO POST:example',a
  # In the portal, root-relative POSTs must not become 302 GETs, and both
  # archived and actual ProtoWeb pages retain their own form behavior.
  portal='http://studio.invalid/_proxy/http://portal.test/archived'
  a=request(p,'/_proxy/http://portal.test/archived');assert a[1]['x-retroweb-source'].startswith('wayback-'),a
  before=post_count();expect_block(request(p,'/send','POST',referer=portal,body=b'portal'));assert post_count()==before
  a=request(p,'/_proxy/http://portal.test/live');assert a[1]['x-retroweb-source']=='real-protoweb',a
  a=request(p,'/send','POST',referer='http://studio.invalid/_proxy/http://portal.test/live',body=b'portal');assert a[0]==200 and a[2]==b'PROTO POST:portal',a
  # HTTPS-intercepted archived forms also preserve source affinity.
  raw=tls_request(p,'tlsmixed.test','/archived');assert b'X-RetroWeb-Source: wayback-' in raw,raw
  before=post_count();raw=tls_request(p,'tlsother.test','/send','POST',referer='https://tlsmixed.test/archived',body=b'tls');assert b' 405 ' in raw and b'X-RetroWeb-Source: archive-post-unavailable' in raw and post_count()==before,raw
  # Explicit year ports do not transform POST into a Wayback GET.
  before=len(seen);expect_block(request(p,'http://year.test:1998/send','POST',body=b'year'));assert len(seen)==before
  # Empty/omitted ProtoWeb stage: still never transform a POST into an archive GET.
  before=len(seen);expect_block(request(p,'http://bypass.test/send','POST',body=b'bypass'));assert len(seen)==before
  print('PASS: negative session cache for GET/POST, browser isolation, exact referring source across hosts and mixed tabs, portal and HTTPS POST, archive-year, noproto and no replay')
 finally:
  proc.terminate()
  try:proc.wait(5)
  except subprocess.TimeoutExpired:proc.kill();proc.wait()
  log.close()
  for server in (pw,wb):server.shutdown();server.server_close()
