#!/usr/bin/env python3
"""Optional live network smoke: AMD domain selection stays archived after redirect."""
import http.client, os, pathlib, socket, subprocess, sys, tempfile, time
binary=str(pathlib.Path(sys.argv[1]).resolve())
def get(p,u):
 c=http.client.HTTPConnection('127.0.0.1',p,timeout=90);c.request('GET',u,headers={'User-Agent':'Mozilla/4.0 (compatible; MSIE 5.0; Windows 98)','Connection':'close'});r=c.getresponse();b=r.read();h={k.lower():v for k,v in r.getheaders()};c.close();return r.status,h,b
with tempfile.TemporaryDirectory(prefix='retroweb-amd-live-') as tmp:
 root=pathlib.Path(tmp);data=root/'data'
 with socket.socket() as sk:sk.bind(('127.0.0.1',0));p=sk.getsockname()[1]
 cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{p}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\nmodem_profile="unlimited"\ndefault_era="1997"\nauto_era=false\nprotoweb_timeout_secs=8\npipeline_order=["real_protoweb","archive_org"]\n')
 with (root/'log').open('w+') as log:
  env=dict(os.environ,NO_COLOR='1');env.pop('RETROWEB_TEST_WAYBACK_ORIGIN',None);proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(cfg)],cwd=root,stdout=log,stderr=subprocess.STDOUT,env=env)
  try:
   for _ in range(500):
    if proc.poll() is not None:raise RuntimeError((root/'log').read_text())
    try:s=socket.create_connection(('127.0.0.1',p),timeout=1);s.close();break
    except OSError:time.sleep(.05)
   st,h,b=get(p,'http://amd.com/');assert st in (301,302,303,307,308) and h.get('location','').startswith('http://www.amd.com/'),(st,h,b[:300],(root/'log').read_text(errors='replace')[-3000:])
   st,h,b=get(p,h['location']);assert st==200 and h.get('x-retroweb-source','').startswith(('wayback-live','wayback-cache')) and len(b)>100,(st,h,b[:500],(root/'log').read_text(errors='replace')[-3000:])
   print('PASS: live 1997 amd.com redirect -> www.amd.com -> archived capture',len(b),'bytes')
  finally:
   proc.terminate()
   try:proc.wait(timeout=5)
   except subprocess.TimeoutExpired:proc.kill();proc.wait()
