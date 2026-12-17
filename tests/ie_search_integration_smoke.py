#!/usr/bin/env python3
"""Offline IE search integration and native Search Companion update safety."""
import html.parser,http.client,http.server,json,os,pathlib,socket,subprocess,sys,tempfile,threading,time,urllib.parse
binary=str(pathlib.Path(sys.argv[1]).resolve())
class Proto(http.server.BaseHTTPRequestHandler):
 def log_message(self,*a):pass
 def do_GET(self):
  b=b'FALLBACK';self.send_response(200);self.send_header('Content-Type','text/plain');self.send_header('Content-Length',len(b));self.end_headers();self.wfile.write(b)
srv=http.server.ThreadingHTTPServer(('127.0.0.1',0),Proto);threading.Thread(target=srv.serve_forever,daemon=True).start()
class Parser(html.parser.HTMLParser):
 def __init__(self):super().__init__();self.forms=[];self.current=None;self.links=[]
 def handle_starttag(self,t,attrs):
  a=dict(attrs)
  if t=='form':self.current={'action':a.get('action'),'inputs':{},'target':a.get('target')};self.forms.append(self.current)
  if t=='input' and self.current is not None and a.get('name'):self.current['inputs'][a['name']]=a.get('value','')
  if t=='a':self.links.append(a)
 def handle_endtag(self,t):
  if t=='form':self.current=None

def req(p,url,method='GET',headers=None,data=None):
 c=http.client.HTTPConnection('127.0.0.1',p,timeout=30);h={'User-Agent':'Mozilla/4.0 (compatible; MSIE 5.0; Windows 98)','Connection':'close'};h.update(headers or {});c.request(method,url,data,headers=h);r=c.getresponse();b=r.read();out=r.status,{k.lower():v for k,v in r.getheaders()},b;c.close();return out
def freeport():
 with socket.socket() as s:s.bind(('127.0.0.1',0));return s.getsockname()[1]
