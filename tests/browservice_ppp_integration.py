#!/usr/bin/env python3
"""Actual PPP transparent-listener viewport, real browser backend and client.
No historical IE engine is emulated; Chromium uses the served Win3.11 shell.
Requires Python Pillow and Node Playwright with a Chromium executable.
"""
import base64,http.client,http.server,os,pathlib,random,re,signal,socket,subprocess,sys,tempfile,threading,time,urllib.parse
binary=str(pathlib.Path(sys.argv[1]).resolve());browser=str(pathlib.Path(sys.argv[2]).resolve());hits=[];stats={'frame':0,'patch':0};small=os.environ.get('BV_SMALL_CHANGE')=='1';rate=int(os.environ.get('BV_IMAGE_RATE','0'));rate_lock=threading.Lock();rate_next=[0.0]
class Server(http.server.ThreadingHTTPServer):daemon_threads=True
class Fixture(http.server.BaseHTTPRequestHandler):
 def log_message(self,*a):pass
 def do_GET(self):
  hits.append(self.path)
  if small:
   rng=random.Random(10);rects=[]
   for y in range(0,480,8):
    for x in range(0,640,8):rects.append('<rect x="%d" y="%d" width="8" height="8" fill="#%06x"/>'%(x,y,rng.randrange(0x1000000)))
   svg=('<svg xmlns="http://www.w3.org/2000/svg" width="640" height="480">'+''.join(rects)+'</svg>').encode()
   bg=base64.b64encode(svg).decode()
   body=('''<!doctype html><title>Ready</title><body style="margin:0;background-image:url(data:image/svg+xml;base64,'''+bg+''')"><button style="width:200px;height:100px" onclick="this.style.background='#ff3300';fetch('/clicked')">Click</button><button style="position:absolute;left:250px;top:150px;width:90px;height:55px" onclick="this.style.background='#00bb00';fetch('/clicked2')">Second</button></body>''').encode()
  else: body=b'''<!doctype html><title>Ready</title><body style="margin:0"><button style="width:200px;height:100px" onclick="document.body.style.background='#2244ee';this.style.background='#ff3300';fetch('/clicked')">Click</button><button style="position:absolute;left:250px;top:150px;width:90px;height:55px" onclick="this.style.background='#00bb00';fetch('/clicked2')">Second</button></body>'''
  self.send_response(200);self.send_header('Content-Length',str(len(body)));self.end_headers();self.wfile.write(body)
def get(port,path,ua=None):
 c=http.client.HTTPConnection('127.0.0.1',port,timeout=35);h={'Host':'example.test:88','Connection':'close'}
 if ua:h['User-Agent']=ua
 c.request('GET',path,headers=h);r=c.getresponse();body=r.read();headers=dict((k.lower(),v) for k,v in r.getheaders());status=r.status;c.close();return status,headers,body
