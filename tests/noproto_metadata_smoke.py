#!/usr/bin/env python3
"""Simulate unstable change-time metadata while the domain bytes remain fixed (POSIX only)."""
import hashlib,http.client,json,os,pathlib,socket,subprocess,sys,tempfile,threading,time
if os.name != 'posix':
 print('SKIP: POSIX chmod/ctime simulation');sys.exit(0)
binary=str(pathlib.Path(sys.argv[1]).resolve()); expect_old='--expect-old-failure' in sys.argv; changing='--expect-changing-failure' in sys.argv
with tempfile.TemporaryDirectory(prefix='rw-noproto-metadata-') as tmp:
 root=pathlib.Path(tmp);data=root/'data';data.mkdir();file=data/'noproto.txt'
 with file.open('w',buffering=1024*1024) as f:
  for i in range(1500000):f.write(f'domain{i:07d}.example.test\n')
  f.write('listed.test\n')
 initial=file.stat();time.sleep(.01);os.chmod(file,0o600);assert file.stat().st_ctime_ns != initial.st_ctime_ns; initial=file.stat()
 url='http://listed.test/page';folder=data/'cache/wayback/2004/listed.test';folder.mkdir(parents=True);key=hashlib.sha256(url.encode()).hexdigest()
 meta={'original_url':url,'routing_version':2,'host':'listed.test','requested_era':'2004','snapshot_ts':'20040101000000','status':200,'content_type':'text/plain','redirect_location':None,'content_disposition':None,'cached_unix':1}
 (folder/(key+'.meta.json')).write_text(json.dumps(meta));(folder/(key+'.body')).write_bytes(b'OK')
 with socket.socket() as s:s.bind(('127.0.0.1',0));port=s.getsockname()[1]
 cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{port}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\nmodem_profile="unlimited"\ndefault_era="2004"\nauto_era=false\npipeline_order=["real_protoweb","archive_org"]\n')
 log=(root/'log').open('w+');stop=threading.Event()
 def toggle():
  while not stop.is_set():
   if changing:
    with file.open('a') as out:out.write('# changed during read\n')
   else:
    os.chmod(file,0o644);os.chmod(file,0o600)
   time.sleep(.001)
 thread=threading.Thread(target=toggle,daemon=True);thread.start()
 proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(cfg)],cwd=root,stdout=log,stderr=log,env=dict(os.environ,NO_COLOR='1',RUST_LOG='info'))
 try:
  for _ in range(500):
   if proc.poll() is not None:raise RuntimeError((root/'log').read_text())
   try:socket.create_connection(('127.0.0.1',port),1).close();break
   except OSError:time.sleep(.05)
  else:raise AssertionError('startup timeout')
  c=http.client.HTTPConnection('127.0.0.1',port,timeout=60);c.request('GET',url,headers={'Connection':'close'});r=c.getresponse();body=r.read();c.close();assert (r.status,body)==(200,b'OK')
  stop.set();thread.join();text=(root/'log').read_text();end=file.stat()
  if changing:
   assert end.st_size>initial.st_size and end.st_mtime_ns!=initial.st_mtime_ns
   assert 'bypass lists changed repeatedly while being read' in text,text
   assert 'plain before=Present(Stamp' in text and 'after=Present(Stamp' in text,text
   print('PASS: real modifications while loading fail closed with size/mtime diagnostics')
  else:
   assert end.st_size==initial.st_size and end.st_mtime_ns==initial.st_mtime_ns and end.st_ctime_ns!=initial.st_ctime_ns
  if expect_old:
   assert 'bypass lists changed repeatedly while being read' in text,text
   print('PASS: previous build falsely rejected unchanged file when only ctime changed')
  elif not changing:
   assert 'noproto: loaded 1500001 unique valid domain entries' in text,text
   assert 'bypass lists changed repeatedly while being read' not in text,text
   print('PASS: load and matching survive repeated ctime-only changes without relaxing content size/mtime checks')
 finally:
  stop.set();thread.join();proc.terminate()
  try:proc.wait(timeout=5)
  except subprocess.TimeoutExpired:proc.kill();proc.wait()
  log.close()
