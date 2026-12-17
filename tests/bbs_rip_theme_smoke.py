#!/usr/bin/env python3
"""End-to-end legacy-account migration, per-user RIP themes and non-RIP safety."""
import http.client,json,os,pathlib,pty,socket,subprocess,sys,tempfile,time
ns={'__name__':'rip_test_helpers'}
exec(compile(pathlib.Path(__file__).with_name('bbs_classic_smoke.py').read_text().split('\nwith tempfile.TemporaryDirectory',1)[0],'bbs_classic_smoke.py','exec'),ns)
Serial,freeport,wait,api=[ns[x] for x in ('Serial','freeport','wait','api')]
binary=str(pathlib.Path(sys.argv[1]).resolve());repo=pathlib.Path(__file__).resolve().parents[1]
desktop=(repo/'assets/bbs-desktop/main.rip').read_bytes();classic=(repo/'assets/bbs-classic/main.rip').read_bytes()
with tempfile.TemporaryDirectory(prefix='retroweb-rip-theme-') as tmp:
 root=pathlib.Path(tmp);data=root/'data';board=data/'bbs';art=board/'art';art.mkdir(parents=True)
 (board/'settings.toml').write_text('idle_timeout_seconds=45\nbanner_delay_ms=0\n')
 # The operator's classic main screen must still be used, never overwritten.
 custom=classic+b'!|c0F|@0A0ACUSTOM CLASSIC\r\n';(art/'main.rip').write_bytes(custom)
 master,slave=pty.openpty();s=Serial(master);port=freeport();cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{port}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\n')
 log=root/'log';out=log.open('w+');proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(cfg)],cwd=root,stdout=out,stderr=subprocess.STDOUT,env=dict(os.environ,NO_COLOR='1'))
 def dial(rip=True):
  s.send(b'ATD5\r');s.until(b'CONNECT');s.until(b'\x1b[!')
  if rip:s.send(b'RIPSCRIP015410\r')
  return s.until(b'Enter username and password.' if rip else b'Choice: ')
 current_rip=True
 def auth(name,new=False):
  if current_rip:
   if new:s.send(b'\x0e\r');s.until(b'Choose a username, password and confirmation.')
   s.send(name.encode()+b'\rtestpass\r'+(b'testpass\r' if new else b''))
  else:
   s.send(b'N\r' if new else b'L\r');s.until(b'): ');s.send(name.encode()+b'\r');s.until(b'Password (not echoed): ');s.send(b'testpass\r')
   if new:s.until(b'Confirm password: ');s.send(b'testpass\r')
  return s.until(b'Command: ')
 def menu(key):s.send(key+b'\r');return s.until(b'Choice (Enter keeps settings): ')
 def theme(key):s.send(key+b'\r');return s.until(b'Command: ')
 def hangup():s.send(b'G\r');s.until(b'NO CARRIER')
 try:
  st=wait(lambda:api(port,'GET','/_api/status'))['settings'];st.update(virtual_modem_enabled=True,modem_serial_port=os.ttyname(slave),modem_dial_sound_enabled=False);api(port,'POST','/_api/settings',st);wait(lambda:'virtual Hayes modem command port ready' in log.read_text(errors='replace'))
  login=dial();assert b'WELCOME TO RETROWEB' in login and b'!|1M' in login
  m=auth('Alice',True);assert desktop in m and b'CUSTOM CLASSIC' not in m and m.count(b'!|1M')==10
  # Every key on the desktop has a live application target.
  s.send(b'R\r');r=s.until(b'Action (P/N/0): ');assert b'MESSAGE BASE' in r and b'!|1M' in r and b'\x1b[0;30;47m' in r;s.send(b'0\r');assert desktop in s.until(b'Command: ')
  settings=menu(b'V');assert b'RIP CLASSIC' in settings and b'[C] RIP CLASSIC: off' in settings and b'[O] DESKTOP' not in settings
  m=theme(b'C');assert b'RIP theme saved' in m and custom in m and desktop not in m
  users=json.loads((board/'accounts.json').read_text());assert users[0]['rip_theme']=='classic'; saved_hash=users[0]['hash'];hangup()
  dial();m=auth('Alice');assert custom in m and desktop not in m
  m=menu(b'V');assert b'[C] RIP Classic: on' in m
  m=theme(b'C');assert desktop in m and b'RIP theme saved' in m
  assert json.loads((board/'accounts.json').read_text())[0]['hash']==saved_hash;hangup()
  dial();m=auth('Bob',True);assert desktop in m;menu(b'V');assert custom in theme(b'C');hangup()
  dial();m=auth('Alice');assert desktop in m and custom not in m;hangup()
  # Old records without the new field must login and default to desktop.
  users=json.loads((board/'accounts.json').read_text());users[0].pop('rip_theme');(board/'accounts.json').write_text(json.dumps(users))
  dial();assert desktop in auth('Alice');hangup()
  # ANSI remains the old text menu; no RIP assets or theme controls are inserted.
  current_rip=False;dial(False);m=auth('Bob');assert b'[F]ile vault' in m and b'!|1M' not in m
  v=menu(b'V');assert b'--- DISPLAY & SOUND' in v and b'[O] DESKTOP' not in v and b'[C] CLASSIC' not in v
  s.send(b'\r');s.until(b'Command: ');hangup()
  assert (art/'main.rip').read_bytes()==custom and (art/'desktop.rip').read_bytes()==desktop
  print('PASS: desktop default, mouse-command UI, account-specific persistence, old accounts, custom classic art, untouched ANSI')
 finally:
  proc.terminate()
  try:proc.wait(timeout=5)
  except subprocess.TimeoutExpired:proc.kill();proc.wait()
  os.close(master);os.close(slave);out.close()
