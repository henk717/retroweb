#!/usr/bin/env python3
"""PTY tests of early and delayed RIP detection at the mandatory login menu."""
import sys,pathlib,time,tempfile,os,pty,subprocess
ns={'__name__':'rip_test_helpers'}
script=pathlib.Path(__file__).with_name('bbs_classic_smoke.py').read_text().split('\nwith tempfile.TemporaryDirectory',1)[0]
exec(compile(script,'bbs_classic_smoke.py','exec'),ns)
Serial,freeport,wait,api=[ns[x] for x in ('Serial','freeport','wait','api')]
binary=str(pathlib.Path(sys.argv[1]).resolve())
with tempfile.TemporaryDirectory(prefix='retroweb-rip-test-') as d:
 root=pathlib.Path(d);data=root/'data';board=data/'bbs';board.mkdir(parents=True);(board/'settings.toml').write_text('idle_timeout_seconds=30\nbanner_delay_ms=0\n')
 art=board/'art';art.mkdir();src=pathlib.Path(__file__).resolve().parents[1]/'assets/bbs-classic';(art/'welcome.ans').write_bytes((src/'previous/welcome.ans').read_bytes());(art/'messages.ans').write_bytes(b'SYSOP ORIGINAL ART\r\n')
 master,slave=pty.openpty();s=Serial(master);port=freeport();cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{port}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\nmodem_profile="unlimited"\n');log=root/'log';out=log.open('w+');proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(cfg)],cwd=root,stdout=out,stderr=subprocess.STDOUT,env=dict(os.environ,NO_COLOR='1'))
 def signup(name):
  s.send(name+b'\rtestpass\rtestpass\r');return s.until(b'Command: ')
 def cmd(c,marker):s.send(c+b'\r');return s.until(marker)
 try:
  settings=wait(lambda:api(port,'GET','/_api/status'))['settings'];settings.update(virtual_modem_enabled=True,modem_serial_port=os.ttyname(slave),modem_dial_sound_enabled=False);api(port,'POST','/_api/settings',settings);wait(lambda:'virtual Hayes modem command port ready' in log.read_text(errors='replace'))
  assert (art/'welcome.ans').read_bytes()==(src/'welcome.ans').read_bytes() and (art/'messages.ans').read_bytes()==b'SYSOP ORIGINAL ART\r\n'
  # Early input before the probe is preserved; fragmented real-form response is consumed.
  s.send(b'ATD5\r');s.until(b'CONNECT');s.send(b'N');s.until(b'\x1b[!')
  for part in (b'RIP',b'SC',b'RIP0',b'152',b'00'):s.send(part);time.sleep(.025)
  s.until(b'Enter username and password.');s.send(b'\r');s.until(b'Choose a username, password and confirmation.');r=signup(b'Early Caller');assert b'Welcome, Early Caller!' in r and b'!|*' in r
  for key,title in [(b'R',b'MESSAGE BASE'),(b'N',b'BULLETIN WIRE'),(b'C',b'RECENT CALLERS'),(b'I',b'INFORMATION')]:
   r=cmd(key,b'Action (P/N/0): ');assert title in r and b'!|1M' in r;s.send(b'0\r');s.until(b'Command: ')
  r=cmd(b'F',b'Select file number, U=upload, 0=back: ');assert b'!|1M' in r and b'WELCOME.TXT' in r;r=cmd(b'0',b'Command: ');assert b'!|*' in r
  s.send(b'G\r');s.until(b'NO CARRIER')
  # The answer arriving after the 800ms probe still redraws RIP login and does not become input.
  s.send(b'ATD5\r');s.until(b'CONNECT');s.until(b'\x1b[!');s.until(b'Choice: ');s.send(b'N')
  for part in (b'RI',b'PSCR',b'IP015',b'200'):s.send(part);time.sleep(.04)
  r=s.until(b'Enter username and password.');assert b'\x1b[2!' in r and b'[NEW USER]' in r and b'RIPSCRIP' not in r
  time.sleep(.15);s.send(b'\r');s.until(b'Choose a username, password and confirmation.');r=signup(b'Late Caller');assert b'Welcome, Late Caller!' in r and b'!|*' in r
  s.send(b'G\r');s.until(b'NO CARRIER')
  # A malformed late near-match is normal input, not an activation response.
  s.send(b'ATD5\r');s.until(b'CONNECT');s.until(b'\x1b[!');s.until(b'Choice: ');s.send(b'RIPSCRX\r');r=s.until(b'Choose L, N or G.');assert b'RIPSCRX' in r and b'\x1b[2!' not in r
  s.until(b'Choice: ');s.send(b'G\r');s.until(b'NO CARRIER')
  print('PASS: early/late RIP identification, preserved input, clickable RIP login and submenu controls, malformed fallback')
 finally:
  proc.terminate()
  try:proc.wait(timeout=5)
  except subprocess.TimeoutExpired:proc.kill();proc.wait()
  out.close();os.close(master);os.close(slave)
