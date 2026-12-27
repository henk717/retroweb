#!/usr/bin/env python3
"""End-to-end cache search: backfill, incremental, privacy, dedup, restart, routing."""
import gzip,hashlib,http.client,http.server,json,os,pathlib,socket,sqlite3,subprocess,sys,tempfile,threading,time,urllib.parse
binary=str(pathlib.Path(sys.argv[1]).resolve())
class Upstream(http.server.BaseHTTPRequestHandler):
 def log_message(self,*a):pass
 def do_GET(self):
  text=b'<html><title>Fresh Proto</title><body>gorgonzola virtual museum</body></html>'
  if self.path.endswith('/update'):text=b'<html><title>Fresh Proto</title><body>mandarin virtual museum</body></html>'
  if self.path.endswith('/new') and getattr(self.server,'updated',False):text=b'<html><title>Fresh Proto</title><body>mandarin virtual museum</body></html>'
  if self.path.endswith('/crash'):text=b'<html><title>Crash recovery</title><body>mangosteencrashunique</body></html>'
  if self.path.endswith('/apikey'):text=b'<html><title>Private API</title><body>apikeysecretunique</body></html>'
  if self.path.endswith('/private'):text=b'<html><title>Private Proto</title><body>secretunsearchable</body></html>'
  self.send_response(200);self.send_header('Content-Type','text/html; charset=utf-8');self.send_header('Content-Length',str(len(text)))
  if self.path.endswith('/private'):self.send_header('Set-Cookie','user=secret')
  self.end_headers();self.wfile.write(text)
up=http.server.ThreadingHTTPServer(('127.0.0.1',0),Upstream);threading.Thread(target=up.serve_forever,daemon=True).start()
def port():
 with socket.socket() as s:s.bind(('127.0.0.1',0));return s.getsockname()[1]
def request(p,path,method='GET',data=None,headers=None):
 h={'User-Agent':'Mozilla/4.0 (compatible; MSIE 5.0; Windows 98)','Connection':'close'};h.update(headers or {});c=http.client.HTTPConnection('127.0.0.1',p,timeout=20);c.request(method,path,data,headers=h);r=c.getresponse();b=r.read();out=(r.status,dict((k.lower(),v) for k,v in r.getheaders()),b);c.close();return out

def wait(pred,seconds=20):
 t=time.monotonic()+seconds;last=None
 while time.monotonic()<t:
  try:
   last=pred()
   if last:return last
  except (OSError,sqlite3.Error,ValueError,KeyError):pass
  time.sleep(.15)
 raise AssertionError(f'timed out: {last}')

def cache(data,kind,name,url,body,**kw):
 host=urllib.parse.urlparse(url).hostname
 folder=data/'cache'/kind/('1998/'+host if kind=='wayback' else host);folder.mkdir(parents=True,exist_ok=True)
 digest=hashlib.sha256((url if kind=='wayback' else name).encode()).hexdigest();base=folder/digest
 meta={'original_url':url,'status':200,'content_type':'text/html; charset=utf-8','redirect_location':None,'content_disposition':None}
 if kind=='wayback':meta.update(host=host,requested_era='1998',snapshot_ts='19981201000000',cached_unix=1,routing_version=2)
 else:meta.update(user_agent='test',forward_headers=[],search_public=True)
 meta.update(kw);base.with_suffix('.body').write_bytes(body);path=pathlib.Path(str(base)+'.meta.json');path.write_text(json.dumps(meta));return path

def raw(data,key,url,body,**extra):
 d=data/'cache/raw-live';d.mkdir(parents=True,exist_ok=True);meta={'content_type':'text/html','headers':[],'final_url':url,'body_sha256':hashlib.sha256(body).hexdigest()};meta.update(extra);j=json.dumps(meta).encode();(d/(key+'.cache')).write_bytes(len(j).to_bytes(4,'big')+j+body)
