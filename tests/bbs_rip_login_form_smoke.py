#!/usr/bin/env python3
"""PTY coverage of RIP form, focus, validation, retry and secret masking."""
import sys,pathlib,tempfile,os,pty,subprocess,json
ns={'__name__':'helpers'}
exec(compile(pathlib.Path(__file__).with_name('bbs_classic_smoke.py').read_text().split('\nwith tempfile.TemporaryDirectory',1)[0],'helpers','exec'),ns)
Serial,freeport,wait,api=[ns[x] for x in ('Serial','freeport','wait','api')]
binary=str(pathlib.Path(sys.argv[1]).resolve())
with tempfile.TemporaryDirectory(prefix='rip-form-') as d:
 root=pathlib.Path(d);board=root/'data/bbs';board.mkdir(parents=True);(board/'settings.toml').write_text('idle_timeout_seconds=45\nbanner_delay_ms=0\n')
 master,slave=pty.openpty();s=Serial(master);port=freeport();cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{port}"\ndata_dir="{root}/data"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\n')
 log=root/'log';out=log.open('w+');proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(cfg)],cwd=root,stdout=out,stderr=subprocess.STDOUT)
 try:
  st=wait(lambda:api(port,'GET','/_api/status'))['settings'];st.update(virtual_modem_enabled=True,modem_serial_port=os.ttyname(slave),modem_dial_sound_enabled=False);api(port,'POST','/_api/settings',st);wait(lambda:'virtual Hayes modem command port ready' in log.read_text(errors='replace'))
  def dial():
   s.send(b'ATD5\r');s.until(b'\x1b[!');s.send(b'RIPSCRIP015410\r');r=s.until(b'Enter username and password.');assert b'Username:' in r and b'Password:' in r and b'!|1M' in r
  dial();s.send(b'\x0e\r');s.until(b'Choose a username, password and confirmation.')
  # Focus via mouse macro, Tab, invalid confirmation and correction.
  s.send(b'\x01Mouse User\tSecret!123\twrong\r');s.until(b'Passwords did not match.')
  s.send(b'Secret!123\r');s.until(b'Command: ');assert b'Secret!123' not in s.history
  assert 'Secret!123' not in (board/'accounts.json').read_text()
  s.send(b'G\r');s.until(b'NO CARRIER');dial()
  s.send(b'\x01Mouse User\x02wrong-password\x0c\r');s.until(b'Invalid handle or password.')
  s.send(b'Secret!123\r');s.until(b'Command: ');assert b'Secret!123' not in s.history and b'wrong-password' not in s.history
  s.send(b'G\r');s.until(b'NO CARRIER')
  print('PASS: graphical fields, mouse focus, Tab, signup confirmation, login failure and retry, no password echo or plaintext storage')
 finally:
  proc.terminate()
  try:proc.wait(timeout=5)
  except subprocess.TimeoutExpired:proc.kill();proc.wait()
  out.close();os.close(master);os.close(slave)
