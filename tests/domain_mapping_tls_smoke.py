#!/usr/bin/env python3
"""Verify TLS SNI and certificate verification at a local IP:port backend."""
import http.client,json,os,pathlib,socket,ssl,subprocess,sys,tempfile,threading,time
binary=str(pathlib.Path(sys.argv[1]).resolve())
with tempfile.TemporaryDirectory(prefix='retroweb-backend-sni-') as tmp:
 root=pathlib.Path(tmp);key=root/'key.pem';cert=root/'cert.pem'
 subprocess.run(['openssl','req','-x509','-newkey','rsa:2048','-nodes','-keyout',str(key),'-out',str(cert),'-days','1','-subj','/CN=original.example.test','-addext','subjectAltName=DNS:original.example.test'],stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,check=True)
 listener=socket.socket();listener.bind(('127.0.0.1',0));listener.listen(8);listener.settimeout(.2);tlsport=listener.getsockname()[1]
 ctx=ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER);ctx.load_cert_chain(cert,key);seen=[];stop=threading.Event()
 ctx.set_servername_callback(lambda s,name,c:seen.append(name))
 def tls_server():
  while not stop.is_set():
   try:c,_=listener.accept()
   except socket.timeout:continue
   except OSError:break
   c.settimeout(4)
   try:
    with ctx.wrap_socket(c,server_side=True) as s:
     s.recv(4096);s.sendall(b'HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nOK')
   except (ssl.SSLError,OSError):c.close()
 thread=threading.Thread(target=tls_server,daemon=True);thread.start()
 with socket.socket() as s:s.bind(('127.0.0.1',0));port=s.getsockname()[1]
 cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{port}"\ndata_dir="{root}/data"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\nmodem_profile="unlimited"\n')
 log=(root/'log').open('w+');proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(cfg)],cwd=root,stdout=log,stderr=log,env=dict(os.environ,NO_COLOR='1'))
 def request(path,method='GET',body=None):
  c=http.client.HTTPConnection('127.0.0.1',port,timeout=20);c.request(method,path,body,{'Content-Type':'application/json'});r=c.getresponse();b=r.read();s=r.status;c.close();return s,b
 try:
  for _ in range(300):
   if proc.poll() is not None:raise RuntimeError((root/'log').read_text())
   try:status,body=request('/_api/status');break
   except OSError:time.sleep(.05)
  else:raise AssertionError('startup timeout')
  settings=json.loads(body)['settings'];settings['domain_rules']=[{'domain':'original.example.test','mode':'map','target_domain':'target.example.test','upstream_ip':f'127.0.0.1:{tlsport}','era':'1998','category':'Tests','title':'TLS'}]
  assert request('/_api/settings','POST',json.dumps(settings))[0]==200
  status,body=request('https://original.example.test/test')
  assert status==502,(status,body)
  end=time.monotonic()+5
  while not seen and time.monotonic()<end:time.sleep(.01)
  assert seen==['target.example.test'],seen
  # End-to-end CONNECT interception also preserves the backend's hostname.
  s=socket.create_connection(('127.0.0.1',port),timeout=15);s.settimeout(15);s.sendall(b'CONNECT original.example.test:443 HTTP/1.1\r\nHost: original.example.test:443\r\n\r\n');reply=b''
  while not reply.endswith(b'\r\n\r\n'):reply+=s.recv(1)
  assert b' 200 ' in reply,reply
  # Only the local test client skips verification of RetroWeb's ephemeral MITM CA.
  tls=ssl._create_unverified_context().wrap_socket(s,server_hostname='original.example.test');tls.sendall(b'GET /connect HTTP/1.0\r\nHost: original.example.test\r\nConnection: close\r\n\r\n');response=b''
  while True:
   data=tls.recv(4096)
   if not data:break
   response+=data
  tls.close();assert b' 502 ' in response.split(b'\r\n',1)[0],response[:500]
  end=time.monotonic()+5
  while len(seen)<2 and time.monotonic()<end:time.sleep(.01)
  assert seen==['target.example.test','target.example.test'],seen
  print('PASS: mapped HTTPS uses target domain for upstream SNI for absolute HTTPS and CONNECT; untrusted backend certificate rejected')
 finally:
  proc.terminate()
  try:proc.wait(timeout=5)
  except subprocess.TimeoutExpired:proc.kill();proc.wait()
  log.close();stop.set();listener.close();thread.join(timeout=2)
