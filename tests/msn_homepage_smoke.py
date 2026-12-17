#!/usr/bin/env python3
"""MSN homepage/search/article and real Hotmail login in both access modes."""
import http.client, json, os, pathlib, re, socket, subprocess, sys, tempfile, time, urllib.parse
from html.parser import HTMLParser

def port():
    s=socket.socket(); s.bind(('127.0.0.1',0)); p=s.getsockname()[1]; s.close(); return p

def request(p,path,method='GET',data=None,cookie=None):
    c=http.client.HTTPConnection('127.0.0.1',p,timeout=20)
    hdr={'Host':'www.msn.com','User-Agent':'Mozilla/4.0 (compatible; MSIE 5.0; Windows 98)'}
    if data is not None: data=urllib.parse.urlencode(data); hdr['Content-Type']='application/x-www-form-urlencoded'
    if cookie: hdr['Cookie']=cookie
    c.request(method,path,body=data,headers=hdr)
    r=c.getresponse(); body=r.read(); status=r.status; ct=r.getheader('Content-Type',''); cookie=r.getheader('Set-Cookie',''); c.close()
    return status,ct,body,cookie

class Forms(HTMLParser):
    def __init__(self): super().__init__(); self.forms=[]; self.current=None
    def handle_starttag(self,tag,attrs):
        attrs=dict(attrs)
        if tag=='form': self.current={'action':attrs.get('action'), 'method':attrs.get('method','GET').upper(),'inputs':{}};self.forms.append(self.current)
        elif tag=='input' and self.current and attrs.get('name'):self.current['inputs'][attrs['name']]=attrs.get('value','')
    def handle_endtag(self,tag):
        if tag=='form': self.current=None

def form(raw,field):
    parser=Forms();parser.feed(raw.decode('utf8'));return next(f for f in parser.forms if field in f['inputs'])

