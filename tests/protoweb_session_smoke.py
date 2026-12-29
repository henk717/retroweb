#!/usr/bin/env python3
"""Session/POST/range/download regression through real RetroWeb APE and a fake ProtoWeb.
Usage: python3 tests/protoweb_session_smoke.py PATH_TO_RETROWEB
All traffic is local; fake server records exactly what RetroWeb forwards.
"""
import gzip,hashlib,http.client,json,os,pathlib,socket,socketserver,ssl,subprocess,sys,tempfile,threading,time
binary=str(pathlib.Path(sys.argv[1]).resolve());BIG=(b'0123456789abcdef'*(1024*1024+1900));COMP=gzip.compress(b'encoded payload',mtime=0);records=[]
class Fake(socketserver.BaseRequestHandler):
 def handle(self):
  self.request.settimeout(10);buf=b''
  while b'\r\n\r\n' not in buf:
   x=self.request.recv(65536)
   if not x:return
   buf+=x
  head,body=buf.split(b'\r\n\r\n',1);lines=head.decode('latin1').split('\r\n');method,target,version=lines[0].split(' ');headers={}
  for line in lines[1:]:
   k,v=line.split(':',1);headers[k.lower()]=v.strip()
  length=int(headers.get('content-length','0'))
  while len(body)<length:body+=self.request.recv(length-len(body))
  path='/' + target.split('/',3)[-1];records.append((method,path,headers,body))
  status='200 OK';extra=[];response=b''
  if path=='/start':response=b'start';extra=['Set-Cookie: SID=one; Path=/','Set-Cookie: PREF=two; Path=/','Cache-Control: private']
  elif path=='/step':response=(headers.get('cookie','<none>')+'|'+headers.get('referer','<none>')).encode()
  elif path=='/submit':
   status='201 Created';response=b'post result '+body;extra=['Set-Cookie: NEXT=three; Path=/']
  elif path=='/redirect':status='302 Found';extra=['Location: http://v4.windowsupdaterestored.com/after','Set-Cookie: REDIR=yes; Path=/'];response=b''
  elif path=='/range':status='206 Partial Content';extra=['Content-Range: bytes 2-5/10','Accept-Ranges: bytes'];response=b'2345'
  elif path=='/gzip':response=COMP;extra=['Content-Encoding: gzip','Vary: Accept-Encoding']
  elif path=='/chunk':
   self.request.sendall(b'HTTP/1.1 200 OK\nContent-Type: text/plain\nTransfer-Encoding: chunked\n\n4\r\nWiki\r\n5\r\npedia\r\n0\r\n\r\n');return
  elif path=='/big':response=BIG
  elif path=='/truncated':self.request.sendall(b'HTTP/1.1 200 OK\nContent-Type: application/octet-stream\nContent-Length: 100\n\nshort');return
  elif path=='/conditional':status='304 Not Modified';extra=['ETag: "abc"'];response=b''
  elif path=='/public':response=b'safe-public'
  elif path=='/error-post':status='500 Internal Server Error';response=b'upstream error detail'
  elif path=='/missing-control':status='404 Not Found';response=b''
  else:response=b'unknown'
  h=['HTTP/1.1 '+status,'Content-Type: application/octet-stream','Content-Length: '+str(len(response))]+extra
  self.request.sendall(('\n'.join(h)+'\n\n').encode()+response)
class Server(socketserver.ThreadingTCPServer):allow_reuse_address=True;daemon_threads=True
def port():
 with socket.socket() as s:s.bind(('127.0.0.1',0));return s.getsockname()[1]
def request(p,path,method='GET',body=None,headers=None):
 c=http.client.HTTPConnection('127.0.0.1',p,timeout=30);h={'User-Agent':'Mozilla/4.0 (compatible; MSIE 6.0; Windows NT 5.1)','Connection':'close'};h.update(headers or {});c.request(method,path,body=body,headers=h);r=c.getresponse();data=r.read();all_headers=r.getheaders();c.close();return r.status,all_headers,data
