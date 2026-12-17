#!/usr/bin/env python3
"""Local Chromium CDP frame and mouse smoke; args: RetroWeb APE, Chromium executable."""
import http.client,http.server,threading,time,socket,tempfile,pathlib,os,subprocess,urllib.parse,json,sys,signal
bin=str(pathlib.Path(sys.argv[1]).resolve());browser=str(pathlib.Path(sys.argv[2]).resolve())
class S(http.server.ThreadingHTTPServer):daemon_threads=True
hits=[]
class H(http.server.BaseHTTPRequestHandler):
 def log_message(self,*a):pass
 def do_GET(self):
  hits.append(self.path)
  body=b'''<!doctype html><title>Ready</title><body style="margin:0"><button style="width:200px;height:100px" onclick="fetch('/clicked')">Click me</button><br><input id="copy" value="RetroWeb copy sample" onfocus="this.select()" style="width:220px;height:40px"></body>''';self.send_response(200);self.send_header('Content-Length',str(len(body)));self.send_header('Content-Type','text/html');self.end_headers();self.wfile.write(body)
def req(port,path):
 c=http.client.HTTPConnection('127.0.0.1',port,timeout=30);c.request('GET',path,headers={'Connection':'close'});r=c.getresponse();b=r.read();h=dict((k.lower(),v) for k,v in r.getheaders());c.close();return r.status,h,b
with tempfile.TemporaryDirectory(prefix='rw-bv-backend-') as t:
 root=pathlib.Path(t);srv=S(('127.0.0.1',0),H);threading.Thread(target=srv.serve_forever,daemon=True).start()
 with socket.socket() as s:s.bind(('127.0.0.1',0));port=s.getsockname()[1]
 cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{port}"\ndata_dir="{root}/data"\nmail_enabled=false\nbrowservice_enabled=true\nrss_feeds=[]\n'); log=(root/'log').open('w+');env=dict(os.environ,NO_COLOR='1',RETROWEB_BROWSER_BIN=browser,RUST_LOG='info')
 proc=subprocess.Popen(['/bin/sh',bin,'run','-c',str(cfg)],cwd=root,stdout=log,stderr=log,env=env,start_new_session=True)
 try:
  for _ in range(500):
   if proc.poll() is not None:raise RuntimeError((root/'log').read_text())
   try:socket.create_connection(('127.0.0.1',port),1).close();break
   except OSError:time.sleep(.05)
  u=urllib.parse.quote(f'http://127.0.0.1:{srv.server_port}/',safe='');common=f'u={u}&wid=wtest&w=640&h=480'
  status,h,b=req(port,'http://viewport.test:88/__bv__/frame.jpg?'+common+'&poll=0&s=s1');print('FRAME',status,h.get('content-type'),len(b),flush=True);assert status==200 and b.startswith(b'\xff\xd8'),(status,b[:400],(root/'log').read_text())
  def act(q):
   status,h,b=req(port,'http://viewport.test:88/__bv__/act?'+common+'&'+q);assert status==200,(status,b);return json.loads(b)
  for _ in range(40):
   result=act('op=poll')
   if result.get('title')=='Ready':break
   time.sleep(.1)
  print('INITIAL TITLE',result,flush=True);assert result.get('title')=='Ready',(result,(root/'log').read_text())
  act('op=mousedown&x=30&y=30&b=0&btns=1&cc=1&m=0');act('op=mouseup&x=30&y=30&b=0&btns=0&cc=1&m=0')
  for _ in range(40):
   if '/clicked' in hits:break
   time.sleep(.1)
  print('LOCAL PAGE HIT PATHS',hits,flush=True);assert '/clicked' in hits,(hits,(root/'log').read_text())
  act('op=click&x=30&y=120&b=0&btns=1&cc=1&m=0')
  result=act('op=copy');assert result.get('clip')=='RetroWeb copy sample',result
  result=act('op=cut');assert result.get('clip')=='RetroWeb copy sample',result
  result=act('op=copy');assert result.get('clip') is None,result
  print('PASS: real local Chromium CDP frame, click input, copy/cut, and polling')

 finally:
  # RetroWeb launches a browser child; terminate this test's own process group,
  # not any other browser that the operator happens to be running.
  try:os.killpg(proc.pid,signal.SIGTERM)
  except ProcessLookupError:pass
  try:proc.wait(timeout=10)
  except subprocess.TimeoutExpired:
   try:os.killpg(proc.pid,signal.SIGKILL)
   except ProcessLookupError:pass
   proc.wait()
  log.close();srv.shutdown();srv.server_close()
