#!/usr/bin/env python3
"""Exercise real DOS return plus exit-1 injection and negative evidence cases.

Linux PTY only; tests the Windows classification via an explicit test override.
The real companion runs the diagnostic door and then a wrapper changes its
successful host exit code to 1. Other cases use a protocol-compatible fake.
"""
import http.client, json, os, pathlib, pty, select, shutil, socket, subprocess, sys, tempfile, time, zipfile

def freeport():
    with socket.socket() as s: s.bind(('127.0.0.1',0)); return s.getsockname()[1]
def api(port, method, path, data=None):
    c=http.client.HTTPConnection('127.0.0.1',port,timeout=3)
    c.request(method,path,None if data is None else json.dumps(data),{'Content-Type':'application/json'})
    r=c.getresponse(); b=r.read(); c.close(); assert r.status==200,(r.status,b); return json.loads(b)
def wait(f,timeout=30):
    end=time.monotonic()+timeout
    while time.monotonic()<end:
        try:
            x=f()
            if x:return x
        except (OSError,http.client.HTTPException):pass
        time.sleep(.05)
    raise AssertionError('timeout waiting for server')
class Serial:
    def __init__(self,fd): self.fd=fd; self.buf=b''
    def send(self,b): os.write(self.fd,b)
    def until(self,marker,timeout=25):
        end=time.monotonic()+timeout
        while marker not in self.buf:
            if time.monotonic()>=end:raise AssertionError((marker,self.buf[-2000:]))
            if select.select([self.fd],[],[],.2)[0]:self.buf+=os.read(self.fd,65536)
        n=self.buf.index(marker)+len(marker); self.buf=self.buf[n:]

