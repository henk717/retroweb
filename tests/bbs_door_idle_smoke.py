#!/usr/bin/env python3
"""Linux PTY: let the BBS idle timeout terminate an active arcade door.
Checks the server remains alive and modem command mode returns.
"""
import http.client, json, os, pathlib, pty, select, signal, socket, subprocess, sys, tempfile, time

def freeport():
    with socket.socket() as s: s.bind(('127.0.0.1',0)); return s.getsockname()[1]
def api(port,method,path,data=None):
    c=http.client.HTTPConnection('127.0.0.1',port,timeout=3); c.request(method,path,None if data is None else json.dumps(data),{'Content-Type':'application/json'}); r=c.getresponse(); raw=r.read();c.close();assert r.status==200,(r.status,raw);return json.loads(raw)
def wait(fn,seconds=30):
    end=time.monotonic()+seconds
    while time.monotonic()<end:
        try:
            v=fn()
            if v:return v
        except (OSError,http.client.HTTPException):pass
        time.sleep(.05)
    raise AssertionError('timed out')
class Serial:
    def __init__(self,fd): self.fd=fd; self.buf=b''
    def send(self,s):os.write(self.fd,s)
    def until(self,marker,seconds=25):
        end=time.monotonic()+seconds
        while marker not in self.buf:
            if time.monotonic()>end:raise AssertionError((marker,self.buf[-2000:]))
            if select.select([self.fd],[],[],.2)[0]:self.buf+=os.read(self.fd,65536)
        n=self.buf.index(marker)+len(marker);self.buf=self.buf[n:]
def children(pid):
    result=[]
    for task in pathlib.Path('/proc',str(pid),'task').glob('*'):
        try: result += [int(x) for x in (task/'children').read_text().split()]
        except OSError: pass
    return result

def running(pid):
    try:
        state=pathlib.Path('/proc',str(pid),'stat').read_text().split(') ',1)[1][0]
        return state!='Z'
    except FileNotFoundError:return False
binary=str(pathlib.Path(sys.argv[1]).resolve())
with tempfile.TemporaryDirectory(prefix='retroweb-door-death-') as tmp:
    root=pathlib.Path(tmp);data=root/'data'; data.mkdir(); (data/'bbs').mkdir(); (data/'bbs/settings.toml').write_text('idle_timeout_seconds = 6\nbanner_delay_ms = 100\n');port=freeport(); master,slave=pty.openpty();ser=Serial(master)
    config=root/'config.toml';config.write_text(f'listen="127.0.0.1:{port}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\n')
    log=root/'server.log';out=log.open('w+')
    p=subprocess.Popen(['/bin/sh',binary,'run','-c',str(config)],cwd=root,stdout=out,stderr=subprocess.STDOUT,env=dict(os.environ,NO_COLOR='1',RUST_LOG='info'))
    child=None
    try:
        settings=wait(lambda:api(port,'GET','/_api/status'))['settings'];settings.update(virtual_modem_enabled=True,modem_serial_port=os.ttyname(slave),modem_dial_sound_enabled=False)
        api(port,'POST','/_api/settings',settings);wait(lambda:'virtual Hayes modem command port ready' in log.read_text(errors='replace'))
        ser.send(b'ATD5\r');ser.until(b'CONNECT');ser.until(b'Choice: ');ser.send(b'N\r');ser.until(b'): ');ser.send(b'Test User\r');ser.until(b'Password (not echoed): ');ser.send(b'testpass\r');ser.until(b'Confirm password: ');ser.send(b'testpass\r');ser.until(b'Command: ')
        ser.send(b'D\r');ser.until(b'Door: ');ser.send(b'1\r');ser.until(b'Choice: ')
        child=wait(lambda:next((x for x in children(p.pid) if b'dosemu2.com' in pathlib.Path('/proc',str(x),'cmdline').read_bytes()),None))
        assert running(child)
        ser.until(b'NO CARRIER',seconds=15)
        wait(lambda:not running(child),10)
        assert p.poll() is None
        ser.send(b'AT\r'); ser.until(b'OK')
        print('PASS: idle timeout stops active DOS child and returns to modem; server stays alive (Linux PTY)')
    except BaseException:
        out.flush();print('SERVER LOG:',log.read_text(errors='replace')[-6000:]);raise
    finally:
        if p.poll() is None:p.kill();p.wait()
        if child is not None and running(child):os.kill(child,signal.SIGKILL)
        os.close(master);os.close(slave);out.close()