try:
 with tempfile.TemporaryDirectory(prefix='retroweb-search-') as tmp:
  root=pathlib.Path(tmp);data=root/'data';d=data/'sites/local.example';d.mkdir(parents=True);(d/'index.html').write_text('<html><head><title>Local archive &amp; vintage</title><style>stylehidden</style><script>var a="javascripthidden";</script></head><body>rambutan zephyr local spacecraft</body></html>')
  (d/'private.html').write_text('<meta name="robots" content="noindex"><title>hidden</title>robotsecret')
  (d/'.hidden.html').write_text('<title>dotsecret</title>dotsecret')
  p=cache(data,'wayback','wb','http://museum.example/history',b'<html><head><title>Historic Museum</title></head><body>rambutan zephyr clocks &amp; gears</body></html>')
  cache(data,'wayback','wq','http://museum.example/private?token=secret',b'<title>tokenleak</title>tokenleak')
  cache(data,'wayback','bad','http://museum.example/missing',b'<title>wrongstatus</title>wrongstatus',status=404)
  same=b'<title>Common Proto</title><body>lychee time capsule</body>'
  cache(data,'protoweb','p1','http://proto.example/a',same);cache(data,'protoweb','p2','http://proto.example/a',same);cache(data,'protoweb','p3','http://proto.example/b',same)
  cache(data,'wayback','cp','http://museum.example/cafe',b'<title>Caf\xe9</title><p>fran\xe7ais lait</p>',content_type='text/html; charset=windows-1252')
  raw(data,'gzip','http://live.example/gzip',gzip.compress(b'<title>Gzip Page</title>aardvark paradise'),headers=[['content-encoding','gzip']])
  cache(data,'protoweb','p4','http://proto.example/old',b'<title>legacyprivate</title>legacyprivate',search_public=False)
  raw(data,'good','http://live.example/first',b'<title>Live Test</title>quartz raccoon')
  raw(data,'bad','http://live.example/corrupt',b'<title>corruptsecret</title>corruptsecret',body_sha256='0'*64)
  raw(data,'noindex','http://live.example/hidden',b'<title>headersecret</title>headersecret',headers=[['x-robots-tag','noindex']])
  (data/'cache'/'rss_articles.json').write_text('[]');pnum=port();cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{pnum}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\npipeline_order=["local_cache","real_protoweb","archive_org"]\nprotoweb_proxy="127.0.0.1:{up.server_port}"\n');log=(root/'log').open('w+')
  def start():
   runner=[binary] if pathlib.Path(binary).read_bytes()[:4]==b'\x7fELF' else ['/bin/sh',binary]
   proc=subprocess.Popen(runner+['run','-c',str(cfg)],cwd=root,stdout=log,stderr=log,env=dict(os.environ,NO_COLOR='1'))
   wait(lambda: socket.create_connection(('127.0.0.1',pnum),.1).close() is None)
   return proc
  def status():return json.loads(request(pnum,'/_api/status')[2])['stats']['cache_search']
  def db():return sqlite3.connect(f'file:{data}/cache/search/index-v1.sqlite?mode=ro',uri=True,timeout=5)
  def matches(term):
   with db() as c:return c.execute('SELECT d.url FROM terms JOIN docs d ON d.content_id=terms.rowid WHERE terms MATCH ?',('"'+term+'"',)).fetchall()
  def search(q,portal=False):return request(pnum,('/_proxy/' if portal else '')+'http://www.google.com/search?'+urllib.parse.urlencode({'q':q}))[2].decode(errors='replace')
  proc=start()
  try:
   wait(lambda:status()['running'] and not status()['scanning'] and status()['indexed']>=7)
   assert len(matches('rambutan'))==2 and len(matches('lychee'))==3,(matches('rambutan'),matches('lychee'))
   for secret in ('robotsecret','dotsecret','stylehidden','javascripthidden','tokenleak','wrongstatus','legacyprivate','corruptsecret','headersecret'):assert not matches(secret),secret
   with db() as c:
    ids=c.execute("SELECT count(distinct content_id),count(*) FROM docs WHERE url LIKE 'http://proto.example/%'").fetchone();assert ids==(1,3),ids
   b=search('rambutan zephyr');assert 'Historic Museum' in b and 'Local archive &amp; vintage' in b and 'museum.example:1998/history' in b,b
   b=search('"rambutan zephyr"');assert 'Historic Museum' in b and 'Local archive' in b,b
   b=search('rambutan',True);assert '/_proxy/http://museum.example:1998/history' in b,b
   b=search('caf%C3%A9' if False else 'café');assert 'Café' in b and 'museum.example:1998/cafe' in b,b
   b=search('aardvark');assert 'Gzip Page' in b,b
   b=search('quartz raccoon');assert 'Live Test' in b and 'http://live.example/first' in b
   # The archive-year result actually resolves to its cached 1998 body.
   st,h,b=request(pnum,'http://museum.example:1998/history');assert st==200 and b'clocks &amp; gears' in b,(st,b[:500])
   # Explicit mappings remain authoritative rather than being bypassed by a year port.
   settings=json.loads(request(pnum,'/_api/status')[2])['settings']
   settings['domain_rules']=[dict(domain='museum.example',mode='map',era='1998',category='Test',title='Test',target_domain='mapped.test',upstream_ip=f'127.0.0.1:{up.server_port}')]
   st,h,b=request(pnum,'/_api/settings','POST',json.dumps(settings),{'Content-Type':'application/json'});assert st==200,(st,b)
   b=search('rambutan');assert 'http://museum.example/history' in b and 'museum.example:1998/history' not in b,b
   st,h,b=request(pnum,'http://museum.example/history');assert st==200 and h.get('x-retroweb-source')=='domain-map',(st,h,b[:300])
   settings['domain_rules']=[];st,h,b=request(pnum,'/_api/settings','POST',json.dumps(settings),{'Content-Type':'application/json'});assert st==200
   # New ProtoWeb cache entries update the index without waiting for a scan.
   st,h,b=request(pnum,'http://fresh.example/new');assert st==200 and b'gorgonzola' in b
   wait(lambda:matches('gorgonzola'))
   wait(lambda:status()['indexed']>=8)
   b=search('gorgonzola');assert 'Fresh Proto' in b and 'fresh.example' in b,b
   up.updated=True;request(pnum,'http://fresh.example/new');wait(lambda:matches('mandarin') and not matches('gorgonzola'))
   request(pnum,'http://fresh.example/private');request(pnum,'http://fresh.example/apikey',headers={'X-Api-Key':'secret'});time.sleep(.3);assert not matches('secretunsearchable') and not matches('apikeysecretunique')
   # Editor writes are indexed without waiting for the next full scan.
   edit={'domain':'local.example','path':'index.html','content':'<title>Edited Local</title><body>kiwifruit spacecraft</body>'}
   st,h,b=request(pnum,'/_api/sites/file','POST',json.dumps(edit),{'Content-Type':'application/json'});assert st==200,(st,b)
   wait(lambda:matches('kiwifruit') and not matches('zephyr')==[('http://local.example/index%2Ehtml',)])
   assert 'Edited Local' in search('kiwifruit')
   # Remove a body and verify stale results are suppressed immediately.
   pathlib.Path(str(p).replace('.meta.json','.body')).unlink();b=search('rambutan');assert 'Historic Museum' not in b,b
   # Dynamic domain blocks apply to cached results too.
   settings=json.loads(request(pnum,'/_api/status')[2])['settings'];settings['domain_rules']=[dict(domain='proto.example',mode='block',era='1998',category='Test',title='Test')];st,h,b=request(pnum,'/_api/settings','POST',json.dumps(settings),{'Content-Type':'application/json'});assert st==200,(st,b)
   b=search('lychee');assert 'proto.example' not in b,b
   print('PASS: backfill, dedup, privacy, HTML filtering, encodings, year links, local/portal search, new cache events, deletion and block rules')
  finally:
   proc.terminate();proc.wait(timeout=8)
  # Keep the second maintenance scan busy long enough to inspect the saved
  # count before it finishes. Non-HTML local files do not affect that count.
  with db() as c:saved_count=c.execute('SELECT count(*) FROM docs').fetchone()[0]
  for i in range(160):(d/f'check-{i}.txt').write_text('not a search document')
  proc=start()
  try:
   def saved_count_visible():
    value=status()
    return value if value['running'] and value['scanning'] else None
   during=wait(saved_count_visible,seconds=5)
   assert during['indexed']>=saved_count-1 and during['indexed']>0,(during,saved_count)
   print('PASS: saved indexed-page count visible during restart maintenance')
   wait(lambda:status()['running'] and not status()['scanning'])
   with db() as c:assert c.execute("SELECT count(*) FROM docs WHERE url='http://museum.example/history'").fetchone()[0]==0
   assert matches('mandarin') and not matches('gorgonzola');print('PASS: persistent index, removed cache entries reconciled after restart')
   # Kill before the staged search batch reaches SQLite. The cache response
   # itself has already been published, and is rediscovered on restart.
   assert request(pnum,'http://fresh.example/crash')[0]==200
   wait(lambda:status()['pending_writeback']>0 and not matches('mangosteencrashunique'),seconds=4)
   before=status()['indexed'];assert before>0
   proc.kill();proc.wait(timeout=8)
   proc=start()
   wait(lambda:status()['running'] and not status()['scanning'] and matches('mangosteencrashunique'))
   with db() as c:assert c.execute('PRAGMA integrity_check').fetchone()==('ok',)
   assert status()['indexed']>=before
   print('PASS: abrupt task kill before bulk writeback preserves committed search entries and recovers pending cached page')
  finally:
   proc.terminate();proc.wait(timeout=8);log.close()
finally:up.shutdown();up.server_close()