binary=str(pathlib.Path(sys.argv[1]).resolve())
project=pathlib.Path(__file__).resolve().parents[1]
for mode in ('real-success-reported-as-1','real-pit','no-marker','wrong-token','no-trace','recursive-shutdown','status-2'):
    with tempfile.TemporaryDirectory(prefix='rw-exit-evidence-') as tmp:
        root=pathlib.Path(tmp);data=root/'data';(data/'bbs').mkdir(parents=True)
        runtime=root/'runtime';runtime.mkdir()
        check=data/'bbs-doors/diagnostic';check.mkdir(parents=True)
        shutil.copy(project/'third_party/oxide-door-check/OXIDECHK.EXE',check/'OXIDECHK.EXE')
        (check/'door.toml').write_text('name="Diagnostic Door"\nexecutable="OXIDECHK.EXE"\ndrop_file="DORINFO1.DEF"\n')
        for name in ('commands','etc'):
            shutil.copytree(project/'third_party/dosemu-runtime'/name,runtime/name)
        shutil.copy(project/'third_party/dosemu-runtime/freedos.img',runtime/'freedos.img')
        if mode in ('real-success-reported-as-1','real-pit'):
            shutil.copy(project/'third_party/dosemu-runtime/dosemu2.com',runtime/'real.com')
            (runtime/'dosemu2.com').write_text('#!/bin/sh\n/bin/sh "$(dirname "$0")/real.com" "$@"\ncode=$?\n[ "$code" -eq 0 ] || exit "$code"\nexit 1\n')
        else:
            (runtime/'dosemu2.com').write_text('#!/bin/sh\nexec python3 "$(dirname "$0")/fake.py" "$@"\n')
            (runtime/'fake.py').write_text('''import os,re,socket,sys,time
from pathlib import Path
mode=os.environ["TEST_FAKE_MODE"]
g=socket.create_connection(("127.0.0.1",int(os.environ["RETROWEB_DOSEMU_GUARD_PORT"])))
conf=sys.argv[sys.argv.index("-I")+1]
p=int(re.search(r"tcp:127\\.0\\.0\\.1:(\\d+)",conf).group(1))
s=socket.create_connection(("127.0.0.1",p));s.sendall(b"FAKE CONNECTED\\r\\n");time.sleep(.7)
batch=Path("game/RWDOOR.BAT").read_text(); token=re.search(r"echo (RETROWEB-RETURN-[A-F0-9]+)>RWEXIT.OK",batch).group(1)
if mode!="no-marker":Path("game/RWEXIT.OK").write_text(("WRONG" if mode=="wrong-token" else token)+"\\n")
if mode!="no-trace":Path("boot.log").write_text("DOS termination requested\\nleavedos(do_doshelper:65|0) called - shutting down\\n"+("leavedos called recursively\\n" if mode=="recursive-shutdown" else ""))
Path("game/FAKESAVE.DAT").write_text("saved")
s.close();g.close();sys.exit(2 if mode=="status-2" else 1)
''')
        if mode=='real-pit':
            pit=data/'bbs-doors/pit';pit.mkdir(parents=True)
            dist=root/'dist';dist.mkdir()
            def unpack(z,d):
                with zipfile.ZipFile(z) as archive:
                    for item in archive.infolist():
                        name=item.filename.replace('\\','/')
                        if '/' in name or name in ('','.','..'):raise ValueError(name)
                        if not item.is_dir():(d/name).write_bytes(archive.read(item))
            unpack(project/'research/pit/pit417.zip',dist)
            unpack(dist/'PIT417E.ZIP',pit);unpack(dist/'PIT417G.ZIP',pit)
            for name in ('CONFIG','GAME','BATTLE'):(pit/name).mkdir()
            unpack(pit/'CONFIG.ZIP',pit/'CONFIG');unpack(pit/'GAME.ZIP',pit/'GAME')
            (pit/'door.toml').write_text('name="The Pit"\nexecutable="PIT.EXE"\narguments=["/NODE=1"]\ndrop_file="DOOR.SYS"\n')
        config=root/'config.toml';port=freeport();master,slave=pty.openpty();ser=Serial(master)
        config.write_text(f'listen="127.0.0.1:{port}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\n')
        out=(root/'server.log').open('w+');env=dict(os.environ,RETROWEB_DOSEMU_DIR=str(runtime),RETROWEB_TEST_WINDOWS_EXIT_EVIDENCE='1',RETROWEB_TEST_PORTABLE_STAGE_CLEANUP='1',TEST_FAKE_MODE=mode,NO_COLOR='1',RUST_LOG='info')
        p=subprocess.Popen(['/bin/sh',binary,'run','-c',str(config)],cwd=root,stdout=out,stderr=subprocess.STDOUT,env=env)
        try:
            settings=wait(lambda:api(port,'GET','/_api/status'))['settings']
            settings.update(virtual_modem_enabled=True,modem_serial_port=os.ttyname(slave),modem_dial_sound_enabled=False)
            api(port,'POST','/_api/settings',settings)
            wait(lambda:'virtual Hayes modem command port ready' in (root/'server.log').read_text(errors='replace'))
            ser.send(b'ATD5\r');ser.until(b'CONNECT');ser.until(b'Choice: ');ser.send(b'N\r');ser.until(b'): ');ser.send(b'Test User\r');ser.until(b'Password (not echoed): ');ser.send(b'testpass\r');ser.until(b'Confirm password: ');ser.send(b'testpass\r');ser.until(b'Command: ')
            ser.send(b'D\r');ser.until(b'Door: ');ser.send(b'3\r' if mode=='real-pit' else b'1\r')
            if mode=='real-pit':
                ser.until(b'<Space Bar>');time.sleep(.8);ser.send(b' ')
                ser.until(b'COLOR MONITOR?');time.sleep(.8);ser.send(b'Y');ser.until(b'Music. Did you hear any MUSIC');time.sleep(.8);ser.send(b'N')
                ser.until(b'ANSI');time.sleep(.8);ser.send(b'R');ser.until(b'TEST USER');time.sleep(1);ser.send(b'Hero\r')
                ser.until(b'Hero');time.sleep(1);ser.send(b'Have at you!\r');ser.until(b'Have at you!');time.sleep(1);ser.send(b'Ouch!\r')
                ser.until(b'<PRESS ANY KEY>');time.sleep(1);ser.send(b'\r');ser.until(b'FAST LOGON');time.sleep(1);ser.send(b'Y')
                ser.until(b'EXIT - THE PIT');time.sleep(1);ser.send(b'X');ser.until(b'Returned to RetroWeb BBS.',timeout=35);ser.until(b'Command: ')
                log=(root/'server.log').read_text(errors='replace');assert 'accepting completed session' in log,log
                assert not list((data/'bbs').glob('.door-run-*'))
                assert not any(x.name.upper() in ('RWDOOR.BAT','RWEXIT.OK') for x in pit.iterdir())
                ser.send(b'D\r');ser.until(b'Door: ');ser.send(b'3\r');ser.until(b'<Space Bar>');time.sleep(1);ser.send(b' ')
                ser.until(b'FAST LOGON');time.sleep(1);ser.send(b'Y');ser.until(b'Hero');ser.until(b'EXIT - THE PIT')
                time.sleep(1);ser.send(b'X');ser.until(b'Returned to RetroWeb BBS.',timeout=35);ser.until(b'Command: ')
                assert not list((data/'bbs').glob('.door-run-*'))
            elif mode=='real-success-reported-as-1':
                ser.until(b'Oxide Door Check');ser.until(b'[Q]uit:');time.sleep(.6);ser.send(b'Q')
                ser.until(b'Returned to RetroWeb BBS.',timeout=35);ser.until(b'Command: ')
                log=(root/'server.log').read_text(errors='replace');assert 'accepting completed session' in log,log
                assert not list((data/'bbs').glob('.door-run-*'))
                game=data/'bbs-doors/diagnostic';assert 'runs=1' in (game/'OXIDECHK.DAT').read_text()
                assert not any(x.name.upper() in ('RWDOOR.BAT','RWEXIT.OK') for x in game.iterdir())
            else:
                ser.until(b'FAKE CONNECTED');ser.until(b'Door failed to start or run. Returning to BBS.',timeout=20);ser.until(b'Command: ')
                log=(root/'server.log').read_text(errors='replace');assert 'door emulator exited with failure' in log,log
                stages=list((data/'bbs').glob('.door-run-*'));assert len(stages)==1,stages
                assert (stages[0]/'game/FAKESAVE.DAT').exists() and (stages[0]/'game/RWDOOR.BAT').exists()
                game=data/'bbs-doors/diagnostic';assert (game/'FAKESAVE.DAT').read_text()=='saved'
                assert not any(x.name.upper() in ('RWDOOR.BAT','RWEXIT.OK') for x in game.iterdir())
            print('PASS:',mode,flush=True)
        except BaseException:
            out.flush();print('SERVER LOG:',(root/'server.log').read_text(errors='replace')[-10000:]);raise
        finally:
            p.terminate()
            try:p.wait(timeout=5)
            except subprocess.TimeoutExpired:p.kill();p.wait()
            out.close();os.close(master);os.close(slave)
