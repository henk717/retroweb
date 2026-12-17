#!/usr/bin/env python3
"""Live test of direct raw HTTPS and HTTPS interception against example.com.
Usage: python3 tests/raw_domain_https_live_smoke.py PATH_TO_RETROWEB
Requires public DNS/HTTPS and explicitly uses an unverified local test client
for RetroWeb's ephemeral interception certificate. No credentials are sent.
"""
import http.client,json,os,pathlib,socket,ssl,subprocess,sys,tempfile,time
binary=str(pathlib.Path(sys.argv[1]).resolve())
with tempfile.TemporaryDirectory(prefix='retroweb-raw-https-') as d:
 root=pathlib.Path(d)
 with socket.socket() as s:s.bind(('127.0.0.1',0));p=s.getsockname()[1]
 cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{p}"\ndata_dir="{root}/data"\nmail_enabled=false\nrss_feeds=[]\nmodem_profile="unlimited"\npipeline_order=["browservice"]\n')
 log=(root/'log').open('w+');proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(cfg)],cwd=root,stdout=log,stderr=subprocess.STDOUT,env=dict(os.environ,NO_COLOR='1'))
 try:
  for _ in range(500):
   if proc.poll() is not None:raise RuntimeError((root/'log').read_text())
   try:s=socket.create_connection(('127.0.0.1',p),1);s.close();break
   except OSError:time.sleep(.05)
  else:raise RuntimeError('startup timed out')
  def request(path,method='GET',body=None):
   c=http.client.HTTPConnection('127.0.0.1',p,timeout=50);c.request(method,path,body,{'Content-Type':'application/json'});r=c.getresponse();data=r.read();st=r.status;h=dict((k.lower(),v) for k,v in r.getheaders());c.close();return st,h,data
  status,_,body=request('/_api/status');settings=json.loads(body)['settings'];settings['domain_rules']=[{'domain':'example.com','mode':'raw','era':'1998','category':'Tests','title':'Example'}]
  assert request('/_api/settings','POST',json.dumps(settings))[0]==200
  st,h,b=request('https://example.com/');assert st==200 and h['x-retroweb-source']=='domain-raw' and b'Example Domain' in b,(st,h,b[:200])
  sock=socket.create_connection(('127.0.0.1',p),10);sock.settimeout(50);sock.sendall(b'CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\n\r\n');handshake=b''
  while not handshake.endswith(b'\r\n\r\n'):handshake+=sock.recv(1)
  assert b' 200 ' in handshake,handshake
  tls=ssl._create_unverified_context().wrap_socket(sock,server_hostname='example.com');tls.sendall(b'GET / HTTP/1.0\r\nHost: example.com\r\nUser-Agent: Mozilla/4.0 (compatible; MSIE 6.0; Windows NT 5.1)\r\nConnection: close\r\n\r\n');raw=b''
  while True:
   part=tls.recv(65536)
   if not part:break
   raw+=part
  tls.close();head,body=raw.split(b'\r\n\r\n',1);assert head.startswith(b'HTTP/1.0 200 ') and b'X-RetroWeb-Source: domain-raw' in head and b'Example Domain' in body,(head,body[:200])
  print('PASS: real HTTPS raw endpoint and CONNECT interception to example.com')
 finally:
  proc.terminate()
  try:proc.wait(timeout=5)
  except subprocess.TimeoutExpired:proc.kill();proc.wait()
  log.close()
