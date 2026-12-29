#!/usr/bin/env python3
"""A different configured ProtoWeb proxy must not change the cache source."""
import concurrent.futures,hashlib,http.client,http.server,json,os,pathlib,socket,sqlite3,subprocess,sys,tempfile,threading,time
binary=pathlib.Path(sys.argv[1]).resolve()
with binary.open('rb') as f:runner=[str(binary)] if f.read(4)==b'\x7fELF' else ['/bin/sh',str(binary)]
class Fixture(http.server.BaseHTTPRequestHandler):
 def log_message(self,*a):pass
 def do_GET(self):
  mode=self.server.mode
  if mode=='missing':status=503;body=b'<html><title>Protoweb - Host Not Found</title>The host you have tried to access does not exist on Protoweb</html>';ctype='text/html'
  elif mode=='archive':
   if 'http://alias.test/' in self.path:
    self.send_response(302);self.send_header('Location','http://cached.test/');self.send_header('Content-Length','0');self.end_headers();return
   status=200;body=b'WRONG ARCHIVE COPY';ctype='text/plain'
  elif mode=='new':status=200;body=b'NEW PROTOWEB COPY';ctype='text/plain'
  else:status=200;body=b'ORIGINAL PROTOWEB COPY';ctype='text/plain'
  self.send_response(status);self.send_header('Content-Type',ctype);self.send_header('Content-Length',str(len(body)));self.end_headers();self.wfile.write(body)
class FixtureServer(http.server.ThreadingHTTPServer):
 request_queue_size=128
servers=[]
for mode in ('original','missing','archive','new'):
 s=FixtureServer(('127.0.0.1',0),Fixture);s.mode=mode;servers.append(s);threading.Thread(target=s.serve_forever,daemon=True).start()
