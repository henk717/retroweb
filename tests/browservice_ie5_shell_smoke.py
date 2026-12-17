#!/usr/bin/env python3
"""Fetch actual generated :88 shell and exercise it with IE5-era APIs absent."""
import http.client,os,pathlib,socket,subprocess,sys,tempfile,time
binary=str(pathlib.Path(sys.argv[1]).resolve())
with tempfile.TemporaryDirectory(prefix='rw-bv-ie5-') as tmp:
 root=pathlib.Path(tmp)
 with socket.socket() as s:s.bind(('127.0.0.1',0));port=s.getsockname()[1]
 cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{port}"\ndata_dir="{root}/data"\nmail_enabled=false\nbrowservice_enabled=true\nrss_feeds=[]\n')
 log=(root/'log').open('w+');env=dict(os.environ,NO_COLOR='1',RETROWEB_BROWSER_BIN='/bin/true')
 proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(cfg)],cwd=root,stdout=log,stderr=log,env=env)
 try:
  for ua, modes in [
   ('Mozilla/4.0 (compatible; MSIE 5.01; Windows NT 5.0)',[[],['--modern']]),
   ('Mozilla/4.0 (compatible; MSIE 5.0; Windows 98)',[['--win98'],['--win98','--modern']]),
   ('Mozilla/4.0 (compatible; MSIE 5.0; Windows 3.1)',[['--win311']]),
   ('Mozilla/4.0 (compatible; MSIE 5.0; Windows 3.1; Win16)',[['--win311'],['--win311','--all-callable'],['--win311','--all-item'],['--win311','--all-global'],['--win311','--modern']]),
   ('Mozilla/4.0 (compatible; MSIE 5.01; Windows 3.11)',[['--win311']]),
   ('Mozilla/4.0 (compatible; MSIE 5.01; Win16)',[['--win311']]),
  ]:
   for _ in range(500):
    if proc.poll() is not None:raise RuntimeError((root/'log').read_text())
    try:
     c=http.client.HTTPConnection('127.0.0.1',port,timeout=5);c.request('GET','http://example.test:88/',headers={'User-Agent':ua,'Connection':'close'});r=c.getresponse();body=r.read();h=dict((k.lower(),v) for k,v in r.getheaders());c.close();break
    except OSError:time.sleep(.05)
   else:raise AssertionError('startup timeout')
   assert r.status==200 and h.get('x-retroweb-mode')=='browservice',(r.status,h,body[:100])
   html=root/'shell.html';html.write_bytes(body)
   for mode in modes:
    if '--win311' in mode:
     if '--modern' in mode: continue  # Win311 always uses its frame transport.
     test='browservice_win311_client_test.js'
    else: test='browservice_ie5_client_test.js'
    subprocess.run(['node',str(pathlib.Path(__file__).parent/test),str(html)]+mode,check=True)
  # The same-origin iframe transport must work through both proxy entry modes.
  # Missing u makes handle_action return an error; the frame still acknowledges
  # the numeric sequence using a safe null response so the FIFO can progress.
  for origin in ['http://example.test:88','/_proxy/http://example.test:88']:
   c=http.client.HTTPConnection('127.0.0.1',port,timeout=5)
   c.request('GET',origin+'/__bv__/act-frame?afseq=42',headers={'User-Agent':'Mozilla/4.0 (compatible; MSIE 5.0; Windows 3.1)','Connection':'close'})
   r=c.getresponse();body=r.read();headers=dict((k.lower(),v) for k,v in r.getheaders());c.close()
   assert r.status==200 and b'parent.bvWin311ActionDone(42, null)' in body and 'no-store' in headers.get('cache-control',''),(origin,r.status,body)
  print('PASS: action frame replies on forward proxy and web portal routes')
 finally:
  proc.terminate()
  try:proc.wait(timeout=5)
  except subprocess.TimeoutExpired:proc.kill();proc.wait()
  log.close()
