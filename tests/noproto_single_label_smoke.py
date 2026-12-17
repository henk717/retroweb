#!/usr/bin/env python3
"""Single-label entries must not bypass all sites under a TLD."""
import gzip,http.client,http.server,os,pathlib,socket,subprocess,sys,tempfile,threading,time
binary=str(pathlib.Path(sys.argv[1]).resolve())
class Server(http.server.ThreadingHTTPServer):daemon_threads=True
class Proto(http.server.BaseHTTPRequestHandler):
 def log_message(self,*a):pass
 def do_GET(self):self.send_response(200);self.send_header('Cache-Control','no-store');self.send_header('Content-Length','5');self.end_headers();self.wfile.write(b'PROTO')
class Archive(http.server.BaseHTTPRequestHandler):
 def log_message(self,*a):pass
 def do_GET(self):self.send_response(200);self.send_header('Content-Type','text/plain');self.send_header('Content-Length','7');self.end_headers();self.wfile.write(b'ARCHIVE')
def req(port,host,path='/'):
 c=http.client.HTTPConnection('127.0.0.1',port,timeout=30);c.request('GET','http://'+host+path,headers={'Connection':'close','User-Agent':'single-label-test'});r=c.getresponse();body=r.read();c.close();return body
with tempfile.TemporaryDirectory(prefix='retroweb-noproto-label-') as tmp:
 root=pathlib.Path(tmp);data=root/'data';data.mkdir();plain=data/'noproto.txt';gz=data/'noproto.txt.gz'
 gz.write_bytes(gzip.compress('com\nCOM. # duplicate\nnet\norg\nlisted.com\nlisted.co.uk\nbücher.example\nBÜCHER.example.\n例子.example\ninvalid_ü.example\n'.encode('utf-8')))
 plain.write_text('edu\n# ignored comment\nsecond.example\n')
 pw=Server(('127.0.0.1',0),Proto);wb=Server(('127.0.0.1',0),Archive)
 for s in (pw,wb):threading.Thread(target=s.serve_forever,daemon=True).start()
 with socket.socket() as s:s.bind(('127.0.0.1',0));port=s.getsockname()[1]
 cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{port}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\nmodem_profile="unlimited"\npipeline_order=["real_protoweb","archive_org"]\nprotoweb_proxy="127.0.0.1:{pw.server_port}"\n')
 log=(root/'log').open('w+');env=dict(os.environ,NO_COLOR='1',RETROWEB_TEST_WAYBACK_ORIGIN=f'http://127.0.0.1:{wb.server_port}')
 proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(cfg)],cwd=root,stdout=log,stderr=log,env=env)
 try:
  for _ in range(500):
   if proc.poll() is not None:raise RuntimeError((root/'log').read_text())
   try:
    with socket.create_connection(('127.0.0.1',port),1):break
   except OSError:time.sleep(.05)
  else:raise AssertionError('startup timeout')
  assert req(port,'inode.com')==b'PROTO'
  for host in ('another.com','other.net','other.org','other.edu','other.co.uk','notlisted.com'):
   assert req(port,host)==b'PROTO',host
  for host in ('listed.com','sub.listed.com','listed.co.uk','www.listed.co.uk','second.example','xn--bcher-kva.example','sub.xn--bcher-kva.example','xn--fsqu00a.example'):
   assert req(port,host)==b'ARCHIVE',host
  logs=(root/'log').read_text();assert 'loaded 5 unique valid domain entries' in logs and 'ignored 5 single-label entries' in logs,logs
  assert 'host=sub.listed.com matched=listed.com' in logs,logs
  assert 'host=listed.com matched=listed.com' in logs,logs
  assert 'host=inode.com matched=' not in logs,logs
  assert 'host=sub.xn--bcher-kva.example matched=xn--bcher-kva.example' in logs,logs
  # Intentionally dotted suffixes remain valid; no Public Suffix List is used.
  with plain.open('a') as f:f.write('co.uk\n')
  assert req(port,'other.co.uk','/changed')==b'PROTO'  # changes require restart
  assert req(port,'inode.com','/unchanged')==b'PROTO'
  proc.terminate();proc.wait(timeout=5)
  proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(cfg)],cwd=root,stdout=log,stderr=log,env=env)
  for _ in range(500):
   if proc.poll() is not None:raise RuntimeError((root/'log').read_text())
   try:
    with socket.create_connection(('127.0.0.1',port),1):break
   except OSError:time.sleep(.05)
  else:raise AssertionError('restart timeout')
  assert req(port,'other.co.uk','/after-restart')==b'ARCHIVE'
  print('PASS: plain/gzip ignore dotless TLDs; inode.com reaches ProtoWeb; IDNs/Punycode, genuine domains and dotted suffix rules still match; logs count')
 finally:
  proc.terminate()
  try:proc.wait(timeout=5)
  except subprocess.TimeoutExpired:proc.kill();proc.wait()
  log.close()
  for s in (pw,wb):s.shutdown();s.server_close()
