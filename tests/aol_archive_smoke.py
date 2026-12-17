#!/usr/bin/env python3
"""Archive-inspired AOL, local data, and real AOL webmail; offline fixture."""
import html.parser,http.client,json,os,pathlib,re,socket,subprocess,sys,tempfile,time,urllib.parse
class Forms(html.parser.HTMLParser):
 def __init__(self):super().__init__();self.forms=[];self.current=None
 def handle_starttag(self,t,attrs):
  a=dict(attrs)
  if t=='form':self.current={'action':a.get('action'),'method':a.get('method','GET').upper(),'inputs':{}};self.forms.append(self.current)
  if t=='input' and self.current is not None and a.get('name'):self.current['inputs'][a['name']]=a.get('value','')
 def handle_endtag(self,t):
  if t=='form':self.current=None
def form(body,name):
 p=Forms();p.feed(body.decode());return next(f for f in p.forms if name in f['inputs'])
def freeport():
 with socket.socket() as s:s.bind(('127.0.0.1',0));return s.getsockname()[1]
def req(port,path,ua,method='GET',data=None,cookie=None):
 c=http.client.HTTPConnection('127.0.0.1',port,timeout=25);h={'User-Agent':ua,'Connection':'close'}
 if data is not None:data=urllib.parse.urlencode(data);h['Content-Type']='application/x-www-form-urlencoded'
 if cookie:h['Cookie']=cookie
 c.request(method,path,data,h);r=c.getresponse();b=r.read();hdr={k.lower():v for k,v in r.getheaders()};code=r.status;c.close();return code,hdr,b
