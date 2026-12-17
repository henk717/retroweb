#!/usr/bin/env python3
"""Integration: mandatory accounts, private XMODEM upload, folder/ZIP gallery."""
import sys,pathlib,time,tempfile,os,json,pty,subprocess,zipfile,binascii
ns={'__name__':'bbs_helpers'}
script=pathlib.Path(__file__).with_name('bbs_classic_smoke.py').read_text().split('\nwith tempfile.TemporaryDirectory',1)[0]
exec(compile(script,'bbs_classic_smoke.py','exec'),ns)
Serial, freeport, wait, api=[ns[x] for x in ('Serial','freeport','wait','api')]
binary=str(pathlib.Path(sys.argv[1]).resolve())
with tempfile.TemporaryDirectory(prefix='retroweb-expanded-') as d:
 root=pathlib.Path(d);data=root/'data';board=data/'bbs';board.mkdir(parents=True)
 (board/'settings.toml').write_text('idle_timeout_seconds=90\nbanner_delay_ms=0\n')
 gal=board/'gallery';(gal/'pack').mkdir(parents=True)
 (gal/'pack'/'sample.ans').write_bytes(b'\x1b[31mA FOLDER ART\x1b[0m\r\n')
 # 2x2 XBin, compressed: four literal character/attribute pairs.
 xb=b'XBIN\x1a'+bytes([2,0,2,0,16,4,3])+b'A\x1fB\x2eC\x3dD\x4c'
 with zipfile.ZipFile(gal/'sample.zip','w',zipfile.ZIP_DEFLATED) as z:z.writestr('inside/sample.xb',xb);z.writestr('inside/sample.asc','ZIP ART\r\n')
 master,slave=pty.openpty();s=Serial(master);port=freeport();cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{port}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\nmodem_profile="unlimited"\n')
 log=root/'log';out=log.open('w+');proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(cfg)],cwd=root,stdout=out,stderr=subprocess.STDOUT,env=dict(os.environ,NO_COLOR='1'))
 def line(x,marker):s.send(x+b'\r');return s.until(marker)
 try:
  settings=wait(lambda:api(port,'GET','/_api/status'))['settings'];settings.update(virtual_modem_enabled=True,modem_serial_port=os.ttyname(slave),modem_dial_sound_enabled=False);api(port,'POST','/_api/settings',settings);wait(lambda:'virtual Hayes modem command port ready' in log.read_text(errors='replace'))
  s.send(b'ATD5\r');s.until(b'\x1b[!');s.send(b'RIPSCRIP015200');s.until(b'Enter username and password.')
  s.send(b'\x0e\r');s.until(b'Choose a username, password and confirmation.');s.send(b'Alice\rtestPassword42\rtestPassword42\r');r=s.until(b'Command: ')
  assert b'Welcome, Alice!' in r and b'testPassword42' not in s.history
  users=json.loads((board/'accounts.json').read_text());assert len(users)==1 and 'testPassword42' not in (board/'accounts.json').read_text()
  line(b'F',b'Select file number, U=upload, 0=back: ');line(b'U',b'Filename (');s.until(b'): ');line(b'SAMPLE.BIN',b'Exact byte size (');s.until(b'): ')
  data_bytes=b'Binary\x00 data +++ and trailing null\x00';line(str(len(data_bytes)).encode(),b'Start XMODEM CRC SEND now. Ctrl-X cancels.\r\n');s.until(b'C')
  payload=data_bytes.ljust(128,b'\x1a');frame=b'\x01\x01\xfe'+payload+binascii.crc_hqx(payload,0).to_bytes(2,'big');s.send(frame);assert s.exact(1)==b'\x06'
  s.send(frame);assert s.exact(1)==b'\x06' # duplicate ACK does not duplicate data
  s.send(b'\x04');assert s.exact(1)==b'\x06';s.until(b'awaiting sysop review.');s.until(b'[Enter] Return');line(b'',b'Command: ')
  assert (board/'uploads-pending'/'SAMPLE.BIN').read_bytes()==data_bytes and not (board/'files'/'SAMPLE.BIN').exists()
  # Corrupt CRC is retried; cancel removes the incomplete private file.
  line(b'F',b'Select file number, U=upload, 0=back: ');line(b'U',b'Filename (');s.until(b'): ');line(b'CANCEL.BIN',b'Exact byte size (');s.until(b'): ')
  line(b'4',b'Start XMODEM CRC SEND now. Ctrl-X cancels.\r\n');s.until(b'C')
  s.send(b'\x01\x01\xfe'+b'bad!'.ljust(128,b'\x1a')+b'\x00\x00');assert s.exact(1)==b'\x15'
  s.send(b'\x18');s.until(b'Upload cancelled');s.until(b'[Enter] Return');line(b'',b'Command: ')
  assert not (board/'uploads-pending'/'CANCEL.BIN').exists() and not (board/'uploads-pending'/'.CANCEL.BIN.part').exists()
  line(b'A',b'[N] Next');r=s.until(b'[0] Back: ');gallery=s.history;assert b'pack/sample.ans' in gallery and b'sample.zip/inside/sample.xb' in gallery
  # Folder ANSI, then ZIP entries in archive order (XBin, ASCII).
  line(b'1',b'Press Enter to view');s.until(b'stop: ');line(b'',b'A FOLDER ART');s.until(b'[Enter] Return to gallery: ');line(b'',b'[0] Back: ')
  line(b'2',b'Press Enter to view');s.until(b'stop: ');r=line(b'',b'[Enter] Return to gallery: ');assert b'A' in r and b'B' in r and b'C' in r and b'D' in r
  line(b'',b'[0] Back: ');line(b'3',b'Press Enter to view');s.until(b'stop: ');line(b'',b'ZIP ART');s.until(b'[Enter] Return to gallery: ')
  line(b'',b'[0] Back: ');line(b'0',b'Command: ');line(b'G',b'NO CARRIER')
  # Invalid password cannot enter; correct password authenticates same handle.
  s.send(b'ATD5\r');s.until(b'Choice: ');line(b'L',b'Handle (');s.until(b'): ');line(b'alice',b'Password (not echoed): ');line(b'wrong-password',b'Invalid handle or password.');s.until(b'Choice: ')
  line(b'L',b'Handle (');s.until(b'): ');line(b'alice',b'Password (not echoed): ');line(b'testPassword42',b'Command: ');line(b'G',b'NO CARRIER')
  print('PASS: RIP signup/login, non-echoed salted password, bad login, XMODEM CRC upload and duplicate block, quarantine, folder/ZIP ANSI and XBin gallery')
 finally:
  proc.terminate()
  try:proc.wait(timeout=5)
  except subprocess.TimeoutExpired:proc.kill();proc.wait()
  out.close();os.close(master);os.close(slave)
