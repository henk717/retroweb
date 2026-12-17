#!/usr/bin/env python3
"""AIM Today and in-client HTML banner: real HTTP endpoints, no AOL dependencies."""
import html.parser,http.client,json,os,pathlib,re,socket,subprocess,sys,tempfile,time,urllib.parse
class Links(html.parser.HTMLParser):
 def __init__(self):super().__init__();self.images=[];self.anchors=[];self.forms=[]
 def handle_starttag(self,tag,attrs):
  a=dict(attrs)
  if tag=='img':self.images.append(a)
  elif tag=='a':self.anchors.append(a)
  elif tag=='form':self.forms.append(a)
def freeport():
 with socket.socket() as s:s.bind(('127.0.0.1',0));return s.getsockname()[1]
def req(port,path,method='GET',host=None):
 c=http.client.HTTPConnection('127.0.0.1',port,timeout=30);headers={'User-Agent':'Mozilla/4.0 (compatible; MSIE 6.0; Windows NT 5.1)','Connection':'close'}
 if host:headers['Host']=host
 c.request(method,path,headers=headers);r=c.getresponse();data=r.read();h={k.lower():v for k,v in r.getheaders()};status=r.status;c.close();return status,h,data
binary=str(pathlib.Path(sys.argv[1]).resolve());runner=['/bin/sh',binary] if binary.endswith('.com') else [binary]
with tempfile.TemporaryDirectory(prefix='aimtoday-') as tmp:
 root=pathlib.Path(tmp);cache=root/'data/cache';cache.mkdir(parents=True)
 (cache/'rss_articles.json').write_text(json.dumps([{'id':'news1','title':'Test & Current Headline','url':'http://example.com/news','source_name':'Test News','category':'World','author':'Reporter','published':'Today','summary':'Local story','body_paragraphs':['Test story text. '*40], 'image_url':None}]))
 port=freeport();cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{port}"\ndata_dir="{root}/data"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\n')
 log=(root/'log').open('w+');p=subprocess.Popen(runner+['run','-c',str(cfg)],cwd=root,stdout=log,stderr=log,env=dict(os.environ,NO_COLOR='1'))
 try:
  for i in range(300):
   if p.poll() is not None:raise RuntimeError((root/'log').read_text())
   try:socket.create_connection(('127.0.0.1',port),.2).close();break
   except OSError:time.sleep(.1)
  else:raise RuntimeError('startup timeout')
  today='http://aimtoday.aol.com/today/aimtoday.adp';banner='http://www.aim.com/redirects/inclient/AIM_UAC.adp'
  for prefix in ['', '/_proxy/']:
   status,h,body=req(port,prefix+today+'?product=9&SN=%3Cscript%3Ebad%3C%2Fscript%3E&city=Testville');text=body.decode()
   assert status==200 and h['content-type'].startswith('text/html'),(status,h,text[:500])
   for token in ['AIM Today','Test &amp; Current Headline','Weather','Testville','AOL Mail','Search the Web']:assert token in text,token
   assert '<script' not in text.lower() and 'SN=' not in text and 'web.archive.org' not in text and 'ads.web.aol.com' not in text
   links=Links();links.feed(text);assert len(links.images)==1 and len(links.forms)==1
   img=links.images[0]['src'];assert img.startswith(prefix+'http://aimtoday.aol.com/'),img
   st,headers,gif=req(port,img);assert st==200 and headers['content-type']=='image/gif' and gif[:3]==b'GIF' and len(gif)>100
   assert any('/news?id=news1' in x.get('href','') for x in links.anchors),links.anchors
   assert all(x.get('target')=='_blank' for x in links.anchors),links.anchors
   assert 'target' not in links.forms[0],links.forms
   assert links.forms[0]['action']==('/_go' if prefix else today),links.forms
   status,h,body=req(port,prefix+banner+'?magic=123&width=120&height=90&sn=secret');text=body.decode();links=Links();links.feed(text)
   assert status==200 and h['content-type'].startswith('text/html') and 'RetroWeb' in text and 'secret' not in text and 'atwola' not in text and '<script' not in text.lower()
   assert links.images[0]['width']=='120' and links.images[0]['height']=='60',links.images
   st,headers,gif=req(port,links.images[0]['src']);assert st==200 and headers['content-type']=='image/gif' and gif[:3]==b'GIF'
   assert links.anchors[0]['href']==prefix+'http://www.retroweb.org/' and links.anchors[0]['target']=='_blank'
   st,h,body=req(port,prefix+banner+'?width=80&height=20');assert st==200 and b'width="40" height="20"' in body
   st,h,body=req(port,prefix+banner,'HEAD');assert st==200 and not body
  print('PASS: AIM Today dynamic news/weather and local assets, banner dimensions, queries and HTML in both proxy modes')
 finally:
  p.terminate()
  try:p.wait(timeout=5)
  except subprocess.TimeoutExpired:p.kill();p.wait()
  log.close()
  if sys.exc_info()[0]:print((root/'log').read_text(errors='replace')[-6000:],file=sys.stderr)