binary=str(pathlib.Path(sys.argv[1]).resolve());ape='--ape' in sys.argv
with tempfile.TemporaryDirectory(prefix='retroweb-aol-') as tmp:
 root=pathlib.Path(tmp); cache=root/'data/cache';cache.mkdir(parents=True)
 articles=[{'id':'story1','title':'Local & Live Headline','url':'http://example.com/a','source_name':'Local News Feed','category':'World','author':'Reporter','published':'Today','summary':'Current news','body_paragraphs':['Local article body. '*40], 'image_url':None}]
 (cache/'rss_articles.json').write_text(json.dumps(articles));port=freeport();cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{port}"\ndata_dir="{root}/data"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\n')
 log=(root/'log').open('w+');proc=subprocess.Popen((['/bin/sh',binary] if ape else [binary])+['run','-c',str(cfg)],cwd=root,stdout=log,stderr=log,env=dict(os.environ,NO_COLOR='1'))
 try:
  for _ in range(300):
   if proc.poll() is not None:raise RuntimeError((root/'log').read_text(errors='replace'))
   try:socket.create_connection(('127.0.0.1',port),1).close();break
   except OSError:time.sleep(.1)
  else:raise RuntimeError('startup timeout')
  old='Mozilla/4.0 (compatible; MSIE 5.0; Windows 98)';new='Mozilla/4.0 (compatible; MSIE 6.0; Windows NT 5.1)'
  for prefix,portal in [('http://www.aol.com',False),('/_proxy/http://www.aol.com',True)]:
   status,h,raw=req(port,prefix+'/',old);text=raw.decode();assert status==200 and h.get('vary')=='User-Agent'
   for token in ['aol99_logo.gif','aol99_news.gif','Daily Essentials','Web Centers','Shop@AOL.COM','Local &amp; Live Headline','AOL Mail','Weather']:
    assert token in text,(token,text[:1500])
   assert 'aol04_nav.gif' not in text
   status,h,raw=req(port,prefix+'/',new);text=raw.decode();assert status==200 and h.get('vary')=='User-Agent'
   for token in ['aol04_logo.gif','aol04_nav.gif','Way Beyond E-Mail','AOL Members, Sign On','Local &amp; Live Headline','Weather']:
    assert token in text,(token,text[:1500])
   assert 'aol99_logo.gif' not in text
   assert 'my.screenname.aol.com' not in text and 'ads.web.aol.com' not in text
   for navpath in ['/whatis/index.adp','/why_choose_aol.adp','/price_plans/index.adp','/help.adp','/aol_downloads.adp']:
    assert navpath in text,navpath
   for section, expected in [('/whatis/index.adp','Get more from your time online'),('/why_choose_aol.adp','Powerful Security Safeguards'),('/price_plans/index.adp','23.90'),('/help.adp','Quick Answers'),('/aol_downloads.adp','Get the Latest Version')]:
    status,_,section_body=req(port,prefix+section,new); assert status==200 and expected.encode() in section_body,(section,status,section_body[:500])
    assert b'<script' not in section_body.lower()
    for disclaimer in [b'historical aol information',b'historical 2004 prices only',b'these are historical descriptions',b'historical aol help text',b'not available through retroweb']:
     assert disclaimer not in section_body.lower(),(section,disclaimer)
   login=form(raw,'login');weather=form(raw,'city');search=form(raw,'q')
   assert login['method']=='POST' and 'passwd' in login['inputs']
   assert login['action']==('/__retroweb__/webmail/aol/login' if portal else 'http://www.aol.com/netmail/login'),login
   assert weather['method']=='GET' and (weather['inputs']['_target']=='http://www.aol.com/' if portal else weather['action']=='http://www.aol.com/')
   assert search['method']=='GET' and (search['inputs']['_target']=='http://www.google.com/search' if portal else search['action']=='http://www.google.com/search')
   status,_,raw=req(port,prefix+'/?city=Testville',new);assert b'Testville' in raw
   status,_,raw=req(port,prefix+'/news?id=story1',new);assert status==200 and b'Local &amp; Live Headline' in raw and b'Local article body.' in raw
   for asset in ['aol99_logo','aol99_new','aol99_news','aol99_webcenters','aol04_logo','aol04_nav','aol04_help','aol04_signon','aol99_mailbox']:
    status,h,raw=req(port,prefix+'/assets/'+asset+'.gif',new);assert status==200 and raw[:3]==b'GIF',(asset,status)
   base='/__retroweb__/webmail/aol' if portal else 'http://www.aol.com/netmail';u='aolportal' if portal else 'aolproxy'
   status,h,raw=req(port,base+'/signup',new,'POST',{'username':u,'password':'secret123','password2':'secret123','full_name':'Example User'});assert status==200 and b'Congratulations' in raw and b'New Mail' in raw,(status,raw[:500])
   status,h,raw=req(port,login['action'],new,'POST',{'login':u,'passwd':'wrong'});assert status==200 and b'Invalid Sign-In' in raw
   status,h,raw=req(port,login['action'],new,'POST',{'login':u,'passwd':'secret123'});assert status==200 and b'AOL Mail' in raw and b'New Mail' in raw and b'rw_aol_sid=' in h.get('set-cookie','').encode(),(status,h,raw[:800]);cookie=h['set-cookie'].split(';')[0]
   status,_,oldbox=req(port,base+'/inbox',old,cookie=cookie); assert status==200 and b'aol99_mailwordmark.gif' in oldbox and b'aol04_logo.gif' not in oldbox
   status,_,newbox=req(port,base+'/inbox',new,cookie=cookie); assert status==200 and b'aol04_logo.gif' in newbox and b'Mail Folders' in newbox and b'aol99_mailwordmark.gif' not in newbox
   status,h,raw=req(port,base+'/send',new,'POST',{'to':u+'@aol.com','subject':'AOL local test','body':'Hello, local mail!'},cookie);assert status==200 and b'AOL local test' in raw,(status,raw[:2000])
   match=re.search(rb'/read\?sid=[^&]+&amp;uid=(\d+)',raw);assert match,raw[:3000];uid=match.group(1).decode()
   status,_,raw=req(port,base+'/read?uid='+uid,new,cookie=cookie);assert status==200 and b'Hello, local mail!' in raw and b'aol04_logo.gif' in raw and b'show=old' in raw
   status,_,raw=req(port,base+'/inbox?folder=INBOX&show=old',new,cookie=cookie);assert b'AOL local test' in raw
   status,_,raw=req(port,base+'/inbox?folder=INBOX&show=new',new,cookie=cookie);assert b'AOL local test' not in raw
   status,_,raw=req(port,base+'/inbox?folder=Sent',new,cookie=cookie);assert b'AOL local test' in raw
   status,_,raw=req(port,base+'/delete-selected',new,'POST',{'folder':'INBOX','show':'old','select_'+uid:'1','op':'Delete'},cookie);assert status==200 and b'moved to Trash' in raw
  print('PASS: 1999/2004 archived assets and UA layouts, local news/weather/search, signup/login, send/read/old/sent/delete in both proxy modes')
 finally:
  proc.terminate()
  try:proc.wait(timeout=5)
  except subprocess.TimeoutExpired:proc.kill();proc.wait()
  log.close()
