#!/usr/bin/env python3
"""Optional live HTTPS validation against example.com with its public certificate."""
import http.client,json,os,pathlib,socket,ssl,subprocess,sys,tempfile,time
binary=str(pathlib.Path(sys.argv[1]).resolve())
with tempfile.TemporaryDirectory(prefix='retroweb-map-live-tls-') as tmp:
 root=pathlib.Path(tmp)
 with socket.socket() as sock:sock.bind(('127.0.0.1',0));p=sock.getsockname()[1]
 cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{p}"\ndata_dir="{root}/data"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\nmodem_profile="unlimited"\n')
 log=(root/'log').open('w+');proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(cfg)],cwd=root,stdout=log,stderr=log,env=dict(os.environ,NO_COLOR='1'))
 def req(path,method='GET',body=None):
  c=http.client.HTTPConnection('127.0.0.1',p,timeout=30);c.request(method,path,body,{'Content-Type':'application/json'});r=c.getresponse();b=r.read();out=(r.status,dict(r.getheaders()),b);c.close();return out
 try:
  for _ in range(300):
   if proc.poll() is not None:raise RuntimeError((root/'log').read_text())
   try:_,_,body=req('/_api/status');break
   except OSError:time.sleep(.05)
  else:raise AssertionError('startup timeout')
  settings=json.loads(body)['settings'];settings['domain_rules']=[{'domain':'original.example.test','mode':'map','target_domain':'example.com','era':'1998','category':'Tests','title':'Test'}]
  assert req('/_api/settings','POST',json.dumps(settings))[0]==200
  status,h,body=req('https://original.example.test/');assert status==200 and b'Example Domain' in body,(status,h,body[:500])
  # Verify the normal HTTPS CONNECT browser path too. The local client only
  # trusts the intercepting proxy in this isolated test; the proxy still
  # performs full verification of example.com's real upstream certificate.
  s=socket.create_connection(('127.0.0.1',p),timeout=20);s.settimeout(30);s.sendall(b'CONNECT original.example.test:443 HTTP/1.1\r\nHost: original.example.test:443\r\n\r\n');reply=b''
  while not reply.endswith(b'\r\n\r\n'):reply+=s.recv(1)
  assert b' 200 ' in reply,reply
  tls=ssl._create_unverified_context().wrap_socket(s,server_hostname='original.example.test');tls.sendall(b'GET / HTTP/1.0\r\nHost: original.example.test\r\nConnection: close\r\n\r\n');response=b''
  while True:
   chunk=tls.recv(4096)
   if not chunk:break
   response+=chunk
  tls.close();assert b' 200 ' in response.split(b'\r\n',1)[0] and b'Example Domain' in response,response[:500]
  print('PASS: real public HTTPS target certificate and DNS, through direct absolute request and CONNECT')
 finally:
  proc.terminate()
  try:proc.wait(timeout=5)
  except subprocess.TimeoutExpired:proc.kill();proc.wait()
  log.close()
