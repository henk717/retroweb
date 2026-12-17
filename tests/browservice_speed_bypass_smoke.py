#!/usr/bin/env python3
"""Exercise HTTP speed emulation for :88 and ordinary pages.

Args: RetroWeb executable. Requires Python 3. All test endpoints are local.
"""
import http.client,http.server,os,pathlib,signal,socket,subprocess,sys,tempfile,threading,time
binary=str(pathlib.Path(sys.argv[1]).resolve())
viewport_port=int(sys.argv[2]) if len(sys.argv)>2 else 88
class Server(http.server.ThreadingHTTPServer): daemon_threads=True
class Proto(http.server.BaseHTTPRequestHandler):
 def log_message(self,*args):pass
 def do_GET(self):
  data=b'ordinary shaped traffic '+b'x'*2500
  self.send_response(200);self.send_header('Content-Type','text/plain');self.send_header('Content-Length',str(len(data)));self.end_headers();self.wfile.write(data)
def request(port,path,cookie=None,timeout=8,method="GET",referer=None):
 c=http.client.HTTPConnection('127.0.0.1',port,timeout=timeout);headers={'Connection':'close','User-Agent':'Mozilla/4.0 (compatible; MSIE 5.01; Windows NT 5.0)'}
 if cookie:headers['Cookie']=cookie
 if referer:headers['Referer']=referer
 start=time.monotonic();c.request(method,path,headers=headers);r=c.getresponse();body=r.read();elapsed=time.monotonic()-start;status=r.status;hdr={k.lower():v for k,v in r.getheaders()};c.close();return elapsed,status,hdr,body
with tempfile.TemporaryDirectory(prefix='rw-bv-speed-') as tmp:
 root=pathlib.Path(tmp);fixture=Server(('127.0.0.1',0),Proto);threading.Thread(target=fixture.serve_forever,daemon=True).start()
 with socket.socket() as s:s.bind(('127.0.0.1',0));port=s.getsockname()[1]
 cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{port}"\ndata_dir="{root}/data"\nmail_enabled=false\nbrowservice_enabled=true\nbrowservice_port={viewport_port}\nrss_feeds=[]\nmodem_profile="bell_9600"\npipeline_order=["real_protoweb"]\nprotoweb_proxy="127.0.0.1:{fixture.server_port}"\n')
 log=(root/'log').open('w+');runner=[binary] if pathlib.Path(binary).read_bytes()[:4]==b'\x7fELF' else ['/bin/sh',binary]
 p=subprocess.Popen(runner+['run','-c',str(cfg)],cwd=root,stdout=log,stderr=log,start_new_session=True,env=dict(os.environ,NO_COLOR='1',RETROWEB_BROWSER_BIN='/bin/true'))
 try:
  for _ in range(500):
   if p.poll() is not None:raise RuntimeError((root/'log').read_text())
   try:socket.create_connection(('127.0.0.1',port),1).close();break
   except OSError:time.sleep(.05)
  else:raise RuntimeError('startup timeout')
  for path,cookie in [(f'http://example.test:{viewport_port}/',None),(f'/_proxy/http://example.test:{viewport_port}/','rw_modem=bell_9600'),(f'/_proxy/https://example.test:{viewport_port}/','rw_modem=bell_9600')]:
   elapsed,status,h,body=request(port,path,cookie,timeout=5)
   assert status==200 and h.get('x-retroweb-mode')=='browservice' and len(body)>10000,(elapsed,status,h,body[:100])
   assert elapsed<2,(path,elapsed)
   print(f'PASS: viewport {path} {len(body)} bytes in {elapsed:.3f}s with HTTP emulation at 9600')
  elapsed,status,h,body=request(port,'/recovered',method='POST',referer=f'http://127.0.0.1:{port}/_proxy/http://example.test:{viewport_port}/')
  assert status==200 and h.get('x-retroweb-mode')=='browservice' and len(body)>10000 and elapsed<2,(status,elapsed,h)
  print(f'PASS: recovered portal POST bypasses emulation in {elapsed:.3f}s')
  for path,cookie in [('http://plain.test/example',None),('/_proxy/http://plain.test/example','rw_modem=bell_9600')]:
   elapsed,status,h,body=request(port,path,cookie);assert status==200 and len(body)>2000,(status,h,body[:100]);assert elapsed>1.2,(path,elapsed)
   print(f'PASS: ordinary page {path} remains paced: {len(body)} bytes in {elapsed:.3f}s')
 finally:
  try:os.killpg(p.pid,signal.SIGTERM)
  except ProcessLookupError:pass
  try:p.wait(timeout=10)
  except subprocess.TimeoutExpired:os.killpg(p.pid,signal.SIGKILL);p.wait()
  fixture.shutdown();fixture.server_close();log.close()
