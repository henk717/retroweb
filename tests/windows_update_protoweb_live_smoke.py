#!/usr/bin/env python3
"""Compare real Windows Update v4 ProtoWeb control files and session headers.
Usage: python3 tests/windows_update_protoweb_live_smoke.py PATH_TO_RETROWEB
This performs only GETs; it does not install controls or updates.
"""
import hashlib,http.client,os,pathlib,socket,subprocess,sys,tempfile,time
binary=str(pathlib.Path(sys.argv[1]).resolve());host='v4.windowsupdaterestored.com'
def port():
 with socket.socket() as s:s.bind(('127.0.0.1',0));return s.getsockname()[1]
def get(proxy,ua,path):
 c=http.client.HTTPConnection(*proxy,timeout=25);c.request('GET','http://'+host+path,headers={'User-Agent':ua,'Accept':'*/*','Connection':'close'});r=c.getresponse();body=r.read();headers=r.getheaders();status=r.status;c.close();return status,headers,body
def hs(h,n):return [v for k,v in h if k.lower()==n.lower()]
with tempfile.TemporaryDirectory(prefix='retroweb-wu-live-') as d:
 root=pathlib.Path(d);p=port();cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{p}"\ndata_dir="{root}/data"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\nmodem_profile="unlimited"\npipeline_order=["real_protoweb"]\nprotoweb_proxy="wayback.protoweb.org:7851"\nprotoweb_timeout_secs=20\n')
 log=(root/'log').open('w+');proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(cfg)],cwd=root,stdout=log,stderr=subprocess.STDOUT,env=dict(os.environ,NO_COLOR='1'))
 try:
  for _ in range(400):
   if proc.poll() is not None:raise RuntimeError((root/'log').read_text())
   try:s=socket.create_connection(('127.0.0.1',p),timeout=1);s.close();break
   except OSError:time.sleep(.05)
  else:raise RuntimeError('start timeout')
  cases=[('Windows 98','Mozilla/4.0 (compatible; MSIE 5.5; Windows 98)','/CAB/x86/ansi/iuctl.CAB'),('Windows XP','Mozilla/4.0 (compatible; MSIE 6.0; Windows NT 5.1)','/CAB/x86/unicode/iuctl.CAB')]
  for label,ua,path in cases:
   a,ah,ab=get(('wayback.protoweb.org',7851),ua,path);b,bh,bb=get(('127.0.0.1',p),ua,path)
   assert a==b==200 and len(ab)>200000 and hashlib.sha256(ab).digest()==hashlib.sha256(bb).digest() and hs(bh,'x-retroweb-source')==['real-protoweb'],(label,a,b,len(ab),len(bb),bh)
   print('PASS actual ProtoWeb',label,'ActiveX CAB',len(bb),'bytes',hashlib.sha256(bb).hexdigest())
   a,ah,ab=get(('wayback.protoweb.org',7851),ua,'/en/default.asp');b,bh,bb=get(('127.0.0.1',p),ua,'/en/default.asp')
   assert a==b==200 and ab==bb and hs(ah,'set-cookie') and hs(bh,'set-cookie') and hs(ah,'x-ua-compatible')==hs(bh,'x-ua-compatible'),(label,a,b,ah,bh)
   print('PASS actual ProtoWeb',label,'session page and Set-Cookie')
  # The service deliberately returns genuine 404s for unavailable control/inventory files.
  a,ah,ab=get(('wayback.protoweb.org',7851),cases[0][1],'/cab/wur-not-found-99999.cab');b,bh,bb=get(('127.0.0.1',p),cases[0][1],'/cab/wur-not-found-99999.cab')
  assert a==b==404 and ab==bb and hs(bh,'x-retroweb-source')==['real-protoweb'],(a,b,ah,bh,ab,bb)
  print('PASS actual ProtoWeb Windows Update 404 status and body')
 finally:
  proc.terminate()
  try:proc.wait(timeout=5)
  except subprocess.TimeoutExpired:proc.kill();proc.wait()
  log.close()
