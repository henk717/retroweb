#!/usr/bin/env python3
"""RIP desktop apps: labeled mouse rows, multi-page routing, close, data safety."""
import sys,pathlib,tempfile,os,pty,subprocess,json
ns={'__name__':'helpers'}
exec(compile(pathlib.Path(__file__).with_name('bbs_classic_smoke.py').read_text().split('\nwith tempfile.TemporaryDirectory',1)[0],'helpers','exec'),ns)
Serial,freeport,wait,api,transfer=[ns[x] for x in ('Serial','freeport','wait','api','transfer')]
binary=str(pathlib.Path(sys.argv[1]).resolve());repo=pathlib.Path(__file__).resolve().parents[1]
with tempfile.TemporaryDirectory(prefix='rip-apps-') as d:
 root=pathlib.Path(d);data=root/'data';board=data/'bbs';board.mkdir(parents=True);(board/'settings.toml').write_text('idle_timeout_seconds=90\nbanner_delay_ms=0\n')
 (board/'messages.json').write_text(json.dumps([{'author':'User','body':f'MESSAGE NUMBER {i} and text |1K', 'time':i} for i in range(12)]))
 for i in range(7):
  dd=data/f'bbs-doors/door{i}';dd.mkdir(parents=True);(dd/'GAME.EXE').write_bytes(b'MZ')
  (dd/'door.toml').write_text(f'name="Game {i+1} - A Proper Name"\nexecutable="GAME.EXE"\n')
 gal=board/'gallery';gal.mkdir();files=board/'files';files.mkdir()
 for i in range(8):(gal/f'Artwork{i}.asc').write_text(f'ARTWORK {i}\r\n');(files/f'FILE{i}.BIN').write_bytes(f'content{i}'.encode())
 (files/'X|1K.BIN').write_bytes(b'safe')
 master,slave=pty.openpty();s=Serial(master);port=freeport();cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{port}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\nmodem_profile="unlimited"\n')
 log=root/'log';out=log.open('w+');proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(cfg)],cwd=root,stdout=out,stderr=subprocess.STDOUT)
 def cmd(x,marker):s.send(x+b'\r');return s.until(marker)
 try:
  st=wait(lambda:api(port,'GET','/_api/status'))['settings'];st.update(virtual_modem_enabled=True,modem_serial_port=os.ttyname(slave),modem_dial_sound_enabled=False);api(port,'POST','/_api/settings',st);wait(lambda:'virtual Hayes modem command port ready' in log.read_text(errors='replace'))
  s.send(b'ATD5\r');s.until(b'\x1b[!');s.send(b'RIPSCRIP015410\r');s.until(b'Enter username and password.');s.send(b'Tester\r');s.until(b'New username: create an account; confirm your password.');s.send(b'testpass\rtestpass\r');s.until(b'Command: ')
  r=cmd(b'D',b'Door: ');assert b'Game 1 - A Proper Name' in r and b'Game 5 - A Proper Name' in r and b'Game 6 - A Proper Name' not in r and b'[N] NEXT' in r and b'[P] PREV' in r and b'[0] CLOSE' in r and b'5^M' in r
  r=cmd(b'N',b'Door: ');assert b'Game 6 - A Proper Name' in r and b'6^M' in r and b'Game 1 - A Proper Name' not in r
  r=cmd(b'P',b'Door: ');assert b'Game 1 - A Proper Name' in r;cmd(b'0',b'Command: ')
  r=cmd(b'F',b'Select file number, U=upload, 0=back: ');assert b'FILE0.BIN' in r and b'FILE4.BIN' in r and b'[U] UPLOAD' in r
  r=cmd(b'N',b'Select file number, U=upload, 0=back: ');assert b'FILE5.BIN' in r and b'X/1K.BIN' in r and b'X|1K.BIN' not in r and b'6^M' in r
  s.send(b'6\r');s.until(b'Start XMODEM receive now. Ctrl-X cancels.');s.until(b'\r\n');transfer(s,b'content5')
  r=cmd(b'A',b'[0] Back: ');assert b'Artwork0.asc' in r and b'Artwork4.asc' in r
  r=cmd(b'N',b'[0] Back: ');assert b'Artwork5.asc' in r and b'1^M' in r
  cmd(b'1',b'Press Enter to view');s.until(b'stop: ');cmd(b'',b'ARTWORK 5');s.until(b'[Enter] Return to gallery: ');cmd(b'',b'[0] Back: ');cmd(b'0',b'Command: ')
  r=cmd(b'R',b'Action (P/N/0): ');assert b'MESSAGE NUMBER 11' in r and b'and text /1K' in r and b'!|S010F' in r
  r=cmd(b'N',b'Action (P/N/0): ');assert b'MESSAGE NUMBER 8' in r
  r=cmd(b'W',b'Message (one line, 120 characters; blank cancels): ');assert b'[OK] ACCEPT' in r and b'[X] CANCEL' in r
  s.send(b'DO NOT POST\x18\r');r=s.until(b'Action (P/N/0): ');assert b'DO NOT POST' not in (board/'messages.json').read_bytes()
  cmd(b'W',b'Message (one line, 120 characters; blank cancels): ');s.send(b'New public message\r');r=s.until(b'Action (P/N/0): ');assert b'New public message' in r
  cmd(b'0',b'Command: ')
  r=cmd(b'V',b'Choice (Enter keeps settings): ');assert b'RIP CLASSIC: off' in r and b'Welcome sound:' in r;cmd(b'0',b'Command: ')
  cmd(b'G',b'NO CARRIER');print('PASS: named full-row controls, paging and close, file transfer, gallery selection, documents, safe labels and settings')
 finally:
  proc.terminate()
  try:proc.wait(timeout=5)
  except subprocess.TimeoutExpired:proc.kill();proc.wait()
  out.close();os.close(master);os.close(slave)
