#!/usr/bin/env python3
"""Adaptive MSN homepage, independent client UAs, live data and real sign-in."""
import html.parser, http.client, json, os, pathlib, re, socket, subprocess, sys, tempfile, time, urllib.parse

def port():
    s=socket.socket();s.bind(('127.0.0.1',0));p=s.getsockname()[1];s.close();return p

class Forms(html.parser.HTMLParser):
    def __init__(self):super().__init__();self.forms=[];self.current=None
    def handle_starttag(self,tag,attrs):
        attrs=dict(attrs)
        if tag=='form': self.current={'action':attrs.get('action'),'method':attrs.get('method','GET').upper(),'inputs':{}};self.forms.append(self.current)
        elif tag=='input' and self.current is not None and attrs.get('name'): self.current['inputs'][attrs['name']]=attrs.get('value','')
    def handle_endtag(self,tag):
        if tag=='form':self.current=None

def req(port,path,ua=None,method='GET',data=None,cookie=None,host='www.msn.com'):
    c=http.client.HTTPConnection('127.0.0.1',port,timeout=25)
    h={'Host':host}
    if ua is not None:h['User-Agent']=ua
    if data is not None:data=urllib.parse.urlencode(data);h['Content-Type']='application/x-www-form-urlencoded'
    if cookie:h['Cookie']=cookie
    c.request(method,path,body=data,headers=h);r=c.getresponse();body=r.read();headers=dict(r.getheaders());code=r.status;c.close();return code,headers,body

def find_form(body,name):
    p=Forms();p.feed(body.decode());return next(x for x in p.forms if name in x['inputs'])

