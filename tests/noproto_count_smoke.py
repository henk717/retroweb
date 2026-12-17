#!/usr/bin/env python3
"""Check optional-list startup and change counts without disclosing domains."""
import gzip,http.client,http.server,os,pathlib,socket,subprocess,sys,tempfile,threading,time
binary=str(pathlib.Path(sys.argv[1]).resolve())
class Server(http.server.ThreadingHTTPServer):daemon_threads=True
class Handler(http.server.BaseHTTPRequestHandler):
 def log_message(self,*a):pass
 def do_GET(self):self.send_response(200);self.send_header('Content-Length','2');self.end_headers();self.wfile.write(b'OK')
def wait(f,timeout=20):
 end=time.monotonic()+timeout
 while time.monotonic()<end:
  try:
   x=f()
   if x:return x
  except (OSError,http.client.HTTPException):pass
  time.sleep(.025)
 raise AssertionError('wait timeout')
def request(port,url):
 c=http.client.HTTPConnection('127.0.0.1',port,timeout=30);c.request('GET',url,headers={'Connection':'close','User-Agent':'count-test'});r=c.getresponse();data=r.read();c.close();return r.status,data
def ready(p):
 s=socket.create_connection(('127.0.0.1',p),1);s.close();return True
def lines(path):return [l for l in path.read_text().splitlines() if 'noproto: loaded ' in l]
def start(binary,cfg,root,p,env):
 log=(root/'log').open('a+');proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(cfg)],cwd=root,stdout=log,stderr=log,env=env)
 wait(lambda:ready(p) if proc.poll() is None else (_ for _ in ()).throw(RuntimeError((root/'log').read_text())))
 return proc,log
def stop(proc,log):
 proc.terminate()
 try:proc.wait(timeout=5)
 except subprocess.TimeoutExpired:proc.kill();proc.wait()
 log.close()
with tempfile.TemporaryDirectory(prefix='retroweb-noproto-count-') as tmp:
 root=pathlib.Path(tmp);data=root/'data';data.mkdir();plain=data/'noproto.txt';gz=data/'noproto.txt.gz'
 server=Server(('127.0.0.1',0),Handler);threading.Thread(target=server.serve_forever,daemon=True).start()
 with socket.socket() as s:s.bind(('127.0.0.1',0));p=s.getsockname()[1]
 cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{p}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\nmodem_profile="unlimited"\npipeline_order=["real_protoweb"]\nprotoweb_proxy="127.0.0.1:{server.server_port}"\n')
 env=dict(os.environ,NO_COLOR='1',RUST_LOG='info');proc,log=start(binary,cfg,root,p,env)
 try:
  time.sleep(.4);assert not lines(root/'log')
  assert request(p,'http://no-list.test/')[1]==b'OK';assert not lines(root/'log')
  # A file created after startup is not loaded until restart.
  plain.write_text('Alpha.test\nalpha.test. # duplicate\nSECOND.TEST\n*.bad.test\n# comment\n')
  request(p,'http://fresh.test/one');assert not lines(root/'log')
  stop(proc,log);proc,log=start(binary,cfg,root,p,env)
  wait(lambda:len(lines(root/'log'))==1)
  assert 'loaded 2 unique valid domain entries' in lines(root/'log')[-1],lines(root/'log')
  # Changes do not produce new counts while running.
  with plain.open('a') as f:f.write('third.test\n')
  gz.write_bytes(gzip.compress(b'alpha.test\nfourth.test\n'))
  request(p,'http://fresh.test/two');assert len(lines(root/'log'))==1
  stop(proc,log);proc,log=start(binary,cfg,root,p,env)
  wait(lambda:len(lines(root/'log'))==2)
  assert 'loaded 4 unique valid domain entries' in lines(root/'log')[-1]
  stop(proc,log);plain.write_bytes(b'# only comments\n');gz.unlink();proc,log=start(binary,cfg,root,p,env)
  wait(lambda:len(lines(root/'log'))==3)
  assert 'loaded 0 unique valid domain entries' in lines(root/'log')[-1]
  print('PASS: absent list silent and immutable, initial background count, deduplicated union, empty file and changed counts after restart')
 finally:stop(proc,log);server.shutdown();server.server_close()
