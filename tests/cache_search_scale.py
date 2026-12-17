#!/usr/bin/env python3
"""Synthetic scale benchmark, no network. Metrics are illustrative, not guarantees."""
import http.client,json,os,pathlib,socket,subprocess,sys,tempfile,time,urllib.parse
binary=str(pathlib.Path(sys.argv[1]).resolve());n=int(sys.argv[2]) if len(sys.argv)>2 else 5000
with tempfile.TemporaryDirectory(prefix='retroweb-search-scale-') as tmp:
 root=pathlib.Path(tmp);data=root/'data';site=data/'sites'/'scale.example';site.mkdir(parents=True)
 # Distinct titles and per-page terms; common repeated paragraphs, as on sites
 # with navigation chrome. All body text is indexed, not just the titles.
 common=' '.join('historicalword%04d'%i for i in range(240))
 total=0
 for i in range(n):
  page=f'<html><head><title>Document {i}</title></head><body>needle{i:06d} {common} {common}</body></html>'.encode();(site/f'{i}.html').write_bytes(page);total+=len(page)
 (data/'cache').mkdir();(data/'cache'/'rss_articles.json').write_text('[]')
 with socket.socket() as s:s.bind(('127.0.0.1',0));port=s.getsockname()[1]
 cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{port}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\n');log=(root/'log').open('w+')
 start=time.monotonic();proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(cfg)],cwd=root,stdout=log,stderr=log,env=dict(os.environ,NO_COLOR='1'))
 def req(path):
  c=http.client.HTTPConnection('127.0.0.1',port,timeout=10);c.request('GET',path,headers={'Connection':'close'});r=c.getresponse();b=r.read();c.close();return r.status,b
 try:
  deadline=time.monotonic()+300;last=None
  while time.monotonic()<deadline:
   if proc.poll() is not None:raise RuntimeError((root/'log').read_text())
   try:
    st,b=req('/_api/status');last=json.loads(b)['stats']['cache_search']
    if last['running'] and not last['scanning'] and last['indexed']>=n:break
   except (OSError,ValueError,KeyError):pass
   time.sleep(.5)
  else:raise RuntimeError(f'index timeout: {last} '+(root/'log').read_text()[-4000:])
  elapsed=time.monotonic()-start;queries=[]
  for i in (0,n//2,n-1):
   begin=time.monotonic();st,b=req('http://www.google.com/search?q=needle%06d'%i);queries.append(time.monotonic()-begin);assert st==200 and ('Document %d'%i).encode() in b,(i,st,b[:500])
  mem='unknown'
  try:mem=next(x.strip() for x in pathlib.Path(f'/proc/{proc.pid}/status').read_text().splitlines() if x.startswith('VmHWM:'))
  except (OSError,StopIteration):pass
  size=(data/'cache/search/index-v1.sqlite').stat().st_size
  print(f'pages={n} source_html_bytes={total} index_db_bytes={size} ratio={size/total:.3f} startup_and_index_seconds={elapsed:.2f} query_seconds={[round(x,3) for x in queries]} {mem}')
 finally:
  proc.terminate();proc.wait(timeout=8);log.close()
