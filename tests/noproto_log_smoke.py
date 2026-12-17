#!/usr/bin/env python3
"""At most one normal bypass log per hostname/run, including concurrent traffic."""
import concurrent.futures, hashlib, http.client, json, os, pathlib, socket, subprocess, sys, tempfile, time
from urllib.parse import urlsplit
binary=str(pathlib.Path(sys.argv[1]).resolve())
def cache(root,url):
 host=urlsplit(url).hostname;folder=root/'cache/wayback/2004'/host;folder.mkdir(parents=True,exist_ok=True);key=hashlib.sha256(url.encode()).hexdigest()
 meta={'original_url':url,'routing_version':2,'host':host,'requested_era':'2004','snapshot_ts':'20040101000000','status':200,'content_type':'text/plain','redirect_location':None,'content_disposition':None,'cached_unix':1}
 (folder/(key+'.meta.json')).write_text(json.dumps(meta));(folder/(key+'.body')).write_bytes(b'OK')
def get(port,host):
 c=http.client.HTTPConnection('127.0.0.1',port,timeout=20);c.request('GET',f'http://{host}/page',headers={'User-Agent':'log-test','Connection':'close'});r=c.getresponse();b=r.read();status=r.status;c.close();assert (status,b)==(200,b'OK'),(status,b)
with tempfile.TemporaryDirectory(prefix='rw-noproto-log-') as tmp:
 root=pathlib.Path(tmp);data=root/'data';data.mkdir();(data/'noproto.txt').write_text('listed.test\n')
 for host in ('listed.test','sub.listed.test'):cache(data,'http://'+host+'/page')
 with socket.socket() as s:s.bind(('127.0.0.1',0));p=s.getsockname()[1]
 cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{p}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\nmodem_profile="unlimited"\ndefault_era="2004"\nauto_era=false\npipeline_order=["real_protoweb","archive_org"]\n')
 log=(root/'log').open('w+');env=dict(os.environ,NO_COLOR='1',RUST_LOG='info')
 def start():
  proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(cfg)],cwd=root,stdout=log,stderr=log,env=env)
  for _ in range(500):
   if proc.poll() is not None:raise RuntimeError((root/'log').read_text())
   try:socket.create_connection(('127.0.0.1',p),1).close();return proc
   except OSError:time.sleep(.05)
  raise RuntimeError('startup timeout')
 def stop(proc):
  proc.terminate()
  try:proc.wait(timeout=5)
  except subprocess.TimeoutExpired:proc.kill();proc.wait()
 def info_lines():return [s for s in (root/'log').read_text().splitlines() if ' INFO ' in s and 'noproto: bypassing ProtoWeb for matched domain' in s]
 proc=start()
 try:
  with concurrent.futures.ThreadPoolExecutor(max_workers=16) as ex:list(ex.map(lambda _:get(p,'listed.test'),range(80)))
  for _ in range(5):get(p,'sub.listed.test')
  lines=info_lines();assert len(lines)==2,lines
  assert sum('host=listed.test matched=listed.test' in l for l in lines)==1,lines
  assert sum('host=sub.listed.test matched=listed.test' in l for l in lines)==1,lines
  stop(proc);proc=start();get(p,'listed.test');lines=info_lines();assert len(lines)==3,lines
  print('PASS: one INFO match per normalized requested host per run, concurrent requests, subdomain separately, restart logs again')
 finally:stop(proc);log.close()
