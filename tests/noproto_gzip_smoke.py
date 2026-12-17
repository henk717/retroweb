#!/usr/bin/env python3
"""Exercise plain and gzip domain indexes using only local mock upstreams."""
import concurrent.futures,gzip,http.client,http.server,os,pathlib,socket,subprocess,sys,tempfile,threading,time
binary=str(pathlib.Path(sys.argv[1]).resolve())
class Server(http.server.ThreadingHTTPServer):daemon_threads=True
class Proto(http.server.BaseHTTPRequestHandler):
 def log_message(self,*a):pass
 def do_GET(self):
  self.send_response(200);self.send_header('Cache-Control','no-store');self.send_header('Content-Length','5');self.end_headers();self.wfile.write(b'PROTO')
class Archive(http.server.BaseHTTPRequestHandler):
 def log_message(self,*a):pass
 def do_GET(self):
  self.send_response(200);self.send_header('Content-Type','text/plain');self.send_header('Content-Length','7');self.end_headers();self.wfile.write(b'ARCHIVE')
def request(p,url):
 t=time.monotonic();c=http.client.HTTPConnection('127.0.0.1',p,timeout=45);c.request('GET',url,headers={'Connection':'close','User-Agent':'gzip-test'});r=c.getresponse();body=r.read();status=r.status;c.close();return status,body,time.monotonic()-t
def check(p,host,body,path='/page'):
 r=request(p,'http://'+host+path);assert r[1]==body,(host,r)
with tempfile.TemporaryDirectory(prefix='retroweb-noproto-gz-') as tmp:
 root=pathlib.Path(tmp);data=root/'data';data.mkdir();plain=data/'noproto.txt';gz=data/'noproto.txt.gz'
 pw=Server(('127.0.0.1',0),Proto);wb=Server(('127.0.0.1',0),Archive)
 for s in (pw,wb):threading.Thread(target=s.serve_forever,daemon=True).start()
 with socket.socket() as s:s.bind(('127.0.0.1',0));port=s.getsockname()[1]
 cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{port}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\nmodem_profile="unlimited"\npipeline_order=["real_protoweb","archive_org"]\nprotoweb_proxy="127.0.0.1:{pw.server_port}"\n')
 log=(root/'log').open('w+');env=dict(os.environ,NO_COLOR='1',RUST_LOG='info,retroweb::noproto_index=debug',RETROWEB_TEST_WAYBACK_ORIGIN=f'http://127.0.0.1:{wb.server_port}')
 def start():
  proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(cfg)],cwd=root,stdout=log,stderr=log,env=env)
  for _ in range(500):
   if proc.poll() is not None:raise RuntimeError((root/'log').read_text())
   try:request(port,'/_api/status');return proc
   except OSError:time.sleep(.05)
  raise AssertionError('startup timeout')
 def stop(proc):
  proc.terminate()
  try:proc.wait(timeout=5)
  except subprocess.TimeoutExpired:proc.kill();proc.wait()
 # Multiple gzip members, text encodings, large comments and label boundaries.
 gz.write_bytes(gzip.compress(b' # comment\r\n ExAmPle.Test. # compressed\r\nhttp://bad.test/\r\n')+gzip.compress(b'second.test\nlongcomment.test #'+b'x'*100000+b'\n'))
 plain.write_text('plain.test\n')
 proc=start()
 try:
  check(port,'example.test',b'ARCHIVE');check(port,'sub.Example.test',b'ARCHIVE');check(port,'second.test',b'ARCHIVE');check(port,'longcomment.test',b'ARCHIVE');check(port,'notexample.test',b'PROTO');check(port,'bad.test',b'PROTO');check(port,'plain.test',b'ARCHIVE')
  # Replacing the file does not affect the existing immutable snapshot.
  gz.write_bytes(gzip.compress(b'replacement.test\n'));plain.unlink()
  check(port,'replacement.test',b'PROTO');check(port,'example.test',b'ARCHIVE');check(port,'plain.test',b'ARCHIVE')
  stop(proc);proc=start()
  check(port,'replacement.test',b'ARCHIVE');check(port,'example.test',b'PROTO');check(port,'plain.test',b'PROTO')
  # A corrupt file fails closed for the entire run, even after repair.
  for broken in [b'not a gzip',gzip.compress(b'failure.test\n')[:-4],gzip.compress(b'failure.test\n')[:-8]+b'\x00'*8]:
   stop(proc);gz.write_bytes(broken);proc=start();check(port,'anything.test',b'ARCHIVE')
   assert 'bypassing ProtoWeb until fixed and restarted' in (root/'log').read_text()
   gz.write_bytes(gzip.compress(b'restored.test\n'));check(port,'anything.test',b'ARCHIVE')
  stop(proc);proc=start();check(port,'restored.test',b'ARCHIVE');check(port,'anything.test',b'PROTO')
  stop(proc)
  # Streaming: expanded size > 52 MiB, without writing a large plain file.
  with gzip.open(gz,'wb',compresslevel=6) as z:
   for start_i in range(0,2000000,10000):z.write(''.join(f'domain{i:07d}.example.test\n' for i in range(start_i,start_i+10000)).encode())
  compressed=gz.stat().st_size;assert compressed<10*1024*1024,compressed
  before=(root/'log').read_text().count('loaded domain bypass index')
  proc=start()
  with concurrent.futures.ThreadPoolExecutor(max_workers=9) as pool:
   tasks=[pool.submit(request,port,f'http://not-listed.test/p{i}') for i in range(8)]
   status=pool.submit(request,port,'/_api/status');results=[r.result() for r in tasks];status=status.result()
  assert status[0]==200 and all(r[1]==b'PROTO' for r in results),(status,results)
  check(port,'sub.domain1999999.example.test',b'ARCHIVE');check(port,'notdomain1999999.example.test',b'PROTO')
  assert (root/'log').read_text().count('loaded domain bypass index')==before+1
  gz.unlink();check(port,'domain1999999.example.test',b'ARCHIVE')
  stop(proc);proc=start();check(port,'domain1999999.example.test',b'PROTO')
  print(f'PASS: gzip/concat, plain union, snapshots and restart, CRC/truncation fail-safe and restart recovery, 2M domains ({compressed/1024/1024:.1f} MiB compressed), single-flight')
 finally:
  stop(proc);log.close()
  for server in (pw,wb):server.shutdown();server.server_close()