original,missing,archive,new=servers
try:
 with tempfile.TemporaryDirectory(prefix='rw-proto-switch-') as name:
  root=pathlib.Path(name);data=root/'data'
  with socket.socket() as sock:sock.bind(('127.0.0.1',0));port=sock.getsockname()[1]
  cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{port}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\nmodem_profile="unlimited"\ndefault_era="2004"\nauto_era=false\npipeline_order=["real_protoweb","archive_org"]\nprotoweb_proxy="127.0.0.1:{original.server_port}"\nprotoweb_timeout_secs=2\n')
  def req(url,method='GET',body=None,ua='RetroWeb switch fixture'):
   c=http.client.HTTPConnection('127.0.0.1',port,timeout=12);c.request(method,url,body,{'Connection':'close','User-Agent':ua,'Content-Type':'application/json'});r=c.getresponse();out=(r.status,r.getheader('X-RetroWeb-Source'),r.read());c.close();return out
  def change(endpoint):
   settings=json.loads(req('/_api/status')[2])['settings'];settings['protoweb_proxy']=endpoint
   result=req('/_api/settings','POST',json.dumps(settings));assert result[0]==200 and json.loads(result[2])['ok'],result
  # Exact legacy metadata format reported by the user; no saved redirect body.
  ua='Mozilla/3.01C-VN712-003  (Win95; I)'
  def legacy(url,agent,status,ctype,location=None,body=None,public=True):
   host=url.split('/')[2];folder=data/'cache/protoweb'/host;folder.mkdir(parents=True,exist_ok=True)
   key=hashlib.sha256((url+'\n'+agent).encode()).hexdigest()
   (folder/(key+'.meta.json')).write_text(json.dumps(dict(original_url=url,user_agent=agent,status=status,content_type=ctype,redirect_location=location,content_disposition=None,forward_headers=[],saved_at_unix_nanos=1797945842139407700,search_public=public)))
   if body is not None:(folder/(key+'.body')).write_bytes(body)
  legacy('http://miniclip.com/',ua,301,'text/html','http://www.miniclip.com/')
  legacy('http://www.miniclip.com/',ua,200,'text/html',body=b'CACHED LEGACY PAGE')
  legacy('http://www.miniclip.com/Images/logonew.gif','Mozilla/4.0 (compatible; MSIE 6.0; Windows 98)',200,'image/gif',body=b'GIF89a')
  legacy('http://www.miniclip.com/private',ua,200,'text/plain',body=b'PRIVATE',public=False)
  legacy('http://www.miniclip.com/missing',ua,200,'text/html')
  with (root/'log').open('w+') as log:
   proc=subprocess.Popen(runner+['run','-c',str(cfg)],cwd=root,stdout=log,stderr=log,env=dict(os.environ,NO_COLOR='1',RETROWEB_TEST_WAYBACK_ORIGIN=f'http://127.0.0.1:{archive.server_port}'))
   try:
    for _ in range(300):
     if proc.poll() is not None:raise AssertionError((root/'log').read_text())
     try:socket.create_connection(('127.0.0.1',port),.1).close();break
     except OSError:time.sleep(.05)
    else:raise AssertionError('startup timeout')
    urls=['http://cached.test/']+[f'http://cached.test/image{i}.gif' for i in range(50)]
    with concurrent.futures.ThreadPoolExecutor(max_workers=12) as pool:
     assert all(r==(200,'real-protoweb',b'ORIGINAL PROTOWEB COPY') for r in pool.map(req,urls))
    deadline=time.monotonic()+15
    while len(list((data/'cache/protoweb/cached.test').glob('*.meta.json')))<len(urls) and time.monotonic()<deadline:time.sleep(.05)
    assert len(list((data/'cache/protoweb/cached.test').glob('*.meta.json')))==len(urls)
    assert req('http://cached.test:2004/')[2]==b'WRONG ARCHIVE COPY' # distinct, also cached
    wb=req('http://cached.test:2004/',ua='Different browser')
    assert wb[1].startswith('wayback-cache') and wb[2]==b'WRONG ARCHIVE COPY',wb
    assert req('ftp://cached.test/file.bin')[2]==b'ORIGINAL PROTOWEB COPY'
    for endpoint in (f'127.0.0.1:{missing.server_port}','127.0.0.1:1','protoweb.invalid:7851',''):
     change(endpoint)
     with concurrent.futures.ThreadPoolExecutor(max_workers=50) as pool:results=list(pool.map(lambda url:req(url,ua='Other browser'),urls))
     assert all(r==(200,'protoweb-cache',b'ORIGINAL PROTOWEB COPY') for r in results),(endpoint,[r for r in results if r!=(200,'protoweb-cache',b'ORIGINAL PROTOWEB COPY')][:5])
     assert req('/_proxy/http://cached.test/')[1:] == ('protoweb-cache',b'ORIGINAL PROTOWEB COPY')
     assert req('ftp://cached.test/file.bin')[1:] == ('ftp-protoweb-cache',b'ORIGINAL PROTOWEB COPY')
     assert req('http://cached.test:2004/')[2]==b'WRONG ARCHIVE COPY'
     assert req('http://uncached.test/')[2]==b'WRONG ARCHIVE COPY'
     print(f'PASS: endpoint {endpoint!r} preserved 51 ProtoWeb copies despite a different Wayback cache')
    # A bare host might have no cache entry while its redirected canonical
    # host does. Automatic Wayback selection must not discard that valid copy.
    change('protoweb.invalid:7851')
    assert req(urls[0],ua='Different browser')==(200,'protoweb-cache',b'ORIGINAL PROTOWEB COPY')
    assert req('http://miniclip.com/',ua='Different browser')[:2]==(301,'protoweb-cache-redirect')
    assert req('http://www.miniclip.com/',ua='Different browser')==(200,'protoweb-cache',b'CACHED LEGACY PAGE')
    # Promotion must publish the exact shared SHA256(URL) slot, rather than
    # creating yet another per-browser entry. Old files remain intact.
    page='http://www.miniclip.com/'
    folder=data/'cache/protoweb/www.miniclip.com'
    shared=folder/(hashlib.sha256(page.encode()).hexdigest()+'.meta.json')
    old=folder/(hashlib.sha256((page+'\n'+ua).encode()).hexdigest()+'.meta.json')
    deadline=time.monotonic()+10
    while not shared.exists() and time.monotonic()<deadline:time.sleep(.02)
    assert shared.exists() and old.exists(), 'legacy entry not promoted or original removed'
    assert req(page,ua='Third browser')==(200,'protoweb-cache',b'CACHED LEGACY PAGE')
    assert req('http://www.miniclip.com/missing',ua=ua)[2]==b'WRONG ARCHIVE COPY'
    assert req('http://www.miniclip.com/private',ua='Different browser')[2]==b'WRONG ARCHIVE COPY'
    assert req('http://alias.test/')[0]==302
    assert req(urls[0])==(200,'protoweb-cache',b'ORIGINAL PROTOWEB COPY')
    # The persistent metadata index discovers images, not just searchable HTML.
    deadline=time.monotonic()+25
    while time.monotonic()<deadline:
     try:
      with sqlite3.connect(data/'cache/search/index-v1.sqlite') as db:
       if db.execute("SELECT COUNT(*) FROM proto_variants WHERE url=?",('http://www.miniclip.com/Images/logonew.gif',)).fetchone()[0]:break
     except sqlite3.Error:pass
     time.sleep(.2)
    else:raise AssertionError('legacy asset not indexed')
    assert req('http://www.miniclip.com/Images/logonew.gif',ua=ua)==(200,'protoweb-cache',b'GIF89a')
    # Refresh the whole existing cache concurrently, including legacy backup
    # leftovers from a killed earlier process. Never overwrite those leftovers.
    for url in urls:
     key=hashlib.sha256(url.encode()).hexdigest()
     (data/'cache/protoweb/cached.test'/(key+'.body.backup')).write_bytes(b'old interrupted backup')
    change(f'127.0.0.1:{new.server_port}')
    with concurrent.futures.ThreadPoolExecutor(max_workers=50) as pool:
     results=list(pool.map(req,urls))
    assert all(r==(200,'real-protoweb',b'NEW PROTOWEB COPY') for r in results),[r for r in results if r!=(200,'real-protoweb',b'NEW PROTOWEB COPY')][:5]
    change('')
    with concurrent.futures.ThreadPoolExecutor(max_workers=50) as pool:results=list(pool.map(lambda url:req(url,ua='Other browser'),urls))
    assert all(r==(200,'protoweb-cache',b'NEW PROTOWEB COPY') for r in results),[r for r in results if r!=(200,'protoweb-cache',b'NEW PROTOWEB COPY')][:5]
    assert all(p.read_bytes()==b'old interrupted backup' for p in (data/'cache/protoweb/cached.test').glob('*.body.backup'))
    assert 'could not update ProtoWeb cache' not in (root/'log').read_text()
    print('PASS: working replacement endpoint refreshes the same cache, FTP and explicit year stay correct')
   finally:
    proc.terminate();proc.wait(timeout=10)
finally:
 for s in servers:s.shutdown();s.server_close()
