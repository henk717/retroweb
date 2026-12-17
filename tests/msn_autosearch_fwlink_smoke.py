#!/usr/bin/env python3
"""IE address bar MSN AutoSearch and precisely scoped Microsoft MSN redirect."""
import http.client,http.server,json,os,pathlib,socket,subprocess,sys,tempfile,threading,time
binary=str(pathlib.Path(sys.argv[1]).resolve())
class Proto(http.server.BaseHTTPRequestHandler):
 def log_message(self,*a): pass
 def do_GET(self):
  b=b'FALLBACK PROTOWEB';self.send_response(200);self.send_header('Content-Type','text/plain');self.send_header('Content-Length',str(len(b)));self.end_headers();self.wfile.write(b)
s=http.server.ThreadingHTTPServer(('127.0.0.1',0),Proto);threading.Thread(target=s.serve_forever,daemon=True).start()
def req(port,path,host='localhost',ua='Mozilla/4.0 (compatible; MSIE 6.0; Windows NT 5.1)',method='GET',data=None):
 c=http.client.HTTPConnection('127.0.0.1',port,timeout=30);c.request(method,path,body=data,headers={'Host':host,'User-Agent':ua,'Connection':'close','Content-Type':'application/json'});r=c.getresponse();b=r.read();h={k.lower():v for k,v in r.getheaders()};st=r.status;c.close();return st,h,b
def port():
 with socket.socket() as x:x.bind(('127.0.0.1',0));return x.getsockname()[1]