binary=str(pathlib.Path(sys.argv[1]).resolve()); ape='--ape' in sys.argv
with tempfile.TemporaryDirectory(prefix='retroweb-msn-') as d:
    root=pathlib.Path(d); data=root/'data'; cache=data/'cache'; cache.mkdir(parents=True)
    articles=[{'id':'headline-a','title':'A real & live headline','url':'http://example.com/a','source_name':'RSS Example','category':'World & News','author':'Reporter','published':'Today','summary':'A live & local summary','body_paragraphs':['One paragraph '*50], 'image_url':'http://127.0.0.1/secret.png'},
              {'id':'headline-b','title':'A second headline','url':'http://example.com/b','source_name':'Second Feed','category':'Technology','author':'Reporter','published':'Today','summary':'Second summary','body_paragraphs':['Body '*120]}]
    (cache/'rss_articles.json').write_text(json.dumps(articles)); p=port()
    cfg=root/'config.toml'; cfg.write_text(f'listen="127.0.0.1:{p}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\n')
    with (root/'server.log').open('w+') as log:
        proc=subprocess.Popen((['/bin/sh',binary] if ape else [binary])+['run','-c',str(cfg)],cwd=root,stdout=log,stderr=subprocess.STDOUT,env=dict(os.environ,NO_COLOR='1'))
        try:
            for i in range(300):
                if proc.poll() is not None: raise RuntimeError((root/'server.log').read_text(errors='replace'))
                try: s=socket.create_connection(('127.0.0.1',p),timeout=.2);s.close();break
                except OSError: time.sleep(.1)
            else: raise RuntimeError('server not ready')
            for mode,prefix in [('proxy','http://www.msn.com'),('portal','/_proxy/http://www.msn.com')]:
                status,ct,raw,_=request(p,prefix+'/'); body=raw.decode('utf8')
                assert status==200,(status,body[:300])
                for part in ['Welcome to MSN.com','MESSAGE CENTER','Today on MSN','World &amp; News','A real &amp; live headline','A second headline','news-image.gif?id=headline-a','msn_2000_logo.gif','Hotmail','Weather','Shopping','Money','People &amp; Chat','Computing &amp; Web']:
                    assert part in body,(part,body[:2000])
                now=time.localtime(); assert time.strftime('%B',now).upper() in body and f'>{now.tm_mday}</b>' in body
                assert 'http://127.0.0.1/secret.png' not in body
                login=form(raw,'login'); search=form(raw,'q')
                assert login['method']=='POST' and 'passwd' in login['inputs']
                assert login['action']==('http://www.hotmail.com/login' if mode=='proxy' else '/__retroweb__/webmail/hotmail/login'), login
                assert search['method']=='GET'
                assert ('search.msn.com/results.asp' in search['action'] if mode=='proxy' else search['inputs'].get('_target')=='http://search.msn.com/results.asp')
                if mode=='portal':
                    query=urllib.parse.urlencode({'_target':search['inputs']['_target'],'q':'second'})
                    conn=http.client.HTTPConnection('127.0.0.1',p,timeout=10)
                    conn.request('GET',search['action']+'?'+query); response=conn.getresponse(); location=response.getheader('Location'); response.read(); conn.close()
                    assert response.status in (301,302,303) and location=='/_proxy/http://search.msn.com/results.asp?q=second',(response.status,location)
                    status,ct,raw,_=request(p,location); assert status==200 and b'A second headline' in raw
                search_url=('http://search.msn.com/results.asp?q=second' if mode=='proxy' else '/_proxy/http://search.msn.com/results.asp?q=second')
                status,ct,raw,_=request(p,search_url); assert status==200 and b'MSN Search' in raw and b'A second headline' in raw and b'Google! Search' not in raw, raw[:1000]
                searchhome=('http://search.msn.com/' if mode=='proxy' else '/_proxy/http://search.msn.com/')
                status,ct,raw,_=request(p,searchhome);assert status==200 and b'MSN Search' in raw and b'Web Directory' in raw
                status,ct,raw,_=request(p,prefix+'/assets/msn_2000_logo.gif'); assert status==200 and ct.startswith('image/gif') and raw[:3]==b'GIF'
                status,ct,raw,_=request(p,prefix+'/article?id=headline-a'); assert status==200 and b'A real &amp; live headline' in raw and b'news-image.gif?id=headline-a' in raw and b'MSN NEWS' in raw and b'RSS Example' in raw
                status,ct,raw,_=request(p,prefix+'/?cat=Technology'); assert status==200 and b'A second headline' in raw and b'A real &amp; live headline' not in raw
                status,ct,raw,_=request(p,prefix+'/news-image.gif?id=headline-a'); assert status==404, status
                status,ct,raw,_=request(p,prefix+'/news-image.gif?id=missing'); assert status==404,status
                signup=('http://www.hotmail.com/signup' if mode=='proxy' else '/__retroweb__/webmail/hotmail/signup')
                username='test'+mode
                status,ct,raw,_=request(p,signup,'POST',{'username':username,'password':'secret123','password2':'secret123','full_name':'MSN User'}); assert status==200 and b'INBOX' in raw.upper() and b'Congratulations' in raw,(status,raw[:1000])
                status,ct,raw,_=request(p,login['action'],'POST',{'login':username,'passwd':'wrong'}); assert status==200 and b'Invalid Sign-In' in raw
                status,ct,raw,cookie=request(p,login['action'],'POST',{'login':username,'passwd':'secret123'}); assert status==302 and b'/inbox?sid=' in raw and 'rw_hm_sid=' in cookie,(status,cookie,raw[:1000])
                inbox=('http://www.hotmail.com/inbox' if mode=='proxy' else '/__retroweb__/webmail/hotmail/inbox')
                status,ct,raw,_=request(p,inbox,cookie=cookie.split(';')[0]); assert status==200 and b'INBOX' in raw.upper() and username.encode() in raw
            print('PASS: homepage/date, MSN Search, article theme, live feeds, images, signup + successful/failed sign-in and session in both modes')
        finally:
            proc.terminate()
            try:proc.wait(timeout=5)
            except subprocess.TimeoutExpired:proc.kill();proc.wait()
