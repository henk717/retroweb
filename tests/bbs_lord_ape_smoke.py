#!/usr/bin/env python3
"""Linux serial PTY: user-provided LORD.ZIP and pre-initialized LORD.DAT.
Usage: bbs_lord_ape_smoke.py retroweb.com LORD.ZIP LORD.DAT
Never runs LORDCFG against existing game data.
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
    def until_any(self,markers,timeout=30):
        end=time.monotonic()+timeout
        while True:
            found=[(self.buf.index(m),m) for m in markers if m in self.buf]
            if found:
                pos,m=min(found); self.buf=self.buf[pos+len(m):]; return m
            remaining=end-time.monotonic()
            if remaining<=0: raise AssertionError((markers,self.buf[-2500:]))
            if select.select([self.fd],[],[],min(.2,remaining))[0]:self.buf+=os.read(self.fd,65536)
    def until(self,marker,timeout=20):
        end=time.monotonic()+timeout
        while marker not in self.buf:
            remaining=end-time.monotonic()
            if remaining<=0: raise AssertionError((marker,self.buf[-2500:]))
            if select.select([self.fd],[],[],min(.2,remaining))[0]:self.buf+=os.read(self.fd,65536)
        n=self.buf.index(marker)+len(marker); out,self.buf=self.buf[:n],self.buf[n:];return out

root_project=pathlib.Path(__file__).resolve().parents[1]
binary=str(pathlib.Path(sys.argv[1]).resolve());archive=pathlib.Path(sys.argv[2]).resolve();initial_dat=pathlib.Path(sys.argv[3]).resolve()
with tempfile.TemporaryDirectory(prefix='RetroWeb LORD test ') as tmp:
    root=pathlib.Path(tmp);data=root/'data';lord=data/'bbs-doors/lord';lord.mkdir(parents=True);(data/'bbs').mkdir()
    unpack(archive,lord)
    node=(lord/'NODE0.DAT').read_text().replace('node 0','node 1').replace('BBSTYPE Local','BBSTYPE DOORSYS').replace('C:\\LORD\\','C:\\').replace('NOOPEN',';NOOPEN').replace('NORESET',';NORESET')
    (lord/'NODE1.DAT').write_bytes(node.replace('\n','\r\n').encode());(lord/'LORD.DAT').write_bytes(initial_dat.read_bytes())
    (lord/'door.toml').write_text('name="Legend of the Red Dragon"\nexecutable="START.BAT"\narguments=["1"]\ndrop_file="DOOR.SYS"\n')
    original_start=(lord/'START.BAT').read_bytes();(data/'bbs/settings.toml').write_text('idle_timeout_seconds = 180\n')
    master,slave=pty.openpty();line=Serial(master);serial=os.ttyname(slave);port=freeport()
    config=root/'config.toml';config.write_text(f'listen="127.0.0.1:{port}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\n')
    log=root/'server.log';out=log.open('w+');proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(config)],cwd=root,stdout=out,stderr=subprocess.STDOUT,env=dict(os.environ,NO_COLOR='1',RUST_LOG='info'))
    try:
        def status():
            if proc.poll() is not None: raise RuntimeError(log.read_text(errors='replace'))
            return api(port,'GET','/_api/status')
        settings=wait(status)['settings'];settings.update(virtual_modem_enabled=True,modem_serial_port=serial,modem_dial_sound_enabled=False)
        api(port,'POST','/_api/settings',settings);wait(lambda:'virtual Hayes modem command port ready' in log.read_text(errors='replace'))
        line.send(b'ATD5\r');line.until(b'CONNECT');line.until(b'Choice: ');line.send(b'N\r');line.until(b'): ');line.send(b'Test User\r');line.until(b'Password (not echoed): ');line.send(b'testpass\r');line.until(b'Confirm password: ');line.send(b'testpass\r');line.until(b'Command: ')
        def start():
            line.send(b'D\r');m=line.until(b'Door: ');assert b'[1] Legend of the Red Dragon' in m;line.send(b'1\r')
            for _ in range(18):
                try: m=line.until_any([b'Press a key',b'more',b'MORE',b'Your choice, warrior?'],timeout=8)
                except AssertionError: m=b'timed intro'
                time.sleep(.7)
                if m==b'Your choice, warrior?': line.send(b'E');break
                line.send(b'\r')
            else: raise AssertionError('LORD intro did not reach menu')
        start();line.until(b'never visted the realm',timeout=30);line.until(b'Your choice?');time.sleep(.5);line.send(b'Y');line.until(b'Name: ');time.sleep(.5);line.send(b'Veil\r');line.until(b'Veil');time.sleep(.5);line.send(b'Y');line.until(b'And your gender?');time.sleep(.5);line.send(b'M');line.until(b'Pick one.');time.sleep(.5);line.send(b'K');line.until(b'MORE');time.sleep(.5);line.send(b'\r');line.until(b'MORE');time.sleep(.5);line.send(b'\r');line.until(b'MORE');time.sleep(.5);line.send(b'\r');line.until(b'ontinue',timeout=20);time.sleep(.5);line.send(b'C');line.until(b'Town Square',timeout=20);line.until(b'Your command,');time.sleep(.5);line.send(b'Q');line.until(b'Quit game?');time.sleep(.5);line.send(b'Y');line.until(b'Returned to RetroWeb BBS.',timeout=40);line.until(b'Command: ')
        assert (lord/'PLAYER.DAT').stat().st_size>0;assert (lord/'START.BAT').read_bytes()==original_start;assert not (lord/'RWMODE.COM').exists() and not (lord/'RWLORD.BAT').exists();assert not list((data/'bbs').glob('.door-run-*'))
        start();line.until(b'Veil',timeout=30);line.until(b'already been on today',timeout=30)
        time.sleep(.5);line.send(b'\r');line.until(b'MORE');time.sleep(.5);line.send(b'\r');line.until(b'ontinue',timeout=25);time.sleep(.5);line.send(b'C');line.until(b'Your command,',timeout=25);time.sleep(.5);line.send(b'Q');line.until(b'Quit game?');time.sleep(.5);line.send(b'Y');line.until(b'Returned to RetroWeb BBS.',timeout=40);line.until(b'Command: ')
        assert not list((data/'bbs').glob('.door-run-*'))
        print('PASS: actual LORD 4.07 via unchanged START.BAT, native DOS mode-4 support, node 1 COM1 and DOOR.SYS, character creation, saved player reload, normal BBS return and stage cleanup (Linux PTY)')
    except BaseException:
        out.flush();print('UNREAD SERIAL:',repr(line.buf[-5000:]));print('SERVER LOG:',log.read_text(errors='replace')[-6000:]);raise
    finally:
        proc.terminate()
        try:proc.wait(timeout=5)
        except subprocess.TimeoutExpired:proc.kill();proc.wait()
        os.close(master);os.close(slave);out.close()
