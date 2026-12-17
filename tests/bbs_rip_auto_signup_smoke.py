#!/usr/bin/env python3
"""Unknown/known RIP usernames, keyboard/mouse auto mode and safe corrections."""
import sys,pathlib,tempfile,os,pty,subprocess,json
ns={'__name__':'helpers'}
exec(compile(pathlib.Path(__file__).with_name('bbs_classic_smoke.py').read_text().split('\nwith tempfile.TemporaryDirectory',1)[0],'helpers','exec'),ns)
Serial,freeport,wait,api=[ns[x] for x in ('Serial','freeport','wait','api')]
binary=str(pathlib.Path(sys.argv[1]).resolve())
with tempfile.TemporaryDirectory(prefix='rip-auto-signup-') as d:
 root=pathlib.Path(d);board=root/'data/bbs';board.mkdir(parents=True);(board/'settings.toml').write_text('idle_timeout_seconds=45\nbanner_delay_ms=0\n')
 master,slave=pty.openpty();s=Serial(master);port=freeport();cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{port}"\ndata_dir="{root}/data"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\n')
 log=root/'log';out=log.open('w+');proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(cfg)],cwd=root,stdout=out,stderr=subprocess.STDOUT)
 try:
  st=wait(lambda:api(port,'GET','/_api/status'))['settings'];st.update(virtual_modem_enabled=True,modem_serial_port=os.ttyname(slave),modem_dial_sound_enabled=False);api(port,'POST','/_api/settings',st);wait(lambda:'virtual Hayes modem command port ready' in log.read_text(errors='replace'))
  def dial():
   s.send(b'ATD5\r');s.until(b'\x1b[!');s.send(b'RIPSCRIP015410\r');return s.until(b'Enter username and password.')
  def hangup():s.send(b'G\r');s.until(b'NO CARRIER')
  dial();s.send(b'Alice\r');r=s.until(b'New username: create an account; confirm your password.');assert b'CREATE YOUR ACCOUNT' in r and b'Confirm:' in r
  assert not (board/'accounts.json').exists(), 'must not create until confirmed'
  s.send(b'Secret!123\rSecret!123\r');s.until(b'Command: ');assert b'Secret!123' not in s.history
  hangup();dial()
  # Registered names remain case-insensitive and a wrong password never signs up.
  s.send(b'aLiCe\rwrong-pass\r');r=s.until(b'Invalid handle or password.');assert b'New username:' not in r
  s.send(b'Secret!123\r');s.until(b'Command: ');hangup()
  # A click into password has exactly the same effect as Enter.
  dial();s.send(b'Bob\x02');r=s.until(b'New username: create an account; confirm your password.');assert b'Confirm:' in r
  # Correcting the unknown name to an existing one switches back to sign-in;
  # the password entered for the previous name must not carry over.
  s.send(b'oldpassword\x01\x7f\x7f\x7fAlice\x02');r=s.until(b'Existing account: enter your password.');assert b'WELCOME TO RETROWEB' in r
  s.send(b'Secret!123\r');s.until(b'Command: ');hangup()
  dial();s.send(b'Bob\x02');s.until(b'New username: create an account; confirm your password.')
  s.send(b'OtherSecret\rMismatch\r');s.until(b'Passwords did not match.');s.send(b'OtherSecret\r');s.until(b'Command: ')
  users=json.loads((board/'accounts.json').read_text());assert [x['name'] for x in users]==['Alice','Bob'];assert b'OtherSecret' not in s.history
  print('PASS: unknown username becomes signup (keyboard and mouse), existing/case-insensitive login, typo correction, confirmation and password secrecy')
 finally:
  proc.terminate()
  try:proc.wait(timeout=5)
  except subprocess.TimeoutExpired:proc.kill();proc.wait()
  out.close();os.close(master);os.close(slave)
