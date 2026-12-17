#!/usr/bin/env python3
"""Mock Comet through a proxy: merging, privacy, controls, persistence and failures."""
import http.client,http.server,json,os,pathlib,socket,subprocess,sys,tempfile,threading,time,urllib.parse
exe=str(pathlib.Path(sys.argv[1]).resolve())
def entry(i,title,snippet,url):return f'Result {i}\n{title}\n{snippet}\n{url} (2K, ranking 50)\n\n'
class Mock(http.server.BaseHTTPRequestHandler):
 def log_message(self,*a):pass
 def do_GET(self):
  self.server.requests.append((self.path,dict(self.headers)))
  if self.server.fail == "slow":
   time.sleep(3);return
  if self.server.fail == "large":
   body=b"A"*(300*1024);self.send_response(200);self.send_header("Content-Type","text/plain");self.end_headers()
   try:self.wfile.write(body)
   except (BrokenPipeError,ConnectionResetError):pass
   return
  if self.server.fail:
   self.send_response(503);self.end_headers();return
  body=('Searched for test\n\n'+entry(1,'Comet &amp; Space','<script>alert(1)</script> & stars','http://space.example/story?one=1&two=2')+entry(2,'Duplicate','duplicate','http://space.example/story?one=1&two=2')+entry(3,'Blocked','blocked','http://sub.blocked.example/x')+entry(4,'Bypass','bypass','http://sub.bypass.example/x')+entry(5,'Injection','unsafe','javascript:alert(1)')+entry(6,'Userinfo','unsafe','http://name:secret@evil.example/')+entry(7,'Local duplicate','local','http://local.example/index%2Ehtml')).encode()
  self.send_response(200);self.send_header('Content-Type','text/plain');self.send_header('Content-Length',str(len(body)));self.end_headers();self.wfile.write(body)
up=http.server.ThreadingHTTPServer(('127.0.0.1',0),Mock);up.requests=[];up.fail=False;threading.Thread(target=up.serve_forever,daemon=True).start()
def port():
 with socket.socket() as s:s.bind(('127.0.0.1',0));return s.getsockname()[1]
def request(port,path,method='GET',body=None,headers=None):
 c=http.client.HTTPConnection('127.0.0.1',port,timeout=15);h={'Connection':'close','User-Agent':'Mozilla/4.0 (compatible; MSIE 5.0; Windows 98)'};h.update(headers or {});c.request(method,path,body,headers=h);r=c.getresponse();data=r.read();res=(r.status,data);c.close();return res
def wait(fn):
 for _ in range(200):
  try:
   if fn():return
  except (OSError,ValueError,KeyError):pass
  time.sleep(.1)
 raise AssertionError('timed out')
try:
 with tempfile.TemporaryDirectory(prefix='retroweb-comet-') as tmp:
  root=pathlib.Path(tmp);data=root/'data';site=data/'sites/local.example';site.mkdir(parents=True);(site/'index.html').write_text('<title>Local space</title>space searchable stars');(data/'noproto.txt').write_text('bypass.example\n');(data/'cache').mkdir(exist_ok=True);(data/'cache/rss_articles.json').write_text('[]');p=port();cfg=root/'cfg.toml';cfg.write_text(f'listen="127.0.0.1:{p}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\nprotoweb_proxy="127.0.0.1:{up.server_port}"\nprotoweb_timeout_secs=2\n');log=(root/'log').open('w+')
  def start():
   proc=subprocess.Popen(['/bin/sh',exe,'run','-c',str(cfg)],cwd=root,stdout=log,stderr=log,env=dict(os.environ,NO_COLOR='1'));wait(lambda:request(p,'/_api/status')[0]==200);return proc
  def settings():return json.loads(request(p,'/_api/status')[1])['settings']
  def save(s):
   st,b=request(p,'/_api/settings','POST',json.dumps(s),{'Content-Type':'application/json'});assert st==200,(st,b)
  def search(q='space',portal=False,endpoint='http://www.google.com/search'):
   path=('/_proxy/' if portal else '')+endpoint+'?'+urllib.parse.urlencode({'q':q});return request(p,path,headers={'Cookie':'private=secret','Authorization':'Basic c2VjcmV0','Referer':'http://private.example/'})[1].decode(errors='replace')
  proc=start()
  try:
   wait(lambda: json.loads(request(p,'/_api/status')[1])['stats']['cache_search']['indexed']>=1)
   assert settings()['protoweb_search_enabled'] is True
   s=settings();s['domain_rules']=[dict(domain='blocked.example',mode='block',era='1998',category='test',title='test')];save(s)
   b=search('space & stars');assert 'Comet &amp; Space' in b and 'ProtoWeb' in b and 'Local space' in b,b
   assert '&lt;script&gt;alert(1)&lt;/script&gt;' in b and '<script>alert(1)</script>' not in b
   assert 'Duplicate' not in b and 'Blocked' not in b and 'Bypass' not in b and 'Injection' not in b and 'Userinfo' not in b and 'Local duplicate' not in b,b
   assert 'http://space.example/story?one=1&amp;two=2' in b,b
   path,h=up.requests[-1];assert path.startswith('http://search.inode.com/cgi-bin/search.cgi?') and urllib.parse.parse_qs(urllib.parse.urlsplit(path).query)['q']==['space & stars'];assert not any(x.lower() in ('cookie','authorization','referer') for x in h),h
   b=search(portal=True);assert '/_proxy/http://space.example/story?one=1&amp;two=2' in b,b
   b=search(endpoint='http://search.msn.com/results.asp');assert 'Comet &amp; Space' in b and 'ProtoWeb' in b
   b=search(endpoint='http://www.google.com/ie');assert 'Comet &amp; Space' in b and 'ProtoWeb' in b and 'target="_main"' in b
   # An explicitly blocked search endpoint is never contacted.
   s=settings();s['domain_rules'].append(dict(domain='search.inode.com',mode='block',era='1998',category='test',title='test'));save(s);n=len(up.requests);search();assert len(up.requests)==n
   s['domain_rules'].pop();save(s)
   s=settings();s['protoweb_search_enabled']=False;save(s);n=len(up.requests);b=search();assert len(up.requests)==n and 'Comet &amp; Space' not in b and 'Local space' in b
   # Omitting the new field from an older settings client preserves the choice.
   s=settings();s.pop('protoweb_search_enabled');save(s);assert settings()['protoweb_search_enabled'] is False
  finally:proc.terminate();proc.wait(timeout=10)
  proc=start()
  try:
   assert settings()['protoweb_search_enabled'] is False;n=len(up.requests);search();assert len(up.requests)==n
   s=settings();s['protoweb_search_enabled']=True;save(s);up.fail=True;b=search();assert 'Local space' in b and 'Comet &amp; Space' not in b
   up.fail='large';b=search();assert 'Local space' in b and 'Comet &amp; Space' not in b
   up.fail='slow';start_time=time.monotonic();b=search();elapsed=time.monotonic()-start_time;assert 1.8<=elapsed<3.5 and 'Local space' in b,elapsed
   print('PASS: Comet proxy query, merge, HTML safety, blocked/duplicate filtering, forward and portal links, opt-out, migration, restart and outage')
  finally:proc.terminate();proc.wait(timeout=10);log.close()
finally:up.shutdown();up.server_close()