try:
 with tempfile.TemporaryDirectory(prefix='retroweb-ie-search-') as d:
  root=pathlib.Path(d);cache=root/'data/cache';cache.mkdir(parents=True);(cache/'rss_articles.json').write_text(json.dumps([{'id':'t','title':'Technology headline','url':'http://example.com/t','source_name':'Example','category':'Technology','author':'A','published':'Today','summary':'Technology summary','body_paragraphs':['Story'],'image_url':None}]))
  p=freeport();cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{p}"\ndata_dir="{root}/data"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\npipeline_order=["real_protoweb"]\nprotoweb_proxy="127.0.0.1:{srv.server_port}"\n');f=(root/'log').open('w+');proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(cfg)],cwd=root,stdout=f,stderr=f,env=dict(os.environ,NO_COLOR='1'))
  try:
   for _ in range(300):
    if proc.poll() is not None:raise RuntimeError((root/'log').read_text())
    try:
     with socket.create_connection(('127.0.0.1',p),.2):break
    except OSError:time.sleep(.1)
   else:raise AssertionError('startup')
   for portal in (False,True):
    prefix='/_proxy/' if portal else ''
    paths=['http://google.com/ie','http://www.google.com/ie/','http://www.google.com/search?output=ie','http://ie.search.msn.com/en-us/srchasst/srchasst.htm','http://ie.search.msn.com/nl-nl/srchasst/srchasst.htm','http://search.msn.com/spbasic.htm','http://search.msn.com/intl/searchpane/en-au/prov2.htm','http://home.microsoft.com/search/lobby/search.asp']
    for url in paths:
     st,h,b=req(p,prefix+url);assert st==200 and h['x-retroweb-source'] in ('ie-google-search-pane','ie-msn-search-pane'),(url,st,h,b[:300]);assert b'Search the Web' in b
     pa=Parser();pa.feed(b.decode());form=next(x for x in pa.forms if 'q' in x['inputs']);values=form['inputs'].copy();values['q']='technology';form_url=form['action']+'?'+urllib.parse.urlencode(values)
     if portal:
      st,h,b=req(p,form_url);assert st==302,(form_url,st,h);form_url=h['location']
     st,h,b=req(p,form_url);assert st==200 and b'Technology headline' in b,(url,form_url,st,h,b[:600]);pa=Parser();pa.feed(b.decode());results=[a for a in pa.links if 'article?id=t' in a.get('href','')];assert results and (results[0].get('target') is None if portal else results[0].get('target')=='_main'),(url,results);assert form['target']=='_self'
    for url in ('http://home.microsoft.com/access/autosearch.asp?p=technology','http://search.msn.com/results.asp?FORM=sCPN&RS=CHECKED&un=doc&v=1&q=technology','http://www.google.com/search?q=technology','http://www.google.com/keyword/technology'):
     st,h,b=req(p,prefix+url);assert st==200 and b'Technology headline' in b,(url,st,h,b[:400])
    st,h,b=req(p,prefix+'http://auto.search.msn.com/response.asp?MT=technology&srch=4&prov=gogl');expected=prefix+'http://www.google.com/search?q=technology';assert st==302 and h.get('location')==expected,(st,h);st,h,b=req(p,expected);assert st==200 and b'Technology headline' in b
    for url in ('http://www.microsoft.com/isapi/redir.dll?prd=ie&ar=iesearch','http://go.microsoft.com/fwlink/?LinkId=54896'):
     st,h,b=req(p,prefix+url);assert st==302 and h.get('location')==prefix+'http://search.msn.com/',(url,st,h)
    for lang in ('en-us','nl-nl','fr-fr'):
     for page in ('srchcust.htm','autosrch.htm'):
      st,h,b=req(p,prefix+f'http://ie.search.msn.com/{lang}/srchasst/{page}');assert st==200 and b'Customize Internet Search' in b and b'ASProvider' in b,(st,h,b[:300])
   st,h,b=req(p,'http://www.google.com/ie?q=technology',headers={'User-Agent':'Mozilla/4.0 (compatible; MSIE 5.0; Mac_PowerPC)'});pa=Parser();pa.feed(b.decode());assert st==200 and any('article?id=t' in a.get('href','') and not a.get('target') for a in pa.links)
   st,h,b=req(p,'http://www.google.com/keyword/hello+%26+world');assert st==200 and b'hello &amp; world' in b,(st,b[:500])
   # Conditional native update checks never receive HTML or foreign XML.
   sc={'User-Agent':'SCAgent','If-Modified-Since':'Mon, 14 Apr 2008 12:00:00 GMT'}
   for path in ('/sasearch/lclsrch.xml','/sasearch/lclAdv.xml','/sasearch/bar.xsl','/sasearch/balloon.xsl','/sasearch/inetsrch.xml'):
    for method in ('GET','HEAD'):
     st,h,b=req(p,'http://sa.windows.com'+path,method,sc);assert st==304 and b==b'' and h.get('x-retroweb-source')=='xp-search-local-files',(path,st,h,b)
   st,h,b=req(p,'/sasearch/lclsrch.xml',headers=dict(sc,Host='sa.windows.com'));assert st==304 and b==b''
   st,h,b=req(p,'http://sa.windows.com/sasearch/lclsrch.xml',headers={'User-Agent':'SCAgent'});assert st==404 and not b,(st,h,b)
   for url in ('http://sa.windows.com/sasearch/script.js','http://sa.windows.com/other.xml','http://ie.search.msn.com/unrelated'):
    st,h,b=req(p,url,headers=sc);assert st==200 and b==b'FALLBACK',(url,st,h,b)
   st,h,b=req(p,'http://sa.windows.com/sasearch/lclsrch.xml');assert st==200 and b==b'FALLBACK',(st,h,b)
   # Search settings and native companion requests respect explicit block/mapping.
   st,h,b=req(p,'/_api/status');settings=json.loads(b)['settings']
   def rule(host,mode,**kw):return dict(domain=host,mode=mode,era='1998',category='Tests',title='Test',**kw)
   def save():
    st,h,b=req(p,'/_api/settings','POST',{'Content-Type':'application/json'},json.dumps(settings));assert st==200,(st,b[:500])
   settings['domain_rules']=[rule('sa.windows.com','block'),rule('ie.search.msn.com','block')];save()
   assert req(p,'http://sa.windows.com/sasearch/lclsrch.xml',headers=sc)[0]==403
   assert req(p,'http://ie.search.msn.com/en-us/srchasst/srchasst.htm')[0]==403
   settings['domain_rules']=[rule('ie.search.msn.com','map',target_domain='mapped.test',upstream_ip=f'127.0.0.1:{srv.server_port}')];save()
   st,h,b=req(p,'http://ie.search.msn.com/en-us/srchasst/srchasst.htm');assert st==200 and b==b'FALLBACK' and h.get('x-retroweb-source')=='domain-map',(st,h,b)
   settings['domain_rules']=[];settings['emulated_startpages']=['google'];save()
   for url in ('http://ie.search.msn.com/en-us/srchasst/srchasst.htm','http://auto.search.msn.com/response.asp?MT=technology&prov=gogl'):
    st,h,b=req(p,url);assert st==200 and b==b'FALLBACK',(url,st,h,b)
   settings['emulated_startpages']=['msn'];save()
   st,h,b=req(p,'http://www.google.com/ie');assert st==200 and b==b'FALLBACK',(st,h,b)
   print('PASS: IE Google/MSN sidebars and results, provider/query routes, legacy Microsoft redirects, safe native XP conditional checks, portal, settings and rule precedence')
  finally:
   proc.terminate()
   try:proc.wait(timeout=5)
   except subprocess.TimeoutExpired:proc.kill();proc.wait()
   f.close()
finally:srv.shutdown();srvrv=srv.server_close()
