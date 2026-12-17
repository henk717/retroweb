#!/usr/bin/env python3
"""Check the served control panel no longer exposes removed manual controls."""
import http.client, os, pathlib, socket, subprocess, sys, tempfile, time
binary=str(pathlib.Path(sys.argv[1]).resolve())
with tempfile.TemporaryDirectory(prefix='retroweb-clean-ui-') as tmp:
 root=pathlib.Path(tmp)
 with socket.socket() as sock: sock.bind(('127.0.0.1',0));port=sock.getsockname()[1]
 cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{port}"\ndata_dir="{root}/data"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\n')
 proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(cfg)],cwd=root,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,env=dict(os.environ,NO_COLOR='1'))
 try:
  end=time.monotonic()+30
  while True:
   try:
    c=http.client.HTTPConnection('127.0.0.1',port,timeout=2);c.request('GET','/');r=c.getresponse();html=r.read().decode();c.close();break
   except OSError:
    if time.monotonic()>end: raise
    time.sleep(.1)
  assert r.status==200
  for obsolete in ('cfgModemAuto','cfgModemLatency','cfgModemLoss','Manual one-way delay','Manual IPv4 loss'): assert obsolete not in html,obsolete
  assert 'cfgModemLinkProfile' in html and 'automatically models latency and retries' in html
  script=html.split('<script>',1)[1].split('</script>',1)[0]
  result=subprocess.run(['node','--check'],input=script,text=True,capture_output=True)
  assert result.returncode==0,result.stderr
  print('PASS: served panel hides legacy controls, retains profile selector; script syntax valid')
 finally:
  proc.terminate()
  try: proc.wait(timeout=5)
  except subprocess.TimeoutExpired: proc.kill();proc.wait()
