#!/usr/bin/env python3
"""Real Navigator + ProtoWeb/cache/Wayback URL rewriting; offline fixture.
Usage: python3 tests/portal_resource_smoke.py PATH_TO_RETROWEB
Requires Playwright/Chromium from NODE_PATH and CHROME.
"""
import base64, http.client, http.server, os, pathlib, socket, subprocess, sys, tempfile, threading, time, urllib.parse
binary=str(pathlib.Path(sys.argv[1]).resolve())
png=base64.b64decode('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+a9bkAAAAASUVORK5CYII=')
html=b'''<!doctype html><html><head><base href="/assets/"><link rel="stylesheet" href="main.css"><style>#styled{background-image:url(bg.png);width:10px;height:10px}</style></head><body><img id="img" src="p.png" srcset="p.png 1x"><div id="styled"></div><script src="s.js"></script><a id="link" href="next">Next</a></body></html>'''
class S(http.server.ThreadingHTTPServer):daemon_threads=True
class Proto(http.server.BaseHTTPRequestHandler):
 def log_message(self,*a):pass
 def do_GET(self):
  u=urllib.parse.urlsplit(self.path); path=u.path
  if u.hostname=='archive.test': status=503; body=b'<title>Protoweb - Host Not Found</title>The host you have tried to access does not exist on ProtoWeb';mime='text/html'
  elif path=='/dir/page.html':status=200;body=html;mime='text/html; charset=windows-1252'
  elif path=='/assets/main.css':status=200;body=b'@import "more.css"; #styled {border-image: url(css.png) 1}';mime='text/css'
  elif path=='/assets/more.css':status=200;body=b'body { color: rgb(1,2,3) }';mime='text/css'
  elif path in ('/assets/p.png','/assets/bg.png','/assets/css.png'):status=200;body=png;mime='image/png'
  elif path=='/assets/s.js':status=200;body=b'document.body.dataset.scriptLoaded="yes"';mime='application/javascript'
  elif path=='/assets/next':status=200;body=b'<h1 id="destination">Next</h1>';mime='text/html'
  elif path=='/relative-redirect':status=302;body=b'';mime='text/html'
  elif path=='/attachment':status=200;body=b'<img src="/unchanged">';mime='text/html'
  else:status=404;body=b'missing';mime='text/plain'
  self.send_response(status);self.send_header('Content-Type',mime)
  if path=='/relative-redirect':self.send_header('Location','assets/next')
  if path=='/attachment':self.send_header('Content-Disposition','attachment; filename="test.html"')
  self.send_header('Content-Length',str(len(body)));self.end_headers();self.wfile.write(body)
class Archive(http.server.BaseHTTPRequestHandler):
 def log_message(self,*a):pass
 def do_GET(self):
  u=urllib.parse.urlsplit(self.path.split('id_/',1)[-1]);path=u.path
  body=html if path=='/dir/page.html' else (b'@import "more.css"; body{background:url(bg.png)}' if path=='/assets/main.css' else png)
  self.send_response(200);self.send_header('Content-Type','text/html' if path.endswith('html') else 'text/css' if path.endswith('css') else 'image/png');self.send_header('Content-Length',str(len(body)));self.end_headers();self.wfile.write(body)
def request(port,url):
 c=http.client.HTTPConnection('127.0.0.1',port,timeout=20);c.request('GET',url,headers={'User-Agent':'portal-regression','Connection':'close'});r=c.getresponse();v=(r.status,dict((k.lower(),v) for k,v in r.getheaders()),r.read());c.close();return v
with tempfile.TemporaryDirectory(prefix='portal-resource-') as t:
 root=pathlib.Path(t);pw=S(('127.0.0.1',0),Proto);wb=S(('127.0.0.1',0),Archive)
 for s in (pw,wb):threading.Thread(target=s.serve_forever,daemon=True).start()
 with socket.socket() as sock:sock.bind(('127.0.0.1',0));port=sock.getsockname()[1]
 cfg=root/'config';cfg.write_text(f'listen="127.0.0.1:{port}"\ndata_dir="{root}/data"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\nmodem_profile="unlimited"\nauto_era=false\npipeline_order=["real_protoweb","archive_org"]\nprotoweb_proxy="127.0.0.1:{pw.server_port}"\n')
 env=dict(os.environ, NO_COLOR='1', RETROWEB_TEST_WAYBACK_ORIGIN='http://127.0.0.1:'+str(wb.server_port))
 runner=[binary] if pathlib.Path(binary).read_bytes()[:4]==b'\x7fELF' else ['/bin/sh',binary]
 log=(root/'log').open('w+');proc=subprocess.Popen(runner+['run','-c',str(cfg)],cwd=root,stdout=log,stderr=log,env=env)
 try:
  for _ in range(300):
   if proc.poll() is not None:raise RuntimeError((root/'log').read_text())
   try:socket.create_connection(('127.0.0.1',port),1).close();break
   except OSError:time.sleep(.05)
  else:raise RuntimeError('startup timeout')
  r=request(port,'/_proxy/http://fixture.test/dir/page.html');assert r[0]==200 and r[1]['x-retroweb-source']=='real-protoweb' and b'/_proxy/http://fixture.test/assets/p.png' in r[2],r
  r=request(port,'http://fixture.test/dir/page.html');assert r[2]==html,r # forward proxy unchanged
  r=request(port,'/_proxy/http://fixture.test/relative-redirect');assert r[0]==302 and r[1]['location']=='/_proxy/http://fixture.test/assets/next',r
  r=request(port,'/_proxy/http://fixture.test/attachment');assert r[2]==b'<img src="/unchanged">',r
  for host in ('archive.test','archive.test:1998'):
   r=request(port,'/_proxy/http://'+host+'/dir/page.html');assert r[0]==200 and ('wayback' in r[1]['x-retroweb-source']) and ('/_proxy/http://'+host+'/assets/p.png').encode() in r[2],r
   r=request(port,'/_proxy/http://'+host+'/assets/main.css');assert ('/_proxy/http://'+host+'/assets/bg.png').encode() in r[2],r
  env.update(PORTAL='http://127.0.0.1:'+str(port));subprocess.run(['node',str(pathlib.Path(__file__).with_name('portal_resource_browser.js'))],env=env,check=True,timeout=60)
  pw.shutdown();pw.server_close()
  r=request(port,'/_proxy/http://fixture.test/dir/page.html');assert r[1]['x-retroweb-source']=='protoweb-cache' and b'/_proxy/http://fixture.test/assets/p.png' in r[2],r
  print('PASS: ProtoWeb live/cache, forward proxy, redirect, attachment, Wayback and year-port resources')
 finally:
  proc.terminate()
  try:proc.wait(timeout=5)
  except subprocess.TimeoutExpired:proc.kill();proc.wait()
  log.close();wb.shutdown();wb.server_close()
