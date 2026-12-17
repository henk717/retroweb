#!/usr/bin/env python3
"""Linux PTY integration: separate DOSEMU2 APE companion, diagnostic, and The Pit.

Usage: python3 tests/bbs_door_ape_smoke.py /absolute/path/retroweb.com /absolute/path/pit417.zip
The Pit is a user-supplied test fixture and is never included in release files.
"""
import http.client, json, os, pathlib, pty, select, socket, subprocess, sys, tempfile, time, zipfile


def freeport():
    with socket.socket() as s: s.bind(('127.0.0.1', 0)); return s.getsockname()[1]

def api(port, method, path, data=None):
    c=http.client.HTTPConnection('127.0.0.1',port,timeout=5)
    c.request(method,path,None if data is None else json.dumps(data),{'Content-Type':'application/json'})
    r=c.getresponse(); raw=r.read(); c.close(); assert r.status == 200,(r.status,raw); return json.loads(raw)

def wait(f,timeout=40):
    end=time.monotonic()+timeout
    while time.monotonic()<end:
        try:
            x=f()
            if x:return x
        except (OSError,http.client.HTTPException):pass
        time.sleep(.05)
    raise AssertionError('server startup timeout')

def unpack(zip_path, dest):
    with zipfile.ZipFile(zip_path) as z:
        for info in z.infolist():
            name=info.filename.replace('\\','/')
            if '/' in name or name in ('','.','..'): raise ValueError(name)
            if not info.is_dir(): (dest/name).write_bytes(z.read(info))

class Serial:
    def __init__(self,fd):self.fd=fd;self.buf=b''
    def send(self,b): os.write(self.fd,b)
    def until(self,marker,timeout=20):
        end=time.monotonic()+timeout
        while marker not in self.buf:
            remaining=end-time.monotonic()
            if remaining<=0: raise AssertionError((marker,self.buf[-2500:]))
            if select.select([self.fd],[],[],min(.2,remaining))[0]:self.buf+=os.read(self.fd,65536)
        n=self.buf.index(marker)+len(marker); out,self.buf=self.buf[:n],self.buf[n:];return out

