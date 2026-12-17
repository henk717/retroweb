#!/usr/bin/env python3
"""Local/ProtoWeb FTP routing against a fake upstream. FTP transport has Rust unit tests.
Usage: python3 tests/ftp_gateway_smoke.py PATH_TO_RETROWEB
"""
import http.client, http.server, os, pathlib, socket, subprocess, sys, tempfile, threading, time
binary=str(pathlib.Path(sys.argv[1]).resolve()); seen=[]
class Server(http.server.ThreadingHTTPServer): daemon_threads=True
class Proto(http.server.BaseHTTPRequestHandler):
 def log_message(self,*a):pass
 def do_GET(self):
  seen.append((self.path,dict((k.lower(),v) for k,v in self.headers.items())))
  if '127.0.0.1' in self.path and self.path.endswith('/needs-auth'):
   status=401;body=b'Authentication required';content='text/plain'
  elif 'missing.test' in self.path or '127.0.0.1' in self.path:
   status=503; body=b'<title>Protoweb - Host Not Found</title>'; content='text/html'
  elif '/dir/' in self.path:
   status=200;body=b'<html><a href="ftp://restored.test/dir/file.txt">File</a><a href="other.txt">Other</a></html>';content='text/html'
  else:status=200;body=b'PROTOWEB FTP FILE\x00';content='application/octet-stream'
  self.send_response(status);self.send_header('Content-Type',content);self.send_header('Content-Length',str(len(body)));self.end_headers();self.wfile.write(body)
def port():
 with socket.socket() as s:s.bind(('127.0.0.1',0));return s.getsockname()[1]
def request(p,url,method='GET',headers=None):
 c=http.client.HTTPConnection('127.0.0.1',p,timeout=30);h={'Connection':'close'};h.update(headers or {});c.request(method,url,headers=h);r=c.getresponse();result=(r.status,dict((k.lower(),v) for k,v in r.getheaders()),r.read());c.close();return result
with tempfile.TemporaryDirectory(prefix='rw-ftp-') as tmp:
 root=pathlib.Path(tmp);data=root/'data';mirror=data/'ftp'/'local.test';mirror.mkdir(parents=True);(mirror/'local.txt').write_bytes(b'LOCAL FTP')
 (data/'noproto.txt').write_text('skip.test\n');proxy=Server(('127.0.0.1',0),Proto);threading.Thread(target=proxy.serve_forever,daemon=True).start();p=port()
 cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{p}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\nmodem_profile="unlimited"\npipeline_order=["real_protoweb"]\nprotoweb_proxy="127.0.0.1:{proxy.server_port}"\n')
 log=(root/'log').open('w+');runner=[binary] if pathlib.Path(binary).read_bytes()[:4]==b'\x7fELF' else ['/bin/sh',binary]
 proc=subprocess.Popen(runner+['run','-c',str(cfg)],cwd=root,stdout=log,stderr=log,env=dict(os.environ,NO_COLOR='1'))
 try:
  for _ in range(500):
   if proc.poll() is not None:raise RuntimeError((root/'log').read_text())
   try:socket.create_connection(('127.0.0.1',p),1).close();break
   except OSError:time.sleep(.05)
  else:raise RuntimeError('startup timed out')
  assert request(p,'ftp://local.test/local.txt')[2]==b'LOCAL FTP'
  assert request(p,'ftp://local.test/missing')[0]==404 and not seen,seen
  status,h,b=request(p,'ftp://restored.test/file.bin');assert status==200 and b==b'PROTOWEB FTP FILE\x00' and h.get('x-retroweb-source')=='ftp-protoweb',(status,h,b)
  status,h,b=request(p,'ftp://alice:secret@restored.test/file.bin',headers={'Authorization':'Basic Zm9vOmJhcg==','Cookie':'SECRET=1','Referer':'http://secret.test/'});assert status==200 and b.startswith(b'PROTOWEB'),(status,h,b)
  path,headers=seen[-1];assert 'alice' not in path and 'secret' not in path and not any(x in headers for x in ('authorization','cookie','referer')),(path,headers)
  status,h,b=request(p,'/_proxy/ftp://restored.test/dir/');assert status==200 and b'/_proxy/ftp://restored.test/dir/file.txt' in b,(status,h,b)
  status,h,b=request(p,'/_proxy/ftp://portaluser:portalpassword@restored.test/file.bin');assert status==200,(status,h,b)
  status,h,b=request(p,'/_api/status');assert status==200 and b'alice:secret@' not in b and b'portaluser:portalpassword@' not in b,(status,b[:500])
  before=len(seen);assert request(p,'ftp://restored.test:2121/a')[0]==501;assert request(p,'ftp://restored.test/a','POST')[0]==405;assert len(seen)==before
  status,h,b=request(p,'ftp://127.0.0.1/nope');assert status==502 and len(seen)==before+1,(status,h,b)
  before=len(seen);status,h,b=request(p,'ftp://user:pass@127.0.0.1/needs-auth');assert status==502 and len(seen)==before+1,(status,h,b)
  before=len(seen);status,h,b=request(p,'ftp://skip.test/nope');assert status==502 and len(seen)==before,(status,h,b)
  print('PASS: local FTP host priority, authoritative missing files, ProtoWeb routing, safe credentials, portal links, no-ProtoWeb list, live failure, port and method bounds')
 finally:
  proc.terminate()
  try:proc.wait(timeout=5)
  except subprocess.TimeoutExpired:proc.kill();proc.wait()
  proxy.shutdown();proxy.server_close();log.close()
