#!/usr/bin/env python3
"""Exercise a release APE's console routes over a real serial PTY on Linux."""
import http.client, json, os, pathlib, pty, select, socket, subprocess, sys, tempfile, time, shutil
binary = str(pathlib.Path(sys.argv[1]).resolve())
def api(p, method, path, data=None):
    c=http.client.HTTPConnection('127.0.0.1',p,timeout=8); c.request(method,path,None if data is None else json.dumps(data),{'Content-Type':'application/json'}); r=c.getresponse(); body=r.read(); c.close(); return r.status,json.loads(body)
def wait(fn, seconds=30):
    end=time.monotonic()+seconds
    while time.monotonic()<end:
        try:
            x=fn()
            if x:return x
        except (OSError,ValueError,http.client.HTTPException):pass
        time.sleep(.05)
    raise AssertionError('timed out')
class Serial:
    def __init__(self,fd):self.fd=fd;self.buf=b''
    def send(self,b):os.write(self.fd,b)
    def until(self,marker,seconds=15):
        end=time.monotonic()+seconds
        while marker not in self.buf:
            if time.monotonic()>end:raise AssertionError((marker,self.buf[-2000:]))
            if select.select([self.fd],[],[],.1)[0]:self.buf+=os.read(self.fd,65536)
        n=self.buf.index(marker)+len(marker); out,self.buf=self.buf[:n],self.buf[n:];return out
with tempfile.TemporaryDirectory(prefix='retroweb-console-test-') as tmp:
    root=pathlib.Path(tmp);data=root/'data';data.mkdir();page=root/'page.html';page.write_text('<html><title>LOCAL PAGE</title><body>LYNXLOCALCONTENT</body></html>')
    with socket.socket() as sk:sk.bind(('127.0.0.1',0));port=sk.getsockname()[1]
    cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{port}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\n')
    master,slave=pty.openpty();s=Serial(master);log=(root/'log').open('w+');proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(cfg)],stdout=log,stderr=subprocess.STDOUT,cwd=root,env=dict(os.environ,NO_COLOR='1',LANG='C.UTF-8'))
    try:
        settings=wait(lambda:api(port,'GET','/_api/status')[1]['settings']);settings.update(virtual_modem_enabled=True,modem_serial_port=os.ttyname(slave),modem_dial_sound_enabled=False);assert api(port,'POST','/_api/settings',settings)[0]==200
        wait(lambda:'virtual Hayes modem command port ready' in (root/'log').read_text(errors='replace'))
        routes=[{'dial_number':'55521','label':'shell','route_type':'console','command':'exec /bin/sh -i'}, {'dial_number':'55523','label':'stop test','route_type':'console','command':f'echo $$ > {root}/child.pid; exec sleep 300'}]
        if shutil.which('lynx'):routes.append({'dial_number':'55522','label':'lynx','route_type':'console','command':f'exec lynx file://{page}'})
        assert api(port,'POST','/_api/modem-routes',routes)[0]==200
        wait(lambda:(root/'log').read_text(errors='replace').count('virtual Hayes modem command port ready')>=2)
        s.send(b'ATD55521\r');s.until(b'CONNECT');s.until(b'$ ')
        s.send(b'test -t 0 && test -t 1 && echo CONSOLE_TTY_OK\r');s.until(b'CONSOLE_TTY_OK\r\n');s.until(b'CONSOLE_TTY_OK\r\n')
        s.send(b'printf "NUMBER=%s\\n" "$RETROWEB_DIAL_NUMBER"\r');s.until(b'NUMBER=55521')
        s.send(b'printf "\\303\\251\\342\\224\\202\\n"\r');s.until(b'\x82\xb3')
        s.send(b'exit\r');s.until(b'NO CARRIER')
        if shutil.which('lynx'):
            s.send(b'ATD55522\r');s.until(b'CONNECT');s.until(b'LYNXLOCALCONTENT');s.send(b'q');s.until(b'want to quit?');s.send(b'y');s.until(b'NO CARRIER')
        s.send(b'ATD55523\r');s.until(b'CONNECT');wait(lambda:(root/'child.pid').exists());childpid=int((root/'child.pid').read_text())
        before=(root/'log').read_text(errors='replace').count('virtual Hayes modem command port ready')
        routes[0]['label']='shell updated'
        assert api(port,'POST','/_api/modem-routes',routes)[0]==200
        wait(lambda:(root/'log').read_text(errors='replace').count('virtual Hayes modem command port ready')>before)
        def child_gone():
            try:os.kill(childpid,0);return False
            except ProcessLookupError:return True
        wait(child_gone)
        s.send(b'AT\r');s.until(b'OK')
        print('PASS: Linux serial PTY interactive shell, input, UTF-8/CP437, dial number, exit, stop/restart' + (', Lynx' if shutil.which('lynx') else ''))
    finally:
        proc.terminate()
        try:proc.wait(timeout=10)
        except subprocess.TimeoutExpired:proc.kill();proc.wait()
        os.close(master);os.close(slave);log.close()