def header(h,key):return [v for k,v in h if k.lower()==key.lower()]
with tempfile.TemporaryDirectory(prefix='retroweb-protoweb-session-') as d:
 root=pathlib.Path(d);server=Server(('127.0.0.1',0),Fake);threading.Thread(target=server.serve_forever,daemon=True).start();p=port()
 cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{p}"\ndata_dir="{root}/data"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\nmodem_profile="unlimited"\npipeline_order=["real_protoweb"]\nprotoweb_proxy="127.0.0.1:{server.server_address[1]}"\n')
 log=(root/'server.log').open('w+');proc=subprocess.Popen(([binary] if pathlib.Path(binary).read_bytes()[:4]==b'\x7fELF' else ['/bin/sh',binary])+['run','-c',str(cfg)],cwd=root,stdout=log,stderr=subprocess.STDOUT,env=dict(os.environ,NO_COLOR='1'))
 try:
  for _ in range(500):
   if proc.poll() is not None:raise RuntimeError((root/'server.log').read_text())
   try:s=socket.create_connection(('127.0.0.1',p),timeout=1);s.close();break
   except OSError:time.sleep(.05)
  else:raise RuntimeError('not ready')
  base='http://v4.windowsupdaterestored.com'
  st,h,b=request(p,base+'/start');assert st==200 and len(header(h,'set-cookie'))==2 and 'private' in header(h,'cache-control') and b==b'start',(st,h,b)
  st,h,b=request(p,base+'/step',headers={'Cookie':'SID=one; PREF=two','Referer':base+'/start','Accept-Language':'nl-NL','Proxy-Authorization':'Basic must-not-leak'});assert st==200 and b==('SID=one; PREF=two|'+base+'/start').encode(),(st,h,b)
  assert records[-1][2]['accept-language']=='nl-NL' and 'proxy-authorization' not in records[-1][2],records[-1]
  st,h,b=request(p,base+'/submit','POST',b'xml=%3Ccatalog%2F%3E',{'Cookie':'SID=one; PREF=two','Content-Type':'application/x-www-form-urlencoded','Referer':base+'/start'});assert st==201 and b==b'post result xml=%3Ccatalog%2F%3E' and header(h,'set-cookie')==['NEXT=three; Path=/'],(st,h,b)
  assert records[-1][0]=='POST' and records[-1][2]['content-type']=='application/x-www-form-urlencoded' and records[-1][3]==b'xml=%3Ccatalog%2F%3E',records[-1]
  # CONNECT interception uses the same session/POST machinery.
  sock=socket.create_connection(('127.0.0.1',p),timeout=10);sock.sendall(b'CONNECT v4.windowsupdaterestored.com:443 HTTP/1.1\r\nHost: v4.windowsupdaterestored.com:443\r\n\r\n')
  connect=b''
  while not connect.endswith(b'\r\n\r\n'):connect+=sock.recv(1)
  assert b' 200 ' in connect,connect
  tls=ssl._create_unverified_context().wrap_socket(sock,server_hostname='v4.windowsupdaterestored.com')
  payload=b'xml=tls';tls.sendall(b'POST /submit HTTP/1.0\r\nHost: v4.windowsupdaterestored.com\r\nUser-Agent: MSIE 6 Windows NT 5.1\r\nCookie: SID=one\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: 7\r\nConnection: close\r\n\r\n'+payload)
  raw=b''
  while True:
   chunk=tls.recv(65536)
   if not chunk:break
   raw+=chunk
  tls.close();head,body=raw.split(b'\r\n\r\n',1);assert head.startswith(b'HTTP/1.0 201 ') and b'Set-Cookie: NEXT=three' in head and body==b'post result '+payload,(head,body)
  assert records[-1][2]['cookie']=='SID=one',records[-1]
  st,h,b=request(p,base+'/error-post','POST',b'a=1');assert st==500 and b==b'upstream error detail',(st,h,b)
  st,h,b=request(p,base+'/missing-control');assert st==404 and b==b'' and header(h,'x-retroweb-source')==['real-protoweb'],(st,h,b)
  st,h,b=request(p,'http://other.example.test/missing-control');assert st==404 and header(h,'x-retroweb-source')==['error'],(st,h,b)
  st,h,b=request(p,base+'/redirect','POST',b'a=1');assert st==302 and header(h,'set-cookie')==['REDIR=yes; Path=/'] and header(h,'location')==[base+'/after'],(st,h,b)
  st,h,b=request(p,base+'/range',headers={'Range':'bytes=2-5'});assert st==206 and b==b'2345' and header(h,'content-range')==['bytes 2-5/10'] and records[-1][2]['range']=='bytes=2-5',(st,h,b)
  st,h,b=request(p,base+'/gzip',headers={'Accept-Encoding':'gzip'});assert st==200 and b==COMP and header(h,'content-encoding')==['gzip'] and gzip.decompress(b)==b'encoded payload',(st,h,b)
  st,h,b=request(p,base+'/chunk');assert st==200 and b==b'Wikipedia' and not header(h,'transfer-encoding'),(st,h,b)
  st,h,b=request(p,base+'/conditional',headers={'If-None-Match':'"abc"'});assert st==304 and not b and records[-1][2]['if-none-match']=='"abc"',(st,h,b)
  st,h,b=request(p,base+'/big');assert st==200 and hashlib.sha256(b).digest()==hashlib.sha256(BIG).digest(),(st,h,len(b))
  st,h,b=request(p,base+'/truncated');assert st!=200,(st,h,b)
  st,h,b=request(p,'/_proxy/'+base+'/step',headers={'Cookie':'SID=secret; rw_era=2002','Referer':'http://127.0.0.1/studio'});assert st==200 and b==b'<none>|<none>',(st,h,b)
  st,h,b=request(p,'/_proxy/'+base+'/start');assert st==200 and not header(h,'set-cookie'),(st,h,b)
  st,h,b=request(p,base+'/public');assert st==200 and b==b'safe-public'
  server.shutdown();server.server_close()
  st,h,b=request(p,base+'/public');assert st==200 and b==b'safe-public' and header(h,'x-retroweb-source')==['protoweb-cache'],(st,h,b)
  st,h,b=request(p,base+'/public',headers={'Cookie':'SID=one'});assert st==200 and b==b'safe-public' and header(h,'x-retroweb-source')==['protoweb-cache'] and not header(h,'set-cookie'),(st,h,b)
  for path,headers in [('/start',{}),('/public',{'Range':'bytes=0-2'}),('/big',{})]:
   st,h,b=request(p,base+path,headers=headers);assert st!=200,(path,st,h,b[:100])
  st,h,b=request(p,base+'/submit','POST',b'a=1');assert st==502,(st,h,b)
  print('PASS: cookies, sessions, POST/body/errors/redirect cookies, range, gzip, chunked, 17MB file, truncated rejection, portal isolation, safe cache')
 finally:
  proc.terminate()
  try:proc.wait(timeout=5)
  except subprocess.TimeoutExpired:proc.kill();proc.wait()
  log.close()
