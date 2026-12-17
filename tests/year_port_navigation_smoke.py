#!/usr/bin/env python3
"""Exercise year-port archive navigation, assets, redirects, and downloads.
Run: python3 tests/year_port_navigation_smoke.py PATH_TO_RETROWEB
Uses only preseeded Wayback snapshots; no external traffic.
"""
import hashlib,http.client,json,os,pathlib,socket,subprocess,sys,tempfile,time
from html.parser import HTMLParser
from urllib.parse import urljoin
binary=str(pathlib.Path(sys.argv[1]).resolve())
PAGE=(b'<html><head><base href="http://site.example.test/dir/"><link rel="stylesheet" href="http://site.example.test/styles.css"></head><body>\x80'
 b'<a id="absolute" href="http://site.example.test/next.html?a=1&amp;b=2#part">next</a>'
 b'<a id="cross" href="https://other.example.test/out.html">other</a>'
 b'<a id="upper" href="HTTPS://other.example.test/out.html">upper</a>'
 b'<a id="relative" href="child.html">relative</a><a id="root" href="/root.html">root</a>'
 b'<a id="manual" href="http://site.example.test:1999/old.html">1999</a>'
 b'<a id="special" href="http://site.example.test:8081/service">service</a>'
 b'<a id="mail" href="mailto:test@example.test">mail</a>'
 b'<img id="image" src="//site.example.test/img.gif"><form id="form" action="http://site.example.test/post"></form></body></html>')
CSS=b'body {background:url(http://site.example.test/img.gif)}\r\nspan {background:url(../local.gif)}'
DOWNLOAD=b'<html>\r\n<a href="http://site.example.test/file">unchanged attachment</a>\xff</html>'
def cache(data,url,body,ct='text/html',status=200,location=None,disp=None,year='2002'):
 from urllib.parse import urlparse
 host=urlparse(url).hostname;d=data/'cache'/'wayback'/year/host;d.mkdir(parents=True,exist_ok=True);key=hashlib.sha256(url.encode()).hexdigest()
 meta={'original_url':url,'host':host,'requested_era':year,'snapshot_ts':year+'1201000000','status':status,'content_type':ct,'redirect_location':location,'content_disposition':disp,'cached_unix':1}
 (d/(key+'.meta.json')).write_text(json.dumps(meta));(d/(key+'.body')).write_bytes(body)
def port():
 with socket.socket() as s:s.bind(('127.0.0.1',0));return s.getsockname()[1]
def get(port,path):
 c=http.client.HTTPConnection('127.0.0.1',port,timeout=10);c.request('GET',path,headers={'User-Agent':'Mozilla/4.0 (compatible; MSIE 6.0; Windows NT 5.1)','Connection':'close'});r=c.getresponse();b=r.read();h={k.lower():v for k,v in r.getheaders()};c.close();return r.status,h,b
class Tags(HTMLParser):
 def __init__(self,data):
  super().__init__();self.tags={};self.base=None;self.feed(data.decode('latin1'))
 def handle_starttag(self,tag,attrs):
  d=dict(attrs)
  if tag=='base':self.base=d.get('href')
  if 'id' in d:self.tags[d['id']]=d.get('href',d.get('src',d.get('action')))
with tempfile.TemporaryDirectory(prefix='retroweb-year-links-') as tmp:
 root=pathlib.Path(tmp);data=root/'data';base='http://site.example.test'
 cache(data,base+'/page.html',PAGE);cache(data,base+'/page.html',PAGE,year='2004');cache(data,base+'/styles.css',CSS,'text/css');cache(data,base+'/download',DOWNLOAD,'text/html',disp='attachment; filename="page.html"')
 cache(data,base+'/next.html?a=1&b=2',b'YEAR-2002-NEXT','text/plain');cache(data,'http://other.example.test/out.html',b'YEAR-2002-OTHER','text/plain')
 cache(data,base+'/redir',b'',status=302,location='http://other.example.test/there');cache(data,base+'/relative-redir',b'',status=302,location='../target.html')
 p=port();cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{p}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\nmodem_profile="unlimited"\npipeline_order=["archive_org"]\n')
 with (root/'log').open('w+') as log:
  proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(cfg)],cwd=root,stdout=log,stderr=subprocess.STDOUT,env=dict(os.environ,NO_COLOR='1'))
  try:
   for _ in range(500):
    if proc.poll() is not None:raise RuntimeError((root/'log').read_text())
    try:s=socket.create_connection(('127.0.0.1',p),timeout=1);s.close();break
    except OSError:time.sleep(.05)
   else:raise RuntimeError('start timeout')
   for portal in (False,True):
    prefix='/_proxy/' if portal else '';site=prefix+'http://site.example.test:2002'
    status,h,body=get(p,site+'/page.html');assert status==200 and b'\x80' in body,(status,h,body)
    tags=Tags(body);v=tags.tags
    pre='/_proxy/' if portal else ''
    assert v['absolute']==pre+'http://site.example.test:2002/next.html?a=1&b=2#part',v
    assert v['cross']==pre+'http://other.example.test:2002/out.html' and v['upper']==pre+'http://other.example.test:2002/out.html',v
    from urllib.parse import urldefrag
    st,_,followed=get(p,urldefrag(v['absolute'])[0]);assert st==200 and followed==b'YEAR-2002-NEXT',(st,followed)
    st,_,followed=get(p,v['cross']);assert st==200 and followed==b'YEAR-2002-OTHER',(st,followed)
    assert v['manual']==pre+'http://site.example.test:1999/old.html' and v['special']==pre+'http://site.example.test:8081/service',v
    assert v['image']==pre+'http://site.example.test:2002/img.gif' and v['form']==pre+'http://site.example.test:2002/post' and v['mail']=='mailto:test@example.test',v
    if portal:
     assert tags.base=='/_proxy/http://site.example.test:2002/dir/' and v['relative']=='/_proxy/http://site.example.test:2002/dir/child.html' and v['root']=='/_proxy/http://site.example.test:2002/root.html',(tags.base,v)
    else:
     assert tags.base=='http://site.example.test:2002/dir/' and urljoin(tags.base,v['relative'])=='http://site.example.test:2002/dir/child.html' and urljoin(tags.base,v['root'])=='http://site.example.test:2002/root.html',(tags.base,v)
    st,h,css=get(p,site+'/styles.css');assert st==200 and (pre+'http://site.example.test:2002/img.gif').encode() in css,(st,h,css)
    st,h,b=get(p,site+'/download');assert st==200 and b==DOWNLOAD and h['content-disposition']=='attachment; filename="page.html"',(st,h,b)
    st,h,b=get(p,site+'/redir');assert st==302 and h['location']==pre+'http://other.example.test:2002/there',(st,h,b)
    st,h,b=get(p,site+'/relative-redir');assert st==302 and h['location']==pre+'http://site.example.test:2002/target.html',(st,h,b)
   # No rewrite on normal non-year archive routes.
   st,h,b=get(p,base+'/page.html');assert st==200 and b==PAGE,(st,h,b)
   print('PASS: cross-domain, base/relative links, assets, explicit ports, forms, CSS, redirects, byte-preserved attachments, regular archive')
  finally:
   proc.terminate()
   try:proc.wait(timeout=5)
   except subprocess.TimeoutExpired:proc.kill();proc.wait()
