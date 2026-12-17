#!/usr/bin/env python3
"""Compare actual non-PPP shells against a previous RetroWeb executable."""
import http.client, os, pathlib, socket, subprocess, sys, tempfile, time
uas=['Mozilla/4.0 (compatible; MSIE 5.0; Windows 3.1)',
     'Mozilla/4.0 (compatible; MSIE 5.0; Windows 98)',
     'Mozilla/4.0 (compatible; MSIE 5.01; Windows NT 5.0)',
     'Mozilla/4.0 (compatible; MSIE 6.0; Windows NT 5.1)']
def collect(binary):
 with tempfile.TemporaryDirectory(prefix='rw-shell-compare-') as temp:
  root=pathlib.Path(temp)
  with socket.socket() as s:s.bind(('127.0.0.1',0));port=s.getsockname()[1]
  cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{port}"\ndata_dir="{root}/data"\nmail_enabled=false\nbrowservice_enabled=true\nrss_feeds=[]\n')
  binary=pathlib.Path(binary).resolve(); runner=[str(binary)] if binary.read_bytes()[:4]==b'\x7fELF' else ['/bin/sh',str(binary)]
  with (root/'log').open('w+') as log:
   p=subprocess.Popen(runner+['run','-c',str(cfg)],cwd=root,stdout=log,stderr=log,env=dict(os.environ,RETROWEB_BROWSER_BIN='/bin/true',NO_COLOR='1'))
   try:
    for i in range(300):
     try:socket.create_connection(('127.0.0.1',port),1).close();break
     except OSError:
      if p.poll() is not None:raise RuntimeError((root/'log').read_text())
      time.sleep(.05)
    else:raise RuntimeError('server startup timeout')
    out={}
    for path in ['http://example.test:88/','/_proxy/http://example.test:88/']:
     for ua in uas:
      c=http.client.HTTPConnection('127.0.0.1',port,timeout=10);c.request('GET',path,headers={'User-Agent':ua,'Connection':'close'});r=c.getresponse();body=r.read();assert r.status==200,(r.status,body[:200]);c.close();out[path,ua]=body
    return out
   finally:
    p.terminate()
    try:p.wait(timeout=5)
    except subprocess.TimeoutExpired:p.kill();p.wait()
a,b=collect(sys.argv[1]),collect(sys.argv[2])
for key in a:assert a[key]==b[key],f'shell changed: {key}'
print('PASS: non-PPP forward proxy and portal shells byte-identical for Win3.11, Win98, Win2000 and IE6')
