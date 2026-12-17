#!/usr/bin/env python3
"""Real served Win3.11 shell through Chromium and a local backend fixture.

Args: RetroWeb APE, Chromium executable. Requires Python 3 and Playwright for
Node on NODE_PATH. This exercises integration, not the historical IE engine.
"""
import http.client, http.server, os, pathlib, signal, socket, subprocess, sys, tempfile, threading, time, urllib.parse
binary=str(pathlib.Path(sys.argv[1]).resolve()); browser=str(pathlib.Path(sys.argv[2]).resolve())
class Server(http.server.ThreadingHTTPServer): daemon_threads=True
hits=[]
class Fixture(http.server.BaseHTTPRequestHandler):
 def log_message(self,*args): pass
 def do_GET(self):
  hits.append(self.path)
  body=b'''<!doctype html><title>Ready</title><body style="margin:0"><button style="width:200px;height:100px" onclick="fetch('/clicked')">Click</button><br><input value="" oninput="fetch('/typed?value='+encodeURIComponent(this.value))" style="width:220px;height:40px"></body>'''
  self.send_response(200);self.send_header('Content-Type','text/html');self.send_header('Content-Length',str(len(body)));self.end_headers();self.wfile.write(body)
def proxy_get(port,path,ua=None):
 c=http.client.HTTPConnection('127.0.0.1',port,timeout=30);h={'Connection':'close'}
 if ua: h['User-Agent']=ua
 c.request('GET',path,headers=h);r=c.getresponse();body=r.read();headers=dict((k.lower(),v) for k,v in r.getheaders());status=r.status;c.close();return status,headers,body
with tempfile.TemporaryDirectory(prefix='rw-win311-integration-') as tmp:
 root=pathlib.Path(tmp); fixture=Server(('127.0.0.1',0),Fixture);threading.Thread(target=fixture.serve_forever,daemon=True).start()
 with socket.socket() as s:s.bind(('127.0.0.1',0));port=s.getsockname()[1]
 cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{port}"\ndata_dir="{root}/data"\nmail_enabled=false\nbrowservice_enabled=true\nrss_feeds=[]\n');log=(root/'log').open('w+')
 proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(cfg)],cwd=root,stdout=log,stderr=log,start_new_session=True,env=dict(os.environ,NO_COLOR='1',RETROWEB_BROWSER_BIN=browser))
 class Bridge(http.server.BaseHTTPRequestHandler):
  def log_message(self,*args):pass
  def do_GET(self):
   if self.path=='/__fixture_hits':
    body='\n'.join(hits).encode();self.send_response(200);self.send_header('Content-Length',str(len(body)));self.end_headers();self.wfile.write(body);return
   if self.path=='/':
    status,headers,body=proxy_get(port,'http://example.test:88/','Mozilla/4.0 (compatible; MSIE 5.0; Windows 3.1)')
    if os.environ.get('BV_SHELL_CAPTURE'): body=pathlib.Path(os.environ['BV_SHELL_CAPTURE']).read_bytes()
    assert b'Windows 3.11 IE 5.0 client' in body
    body=body.replace(b'http://example.test:88/__bv__',b'/__bv__')
   else:
    p=urllib.parse.urlsplit(self.path);q=urllib.parse.parse_qsl(p.query,keep_blank_values=True)
    q=[(k,('http://127.0.0.1:%d/'%fixture.server_port) if k=='u' else v) for k,v in q]
    try:status,headers,body=proxy_get(port,'http://example.test:88'+p.path+'?'+urllib.parse.urlencode(q))
    except (OSError,http.client.HTTPException):return
   self.send_response(status)
   self.send_header('Content-Type',headers.get('content-type','text/plain'))
   self.send_header('Cache-Control','no-store');self.send_header('Content-Length',str(len(body)));self.end_headers()
   try:self.wfile.write(body)
   except (ConnectionError,BrokenPipeError):pass
 bridge=Server(('127.0.0.1',0),Bridge);threading.Thread(target=bridge.serve_forever,daemon=True).start()
 try:
  for _ in range(500):
   if proc.poll() is not None:raise RuntimeError((root/'log').read_text())
   try:socket.create_connection(('127.0.0.1',port),1).close();break
   except OSError:time.sleep(.05)
  else:raise RuntimeError('RetroWeb startup timeout')
  subprocess.run(['node',str(pathlib.Path(__file__).with_name('browservice_win311_browser_test.js')),f'http://127.0.0.1:{bridge.server_port}/',browser],check=True,timeout=90)
 finally:
  try:os.killpg(proc.pid,signal.SIGTERM)
  except ProcessLookupError:pass
  try:proc.wait(timeout=10)
  except subprocess.TimeoutExpired:os.killpg(proc.pid,signal.SIGKILL);proc.wait()
  bridge.shutdown();fixture.shutdown();bridge.server_close();fixture.server_close();log.close()