try:
 with tempfile.TemporaryDirectory(prefix='retroweb-msn-auto-') as tmp:
  root=pathlib.Path(tmp);cache=root/'data'/'cache';cache.mkdir(parents=True)
  articles=[{'id':'a','title':'Technology headline','url':'http://example.com/a','source_name':'Example','category':'Technology','author':'Reporter','published':'Today','summary':'Technology story','body_paragraphs':['Technology news'],'image_url':None}];(cache/'rss_articles.json').write_text(json.dumps(articles))
  p=port();cfg=root/'config.toml';base=f'listen="127.0.0.1:{p}"\ndata_dir="{root}/data"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\npipeline_order=["real_protoweb"]\nprotoweb_proxy="127.0.0.1:{s.server_port}"\n';cfg.write_text(base)
  def launch():
   log=(root/'server.log').open('a+');proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(cfg)],cwd=root,stdout=log,stderr=log,env=dict(os.environ,NO_COLOR='1'))
   for _ in range(300):
    if proc.poll() is not None:raise RuntimeError((root/'server.log').read_text())
    try:
     with socket.create_connection(('127.0.0.1',p),.2):return proc,log
    except OSError:time.sleep(.1)
   raise RuntimeError('no server')
  def stop(proc,log):
   proc.terminate()
   try:proc.wait(timeout=5)
   except subprocess.TimeoutExpired:proc.kill();proc.wait()
   log.close()
  proc,log=launch()
  try:
   old='Mozilla/4.0 (compatible; MSIE 5.0; Windows 98)';xp='Mozilla/4.0 (compatible; MSIE 6.0; Windows NT 5.1)'
   for portal in (False,True):
    prefix='/_proxy/http://auto.search.msn.com' if portal else 'http://auto.search.msn.com'
    for ua,new in ((old,False),(xp,True)):
     st,h,b=req(p,prefix+'/',ua=ua);assert st==200 and b'MSN Search' in b and b'Web Directory' in b and h.get('vary')=='User-Agent',(st,h,b[:300]);assert (b'msn_search03_logo.gif' in b)==new
     for query in ('MT=technology&srch=4&prov=msn&utf8','mT=technology&srch=1','q=technology','MT=tech%6Eology&srch=2'):
      st,h,b=req(p,prefix+'/response.asp?'+query,ua=ua);assert st==200 and b'Search results for: technology' in b and b'Technology headline' in b,(query,st,h,b[:500]);assert (b'msn_search03_logo.gif' in b)==new
     st,h,b=req(p,prefix+'/response.asp?MT=hello+%26+world&srch=4',ua=ua);assert st==200 and b'hello &amp; world' in b,(st,b[:500])
   # Native origin-form requests must also dispatch as virtual hosts.
   st,h,b=req(p,'/response.asp?MT=technology&srch=4',host='auto.search.msn.com');assert st==200 and b'Technology headline' in b,(st,h,b[:500])
   redirects=[('http://go.microsoft.com/fwlink/?LinkId=69157','localhost','http://www.msn.com/'),('/_proxy/http://go.microsoft.com/fwlink/?LinkId=69157','localhost','/_proxy/http://www.msn.com/'),('/fwlink/?LinkId=69157','go.microsoft.com','http://www.msn.com/'),('http://GO.MICROSOFT.COM/FWLINK/?other=1&LINKID=69157','localhost','http://www.msn.com/'),('http://go.microsoft.com/fwlink?LinkId=69157','localhost','http://www.msn.com/'),('http://www.microsoft.com/isapi/redir.dll?ar=msnhome','localhost','http://www.msn.com/')]
   for path,host,location in redirects:
    st,h,b=req(p,path,host);assert st==302 and h.get('location')==location,(path,st,h);st,h,b=req(p,location);assert st==200 and b'msn_2003_logo.gif' in b,(location,st,b[:300])
   for url in ('http://go.microsoft.com/fwlink/?LinkId=69158','http://go.microsoft.com/fwlink/?other=LinkId%3D69157','http://go.microsoft.com/other?LinkId=69157','http://notgo.microsoft.com/fwlink/?LinkId=69157','http://go.microsoft.com/fwlink/'):
    st,h,b=req(p,url);assert st==200 and b==b'FALLBACK PROTOWEB' and not h.get('location'),(url,st,h,b[:200])
   # Explicit blocks and mappings remain authoritative for both new routes.
   st,h,b=req(p,'/_api/status');settings=json.loads(b)['settings']
   def save():
    st,h,b=req(p,'/_api/settings',method='POST',data=json.dumps(settings));assert st==200,(st,b[:500])
   def rule(domain,mode,**kw):return dict(domain=domain,mode=mode,era='1998',category='Tests',title='Test',**kw)
   settings['domain_rules']=[rule('auto.search.msn.com','block'),rule('go.microsoft.com','block')];save()
   assert req(p,'http://auto.search.msn.com/')[0]==403
   assert req(p,'http://go.microsoft.com/fwlink/?LinkId=69157')[0]==403
   settings['domain_rules']=[rule('auto.search.msn.com','map',target_domain='mapped.test',upstream_ip=f'127.0.0.1:{s.server_port}'),rule('go.microsoft.com','map',target_domain='mapped.test',upstream_ip=f'127.0.0.1:{s.server_port}')];save()
   for url in ('http://auto.search.msn.com/response.asp?MT=technology','http://go.microsoft.com/fwlink/?LinkId=69157'):
    st,h,b=req(p,url);assert st==200 and b==b'FALLBACK PROTOWEB' and h.get('x-retroweb-source')=='domain-map',(st,h,b[:300])
   settings['domain_rules']=[];settings['emulated_startpages']=['google'];save()
   st,h,b=req(p,'http://auto.search.msn.com/response.asp?MT=technology');assert st==200 and b==b'FALLBACK PROTOWEB',(st,h,b[:300])
   # Hardcoded redirect remains a redirect even when MSN is disabled.
   st,h,b=req(p,'http://go.microsoft.com/fwlink/?LinkId=69157');assert st==302 and h.get('location')=='http://www.msn.com/',(st,h)
  finally:stop(proc,log)
  print('PASS: AutoSearch MT decoding, results, browser-era styling, portal and origin routes, scoped fwlink redirects, unrelated URLs and disabled MSN')
finally:s.shutdown();s.server_close()