binary=str(pathlib.Path(sys.argv[1]).resolve()); ape='--ape' in sys.argv
with tempfile.TemporaryDirectory(prefix='retroweb-msn2003-') as tmp:
    root=pathlib.Path(tmp); cache=root/'data/cache';cache.mkdir(parents=True)
    articles=[{'id':'a','title':'A live headline','url':'http://example.com/a','source_name':'Example News','category':'World','author':'Reporter','published':'Today','summary':'Current story summary','body_paragraphs':['Body paragraph. '*50],'image_url':'http://127.0.0.1/secret.png'}, {'id':'b','title':'Other technology headline','url':'http://example.com/b','source_name':'Tech Feed','category':'Technology','author':'Reporter','published':'Today','summary':'Tech news','body_paragraphs':['Tech details '*55]}]
    (cache/'rss_articles.json').write_text(json.dumps(articles)); p=port();config=root/'config.toml';config.write_text(f'listen="127.0.0.1:{p}"\ndata_dir="{root}/data"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\n')
    log=root/'server.log';f=log.open('w+')
    proc=subprocess.Popen((['/bin/sh',binary] if ape else [binary])+['run','-c',str(config)],cwd=root,stdout=f,stderr=subprocess.STDOUT,env=dict(os.environ,NO_COLOR='1'))
    try:
        for _ in range(300):
            if proc.poll() is not None:raise RuntimeError(log.read_text(errors='replace'))
            try:s=socket.create_connection(('127.0.0.1',p),timeout=.2);s.close();break
            except OSError:time.sleep(.1)
        else:raise RuntimeError('no server')
        xp='Mozilla/4.0 (compatible; MSIE 6.0; Windows NT 5.1)'
        ua_old=['Mozilla/4.0 (compatible; MSIE 5.0; Windows 98)','Mozilla/4.0 (compatible; MSIE 5.5; Windows NT 5.0)','Mozilla/5.0 (X11; Linux x86_64)', '']
        ua_new=[xp,'Mozilla/4.0 (compatible; MSIE 6.0; Windows NT 5.2; Win64; x64)','Mozilla/5.0 (Windows NT 6.1; Trident/7.0)','Mozilla/5.0 (Windows NT 10.0; Win64; x64)']
        redirect_path='/isapi/redir.dll?prd=ie&pver=6&ar=msnhome'
        for path,host,location in [('http://www.microsoft.com'+redirect_path,'www.microsoft.com','http://www.msn.com/'), ('/_proxy/http://www.microsoft.com'+redirect_path,'localhost','/_proxy/http://www.msn.com/'), (redirect_path,'www.microsoft.com','http://www.msn.com/'), ('http://www.microsoft.com/isapi/redir.dll?ar=msnhome&other=1','www.microsoft.com','http://www.msn.com/')]:
            status,h,raw=req(p,path,xp,host=host);assert status==302 and h.get('Location')==location,(path,status,h)
            status,_,raw=req(p,location,xp);assert status==200 and b'msn_2003_logo.gif' in raw
        for prefix,portal in [('http://www.msn.com',False),('/_proxy/http://www.msn.com',True)]:
            for ua in ua_old+ua_new:
                status,h,raw=req(p,prefix+'/',ua);assert status==200; text=raw.decode();assert h.get('Vary')=='User-Agent',h
                assert 'archived' not in text.lower() and 'Prodigy' not in text and 'MindSpring' not in text and 'RetroWeb Emulated Startpages' not in text
                if ua in ua_new:
                    for part in ['msn_2003_logo.gif','MSN Channels','MSN Top Headlines','Search the Web:','A live headline','Other technology headline','Hotmail Sign In','News Feeds','Weather']:
                        assert part in text,(ua,part,text[:1000])
                    assert 'msn_2000_logo.gif' not in text
                    assert '<b>My MSN</b>' not in text
                    header=re.search(r'<table id="msn2003-tabs".*?</table>', text, re.S).group(0)
                    assert '<tr valign="middle">' in header
                    assert re.search(r'<td width="75" height="40" align="center" valign="middle"[^>]*>.*?id="msn2003-hotmail-tab"',header,re.S)
                    target='/__retroweb__/webmail/hotmail' if portal else 'http://www.hotmail.com/'
                    assert f'id="msn2003-hotmail-tab" href="{target}"' in header
                    assert re.search(r'<td width="67"[^>]*>.*?Sign in with your .NET Passport.*?</td><td width="329"[^>]*valign="middle"',header,re.S)
                    now=time.localtime();assert time.strftime('%A, %b',now)+' '+str(now.tm_mday) in text
                    login=find_form(raw,'login');search=find_form(raw,'q')
                    assert login['method']=='POST' and 'passwd' in login['inputs']
                    assert login['action']==('/__retroweb__/webmail/hotmail/login' if portal else 'http://www.hotmail.com/login')
                    assert search['method']=='GET' and (search['inputs'].get('_target')=='http://search.msn.com/results.asp' if portal else search['action']=='http://search.msn.com/results.asp')
                else:
                    assert 'msn_2000_logo.gif' in text and 'MESSAGE CENTER' in text and 'msn_2003_logo.gif' not in text,(ua,text[:1000])
            target='/__retroweb__/webmail/hotmail' if portal else 'http://www.hotmail.com/'
            status,h,raw=req(p,target,xp); assert status==200 and b'Hotmail Member Sign-In' in raw
            for asset in ['msn_2003_logo','msn2003_tab-front_on','msn2003_hs1','msn2003_banner']:
                status,h,raw=req(p,prefix+'/assets/'+asset+'.gif',xp);assert status==200 and raw[:3]==b'GIF',(asset,status)
            status,h,raw=req(p,prefix+'/?cat=Technology',xp);assert status==200 and b'Other technology headline' in raw and b'A live headline' not in raw
            for ua,is_new in [(xp,True),(ua_new[-1],True),(ua_old[0],False),(ua_old[1],False)]:
                status,h,raw=req(p,prefix+'/article?id=a',ua)
                assert status==200 and b'A live headline' in raw and b'news-image.gif?id=a' in raw and b'Example News' in raw and b'Body paragraph.' in raw and h.get('Vary')=='User-Agent'
                if is_new:
                    assert b'<b>Also on MSN</b>' in raw and b'msn_search03_msn.gif' in raw and b'msn_2000_logo.gif' not in raw
                else:
                    assert b'msn_2000_logo.gif' in raw and b'<b>Also on MSN</b>' not in raw
                search_prefix='/_proxy/http://search.msn.com' if portal else 'http://search.msn.com'
                status,h,raw=req(p,search_prefix+'/',ua);assert status==200 and h.get('Vary')=='User-Agent' and b'Web Directory' in raw
                assert (b'msn_search03_logo.gif' in raw)==is_new
                status,h,raw=req(p,search_prefix+'/results.asp?q=technology',ua);assert status==200 and h.get('Vary')=='User-Agent' and b'Other technology headline' in raw
                assert (b'msn_search03_logo.gif' in raw)==is_new
                sf=find_form(raw,'q');assert sf['method']=='GET' and (sf['inputs'].get('_target')=='http://search.msn.com/results.asp' if portal else sf['action']=='http://search.msn.com/results.asp')
            for asset in ['msn_search03_msn','msn_search03_logo','msn_search03_fin','msn_search03_end','msn_search03_glass']:
                status,h,raw=req(p,prefix+'/assets/'+asset+'.gif',xp);assert status==200 and raw[:3]==b'GIF',(asset,status)
            status,h,raw=req(p,prefix+'/news-image.gif?id=a',xp);assert status==404
            signup='/__retroweb__/webmail/hotmail/signup' if portal else 'http://www.hotmail.com/signup'; login='/__retroweb__/webmail/hotmail/login' if portal else 'http://www.hotmail.com/login';username='xpportal' if portal else 'xpproxy'
            status,h,raw=req(p,signup,xp,'POST',{'username':username,'password':'secret123','password2':'secret123','full_name':'XP User'});assert status==200 and b'Congratulations' in raw
            status,h,raw=req(p,login,xp,'POST',{'login':username,'passwd':'wrong'});assert b'Invalid Sign-In' in raw
            status,h,raw=req(p,login,xp,'POST',{'login':username,'passwd':'secret123'});assert status==302 and '/inbox?sid=' in h.get('Location','') and 'rw_hm_sid=' in h.get('Set-Cookie',''); status,h,raw=req(p,h['Location'],xp);assert status==200 and b'INBOX' in raw.upper() and username.encode() in raw
        print('PASS: era-specific homepage/search/results/articles, live stories and images, XP/Win10 and Win98/2000, Hotmail and both modes')
    finally:
        proc.terminate()
        try:proc.wait(timeout=5)
        except subprocess.TimeoutExpired:proc.kill();proc.wait()
        f.close()