root_project=pathlib.Path(__file__).resolve().parents[1]
binary=str(pathlib.Path(sys.argv[1]).resolve()); archive=pathlib.Path(sys.argv[2]).resolve()
with tempfile.TemporaryDirectory(prefix='RetroWeb DOS Door ') as tmp:
    root=pathlib.Path(tmp);data=root/'data'; doors=data/'bbs-doors'; check=doors/'diagnostic'; pit=doors/'pit';dist=root/'dist'
    for d in (pit,dist,data/'bbs'):d.mkdir(parents=True,exist_ok=True)
    check.mkdir(parents=True); (check/'OXIDECHK.EXE').write_bytes((root_project/'third_party/oxide-door-check/OXIDECHK.EXE').read_bytes())
    (check/'door.toml').write_text('name="Diagnostic Door"\nexecutable="OXIDECHK.EXE"\ndrop_file="DORINFO1.DEF"\n')
    (data/'bbs/settings.toml').write_text('idle_timeout_seconds = 120\n')
    incomplete = doors/'incomplete'; incomplete.mkdir()
    (incomplete/'door.toml').write_text('name="Missing game"\nexecutable="MISSING.EXE"\ndrop_file="DOOR.SYS"\n')
    placeholder = doors/'placeholder'; placeholder.mkdir()
    (placeholder/'door.toml').write_text('name="Placeholder game"\nexecutable="GAME.EXE"\ndrop_file="DOOR.SYS"\n')
    bad_toml = doors/'bad-toml'; bad_toml.mkdir()
    (bad_toml/'door.toml').write_text('name = [bad\n')
    no_manifest = doors/'no-manifest'; no_manifest.mkdir()
    bad_drop = doors/'bad-drop'; bad_drop.mkdir()
    (bad_drop/'door.toml').write_text('name="Invalid drop"\nexecutable="PIT.EXE"\ndrop_file="NOT-A-DROP"\n')
    unpack(archive,dist);unpack(dist/'PIT417E.ZIP',pit);unpack(dist/'PIT417G.ZIP',pit)
    for name in ('CONFIG','GAME','BATTLE'):(pit/name).mkdir()
    unpack(pit/'CONFIG.ZIP',pit/'CONFIG'); unpack(pit/'GAME.ZIP',pit/'GAME')
    (pit/'door.toml').write_text('name="The Pit"\nexecutable="PIT.EXE"\narguments=["/NODE=1"]\ndrop_file="DOOR.SYS"\n')
    master,slave=pty.openpty();line=Serial(master);serial=os.ttyname(slave);port=freeport()
    config=root/'config.toml';config.write_text(f'listen="127.0.0.1:{port}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\n')
    log=root/'server.log';out=log.open('w+')
    env=dict(os.environ,NO_COLOR='1',RUST_LOG='info')
    proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(config)],cwd=root,stdout=out,stderr=subprocess.STDOUT,env=env)
    try:
        def status():
            if proc.poll() is not None: raise RuntimeError(log.read_text(errors='replace'))
            return api(port,'GET','/_api/status')
        settings=wait(status)['settings']; settings.update(virtual_modem_enabled=True,modem_serial_port=serial,modem_dial_sound_enabled=False)
        api(port,'POST','/_api/settings',settings);wait(lambda:'virtual Hayes modem command port ready' in log.read_text(errors='replace'))
        line.send(b'ATD5\r');line.until(b'CONNECT');line.until(b'Choice: ');line.send(b'N\r');line.until(b'): ');line.send(b'Test User\r');line.until(b'Password (not echoed): ');line.send(b'testpass\r');line.until(b'Confirm password: ');line.send(b'testpass\r');line.until(b'Command: ')
        # Opening and cancelling the menu must not extract the runtime.
        assert not list((data/'bbs').glob('dosemu-runtime-*'))
        line.send(b'D\r');menu = line.until(b'Door: ');assert b'My DOS Door' not in menu and b'Missing game' not in menu and b'Placeholder game' not in menu
        console=log.read_text(errors='replace')
        for marker in ('DOS door rejected', 'placeholder', 'GAME.EXE', 'incomplete', 'MISSING.EXE', 'bad-toml', 'invalid door.toml', 'no-manifest', 'cannot read door.toml', 'bad-drop', 'unsupported drop_file'):
            assert marker in console, (marker, console[-5000:])
        assert '_example-door' not in console
        assert not list((data/'bbs').glob('dosemu-runtime-*'))
        line.send(b'0\r'); line.until(b'Command: ')
        assert not list((data/'bbs').glob('dosemu-runtime-*'))
        # Selecting a door lazily installs the separate companion and its source.
        line.send(b'D\r');line.until(b'Door: ');line.send(b'1\r');line.until(b'Oxide Door Check');line.until(b'Caller: Test User');line.until(b'[Q]uit:')
        runtimes=list((data/'bbs').glob('dosemu-runtime-*')); assert len(runtimes)==1, runtimes
        runtime=runtimes[0]; assert (runtime/'dosemu2.com').is_file() and (runtime/'freedos.img').is_file()
        assert (runtime/'NOTICE.txt').is_file() and (runtime/'COPYING.DOSEMU.txt').is_file()
        with zipfile.ZipFile(runtime/'DOSEMU2-MODIFIED-SOURCE.zip') as source:
            assert 'dosemu2-source/src/dosext/mfs/retroweb_region_locks.h' in source.namelist()
            assert 'dosemu2-source/src/dosext/mfs/share.c' in source.namelist()
        assert not list((data/'bbs').glob('.dosemu-install-*'))
        installed_mtime=(runtime/'dosemu2.com').stat().st_mtime_ns
        time.sleep(.6);line.send(b'Q');line.until(b'Returning to OxideBB');line.until(b'Returned to RetroWeb BBS.');line.until(b'Command: ')
        assert 'runs=1' in (check/'OXIDECHK.DAT').read_text()
        assert not list((data/'bbs').glob('.door-run-*')), 'normal diagnostic exit left a staged directory'
        assert not (check/'DORINFO1.DEF').exists() and not (check/'DOOR.SYS').exists()
        # A second launch proves that writes from the first run were copied back.
        line.send(b'D\r'); line.until(b'Door: '); line.send(b'1\r')
        line.until(b'Previous runs: 1'); line.until(b'Current runs: 2'); line.until(b'[Q]uit:')
        time.sleep(.6); line.send(b'Q'); line.until(b'Returned to RetroWeb BBS.'); line.until(b'Command: ')
        assert 'runs=2' in (check/'OXIDECHK.DAT').read_text()
        assert not list((data/'bbs').glob('.door-run-*')), 'second diagnostic exit left a staged directory'
        assert list((data/'bbs').glob('dosemu-runtime-*')) == [runtime]
        assert (runtime/'dosemu2.com').stat().st_mtime_ns == installed_mtime
        # Real Pit, normal ANSI interface, through BBS serial and emulated COM1.
        line.send(b'D\r');line.until(b'Door: ');line.send(b'3\r');line.until(b'<Space Bar>');time.sleep(.8);line.send(b' ')
        line.until(b'COLOR MONITOR?');time.sleep(.8);line.send(b'Y');line.until(b'Music. Did you hear any MUSIC');time.sleep(.8);line.send(b'N')
        line.until(b'ANSI');time.sleep(.8);line.send(b'R');line.until(b'TEST USER');time.sleep(1);line.send(b'Hero\r')
        line.until(b'Hero');time.sleep(1);line.send(b'Have at you!\r');line.until(b'Have at you!');time.sleep(1);line.send(b'Ouch!\r')
        line.until(b'<PRESS ANY KEY>');time.sleep(1);line.send(b'\r');line.until(b'FAST LOGON');time.sleep(1);line.send(b'Y')
        line.until(b'EXIT - THE PIT');time.sleep(1);line.send(b'X');line.until(b'Returned to RetroWeb BBS.',timeout=35);line.until(b'Command: ')
        # Re-enter; the saved player skips first-run setup and retains their alias.
        line.send(b'D\r');line.until(b'Door: ');line.send(b'3\r');line.until(b'<Space Bar>');time.sleep(1);line.send(b' ')
        line.until(b'FAST LOGON');time.sleep(1);line.send(b'Y');line.until(b'Hero');line.until(b'EXIT - THE PIT')
        time.sleep(1);line.send(b'A');line.until(b'Trainees');time.sleep(1);line.send(b'A');line.until(b'Direction Control')
        time.sleep(1);line.send(b'5');line.until(b'PASSED your move')  # A real combat turn over COM1.
        # Stop while a door is active using guarded Hayes escape.
        time.sleep(1.5);line.send(b'+++');line.until(b'\r\nOK\r\n',timeout=8);line.send(b'ATH\r');line.until(b'NO CARRIER')
        line.send(b'AT\r');line.until(b'OK');assert not list((data/'bbs').glob('.door-run-*'))
        print('PASS: normal and hangup stage cleanup; console reports rejected doors; lazy DOS runtime and matching source extraction; BBS serial -> diagnostic and The Pit DOS doors; normal return, player save/restart, arena entry and combat turn, guarded hangup and modem recovery (separate DOSEMU2 process, Linux PTY)')
    except BaseException:
        out.flush(); print('\nSERVER LOG:\n',log.read_text(errors='replace')[-6000:]);raise
    finally:
        proc.terminate()
        try:proc.wait(timeout=5)
        except subprocess.TimeoutExpired:proc.kill();proc.wait()
        os.close(master);os.close(slave);out.close()
