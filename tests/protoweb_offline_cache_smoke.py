#!/usr/bin/env python3
"""Warm HTTP + FTP with IE-style Accept-Encoding, stop upstream and verify cache safety."""
import hashlib,json,http.client,http.server,socket,threading,tempfile,pathlib,subprocess,os,sys,time,gzip
binary=str(pathlib.Path(sys.argv[1]).resolve()); seen=[]
class Server(http.server.ThreadingHTTPServer):daemon_threads=True
class Handler(http.server.BaseHTTPRequestHandler):
 def log_message(self,*a):pass
 def do_GET(self):
  seen.append(self.path)
  if self.path=='http://inode.test/':self.send_response(301);self.send_header('Location','http://www.inode.test/');body=b''
  elif self.path=='http://www.inode.test/':self.send_response(200);body=b'<html>INODE CACHED</html>'
  elif self.path=='ftp://archive.test/':self.send_response(200);body=b'<html><a href="ftp://archive.test/file.bin">file</a></html>'
  elif self.path=='ftp://archive.test/file.bin':self.send_response(200);body=b'cached binary\x00\xff'
  elif self.path=='http://www.inode.test/encoded':self.send_response(200);body=gzip.compress(b'ENCODED');self.send_header('Content-Encoding','gzip')
  else:self.send_response(404);body=b'not found'
  self.send_header('Content-Type','text/html' if self.path.endswith('/') else 'application/octet-stream');self.send_header('Content-Length',str(len(body)));self.end_headers();self.wfile.write(body)
def request(port,url,headers=None):
 c=http.client.HTTPConnection('127.0.0.1',port,timeout=20);h={'User-Agent':'Mozilla/4.0 (compatible; MSIE 5.0; Windows 98)','Accept-Encoding':'gzip, deflate','Connection':'close'};h.update(headers or {});c.request('GET',url,headers=h);r=c.getresponse();out=(r.status,r.getheader('X-RetroWeb-Source'),r.getheader('Location'),r.read());c.close();return out
with tempfile.TemporaryDirectory() as tmp:
 root=pathlib.Path(tmp);data=root/'data';server=Server(('127.0.0.1',0),Handler);threading.Thread(target=server.serve_forever,daemon=True).start()
 with socket.socket() as s:s.bind(('127.0.0.1',0));port=s.getsockname()[1]
 (root/'config').write_text(f'listen="127.0.0.1:{port}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\nmodem_profile="unlimited"\npipeline_order=["real_protoweb"]\nprotoweb_proxy="127.0.0.1:{server.server_port}"\nprotoweb_timeout_secs=2\n')
 with (root/'log').open('w+') as log:
  runner=[binary] if pathlib.Path(binary).read_bytes()[:4]==b'\x7fELF' else ['/bin/sh',binary]
  proc=subprocess.Popen(runner+['run','-c',str(root/'config')],cwd=root,stdout=log,stderr=log,env=dict(os.environ,NO_COLOR='1'))
  try:
   for _ in range(200):
    if proc.poll() is not None:raise RuntimeError((root/'log').read_text())
    try:socket.create_connection(('127.0.0.1',port),1).close();break
    except OSError:time.sleep(.05)
   urls=['http://inode.test/','http://www.inode.test/','ftp://archive.test/','ftp://archive.test/file.bin']
   for u in urls:assert request(port,u)[0] in (200,301),u
   assert request(port,'http://www.inode.test/encoded')[0]==200
   assert request(port,'ftp://alice:secret@archive.test/')[0]==200
   # Seed a previous-version entry: a URL+UA hash with no checksum, but a
   # public-cache marker. Its query URL is excluded from the optional search
   # index, so this must work even when the index cannot supply a hint.
   old_url='http://www.inode.test/legacy?copy=1'
   old_agent='Old browser, previous version'
   old_key=hashlib.sha256((old_url+'\n'+old_agent).encode()).hexdigest()
   folder=data/'cache/protoweb/www.inode.test';folder.mkdir(parents=True,exist_ok=True)
   (folder/(old_key+'.meta.json')).write_text(json.dumps(dict(original_url=old_url,user_agent=old_agent,status=200,content_type='text/plain',redirect_location=None,forward_headers=[],search_public=True)))
   (folder/(old_key+'.body')).write_bytes(b'LEGACY CACHED')
   deadline=time.monotonic()+10
   while len(list((data/'cache/protoweb').glob('*/*.meta.json')))<6 and time.monotonic()<deadline:time.sleep(.02)
   server.shutdown();server.server_close()
   proc.terminate();proc.wait(timeout=10)
   cfg=root/'config';cfg.write_text(cfg.read_text().replace(f'127.0.0.1:{server.server_port}','127.0.0.1:1'))
   proc=subprocess.Popen(runner+['run','-c',str(cfg)],cwd=root,stdout=log,stderr=log,env=dict(os.environ,NO_COLOR='1'))
   for _ in range(200):
    if proc.poll() is not None:raise RuntimeError((root/'log').read_text())
    try:socket.create_connection(('127.0.0.1',port),1).close();break
    except OSError:time.sleep(.05)
   else:raise AssertionError('restart timeout')
   assert request(port,old_url,{'User-Agent':'Another browser'})[1:] == ('protoweb-cache',None,b'LEGACY CACHED')
   shared=folder/(hashlib.sha256(old_url.encode()).hexdigest()+'.meta.json')
   deadline=time.monotonic()+10
   while not shared.exists() and time.monotonic()<deadline:time.sleep(.02)
   assert shared.exists() and (folder/(old_key+'.meta.json')).exists()
   assert request(port,old_url,{'User-Agent':'Third browser'})[1:] == ('protoweb-cache',None,b'LEGACY CACHED')
   for u in urls:
    status,source,location,body=request(port,u,{'User-Agent':'Mozilla/5.0 different browser','Accept-Encoding':'identity'});assert status in (200,301) and source.startswith(('protoweb-cache','ftp-protoweb-cache')),(u,status,source,body[:200]);print('cached',u,status,source)
   assert request(port,'http://www.inode.test/encoded',{'User-Agent':'Different browser','Accept-Encoding':'identity'})[1:] == ('protoweb-cache',None,b'ENCODED')
   assert request(port,'ftp://alice:secret@archive.test/')[1]!='ftp-protoweb-cache'
   assert request(port,'ftp://archive.test/',{'Authorization':'Basic YTpi'})[1]!='ftp-protoweb-cache'
   assert request(port,'http://www.inode.test/',{'Accept-Encoding':'gzip, identity;q=0'})[1]!='protoweb-cache'
   assert request(port,'http://www.inode.test/',{'Cookie':'private=1'})[1:] == ('protoweb-cache',None,b'<html>INODE CACHED</html>')
   print('PASS: HTTP redirect + FTP survive outage; compressed copies decode, anonymous cookie fallback is safe, authenticated and unacceptable identity requests stay isolated')
  finally:
   proc.terminate()
   try:proc.wait(timeout=5)
   except subprocess.TimeoutExpired:proc.kill();proc.wait()