with tempfile.TemporaryDirectory(prefix='rw-ppp-browser-') as tmp:
 root=pathlib.Path(tmp);fixture=Server(('127.0.0.1',0),Fixture);threading.Thread(target=fixture.serve_forever,daemon=True).start()
 with socket.socket() as s:s.bind(('127.0.0.1',0));port=s.getsockname()[1]
 cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{port}"\ndata_dir="{root}/data"\nmail_enabled=false\nbrowservice_enabled=true\nrss_feeds=[]\n');log=(root/'log').open('w+')
 runner=[binary] if pathlib.Path(binary).read_bytes()[:4]==b'\x7fELF' else ['/bin/sh',binary]
 proc=subprocess.Popen(runner+['run','-c',str(cfg)],cwd=root,stdout=log,stderr=log,start_new_session=True,env=dict(os.environ,NO_COLOR='1',RETROWEB_BROWSER_BIN=browser))
 try:
  ppp=None
  for _ in range(500):
   if proc.poll() is not None:raise RuntimeError((root/'log').read_text())
   m=re.search(r'Transparent HTTP Capture\s*:\s*127\.0\.0\.1:(\d+)',(root/'log').read_text())
   if m:ppp=int(m.group(1));break
   time.sleep(.05)
  assert ppp,'PPP listener not available'
  class Bridge(http.server.BaseHTTPRequestHandler):
   def log_message(self,*a):pass
   def do_GET(self):
    if self.path=='/__start_edits' and small:
     stats['frame']+=stats['patch']
     stats['patch']=0
     self.send_response(204);self.end_headers();return
    if self.path=='/__fixture_hits':
     body='\n'.join(hits).encode();self.send_response(200);self.send_header('Content-Length',str(len(body)));self.end_headers();self.wfile.write(body);return
    if self.path=='/':
     status,headers,body=get(ppp,'/','Mozilla/4.0 (compatible; MSIE 5.0; Windows 98)' if os.environ.get('BV_WIN98')=='1' else 'Mozilla/4.0 (compatible; MSIE 5.0; Windows 3.1)');assert b'function bvPppManifest(' in body
     body=body.replace(b'http://example.test:88/__bv__',b'/__bv__')
    else:
     p=urllib.parse.urlsplit(self.path);q=urllib.parse.parse_qsl(p.query,keep_blank_values=True);q=[(k,('http://127.0.0.1:%d/'%fixture.server_port) if k=='u' else v) for k,v in q]
     if p.path.endswith('/patch.jpg'):time.sleep(.2)
     try:status,headers,body=get(ppp,p.path+'?'+urllib.parse.urlencode(q))
     except (OSError,http.client.HTTPException):return
    if self.path.startswith('/__bv__/frame.jpg') and status==200:stats['frame']+=len(body)
    if self.path.startswith('/__bv__/patch.jpg') and status==200:stats['patch']+=len(body)
    self.send_response(status);self.send_header('Content-Type',headers.get('content-type','text/plain'));self.send_header('Cache-Control','no-store');self.send_header('Content-Length',str(len(body)));self.end_headers()
    try:
     if rate and (self.path.startswith('/__bv__/frame.jpg') or self.path.startswith('/__bv__/patch.jpg')):
      for i in range(0,len(body),512):
       chunk=body[i:i+512]
       with rate_lock:
        now=time.monotonic();deadline=max(now,rate_next[0])+len(chunk)/rate;rate_next[0]=deadline
       time.sleep(max(0,deadline-time.monotonic()));self.wfile.write(chunk);self.wfile.flush()
     else:self.wfile.write(body)
    except (ConnectionError,BrokenPipeError):pass
  bridge=Server(('127.0.0.1',0),Bridge);threading.Thread(target=bridge.serve_forever,daemon=True).start()
  try:
   env=dict(os.environ,BV_SCREENSHOT_AFTER=str(root/'after.png'))
   subprocess.run(['node',str(pathlib.Path(__file__).with_name('browservice_ppp_browser_test.js')),f'http://127.0.0.1:{bridge.server_port}/',browser],check=True,timeout=120,env=env)
   from PIL import Image
   picture=Image.open(root/'after.png').convert('RGB')
   red=picture.getpixel((30,30));assert red[0]>180 and red[0]>red[1]*2 and red[0]>red[2]*2,('missing red button',red)
   green=picture.getpixel((280,170));assert green[1]>100 and green[1]>green[0]*2 and green[1]>green[2]*2,('missing green button',green)
   if not small:
    blue=picture.getpixel((500,300));assert blue[2]>180 and blue[2]>blue[0]*2 and blue[2]>blue[1]*2,('missing full-frame background',blue)
   if small:
    assert 0<stats['patch']<stats['frame'],stats
    print('PASS: small-change payload: full baseline %d bytes; changed regions %d bytes'%(stats['frame'],stats['patch']))
  finally:bridge.shutdown();bridge.server_close()
 finally:
  try:os.killpg(proc.pid,signal.SIGTERM)
  except ProcessLookupError:pass
  try:proc.wait(timeout=10)
  except subprocess.TimeoutExpired:os.killpg(proc.pid,signal.SIGKILL);proc.wait()
  fixture.shutdown();fixture.server_close();log.close()
