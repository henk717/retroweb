#!/usr/bin/env python3
"""Real Chromium download stays alive past tab idle while bytes flow to client."""
import http.client, http.server, json, os, pathlib, re, signal, socket, subprocess, sys, tempfile, threading, time, urllib.parse
binary=str(pathlib.Path(sys.argv[1]).resolve()); browser=str(pathlib.Path(sys.argv[2]).resolve())
real=os.environ.get('BV_LIFECYCLE_REAL')=='1'; tab_wait=30 if real else 4; segments=160 if real else 32
class Fixture(http.server.BaseHTTPRequestHandler):
    def log_message(self,*args): pass
    def do_GET(self):
        if self.path=='/file':
            self.send_response(200); self.send_header('Content-Length',str(segments*32768)); self.send_header('Content-Disposition','attachment; filename="slow.bin"'); self.end_headers()
            try:
                for _ in range(segments): self.wfile.write(b'x'*32768); self.wfile.flush(); time.sleep(.25)
            except OSError: pass
        else:
            body=b'<html><title>Download</title><script>setTimeout(function(){location.href="/file"},500)</script>Downloading</html>'
            self.send_response(200); self.send_header('Content-Length',str(len(body))); self.end_headers(); self.wfile.write(body)
def wait(f,secs,label):
    end=time.monotonic()+secs
    while time.monotonic()<end:
        try:
            value=f()
            if value: return value
        except (OSError,ValueError,http.client.HTTPException): pass
        time.sleep(.1)
    raise AssertionError('timeout: '+label)
def get(port,path):
    c=http.client.HTTPConnection('127.0.0.1',port,timeout=15); c.request('GET',path,headers={'Host':'example.test:88','Connection':'close'}); r=c.getresponse(); b=r.read(); c.close(); return r.status,b
def targets(port):
    c=http.client.HTTPConnection('127.0.0.1',port,timeout=2);c.request('GET','/json/list'); r=c.getresponse();v=json.loads(r.read());c.close();return v
with tempfile.TemporaryDirectory(prefix='retroweb-dl-idle-') as tmp:
    root=pathlib.Path(tmp); fixture=http.server.ThreadingHTTPServer(('127.0.0.1',0),Fixture);fixture.daemon_threads=True;threading.Thread(target=fixture.serve_forever,daemon=True).start()
    s=socket.socket();s.bind(('127.0.0.1',0));port=s.getsockname()[1];s.close()
    cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{port}"\ndata_dir="{root}/data"\nmail_enabled=false\nbrowservice_enabled=true\nrss_feeds=[]\n')
    log=(root/'log').open('w+');env=dict(os.environ,RETROWEB_BROWSER_BIN=browser,RETROWEB_TEST_TAB_IDLE_MS='4000',RETROWEB_TEST_BROWSER_IDLE_MS='20000',NO_COLOR='1')
    runner=[binary] if pathlib.Path(binary).read_bytes()[:4]==b'\x7fELF' else ['/bin/sh',binary]
    proc=subprocess.Popen(runner+['run','-c',str(cfg)],cwd=root,stdout=log,stderr=log,start_new_session=True,env=env)
    try:
        logs=lambda:(root/'log').read_text(errors='replace')
        ppp=int(wait(lambda:(re.search(r'Transparent HTTP Capture\s*:\s*127\.0\.0\.1:(\d+)',logs()) or [None,None])[1],30,'listener'))
        url=f'http://127.0.0.1:{fixture.server_port}/page';q=urllib.parse.urlencode({'wid':'dltest','u':url,'w':640,'h':480,'s':'test'})
        assert get(ppp,'/__bv__/frame.jpg?'+q)[0]==200
        cdp=int(wait(lambda:(re.search(r'Browservice active on local CDP 127\.0\.0\.1:(\d+)',logs()) or [None,None])[1],15,'CDP'))
        target=wait(lambda:next((t for t in targets(cdp) if t.get('url','').endswith('/page')),None),10,'download tab')['id']
        action='/__bv__/act?'+urllib.parse.urlencode({'wid':'dltest','u':url,'w':640,'h':480,'op':'poll'})
        def notice():
            code,body=get(ppp,action)
            assert code==200,(code,body)
            ds=json.loads(body)['downloads']; return ds[0] if ds else None
        dl=wait(notice,10,'download notice')
        result=[]
        def download():
            try: result.append(get(ppp,urllib.parse.urlsplit(dl['url']).path))
            except Exception as exc: result.append(exc)
        t=threading.Thread(target=download,daemon=True);t.start()
        time.sleep(tab_wait+1.5)
        assert t.is_alive(), 'fixture download finished too soon to test idle'
        assert any(x['id']==target for x in targets(cdp)), 'active download target closed'
        t.join(segments*.25+15);assert result and isinstance(result[0],tuple),result
        status,data=result[0];assert status==200 and len(data)==segments*32768,(status,len(data))
        wait(lambda:not any(x['id']==target for x in targets(cdp)),tab_wait+8,'download tab closes after transfer')
        print('PASS: real streaming download kept its tab alive, then tab closed after completion')
        # A disconnected client must not be retained merely because Chromium's
        # own download continues in the background.
        url=f'http://127.0.0.1:{fixture.server_port}/page2'
        q=urllib.parse.urlencode({'wid':'aborted','u':url,'w':640,'h':480,'s':'test'})
        assert get(ppp,'/__bv__/frame.jpg?'+q)[0]==200
        target2=wait(lambda:next((t for t in targets(cdp) if t.get('url','').endswith('/page2')),None),10,'aborted tab')['id']
        action='/__bv__/act?'+urllib.parse.urlencode({'wid':'aborted','u':url,'w':640,'h':480,'op':'poll'})
        dl2=wait(notice,10,'second download notice')
        sock=socket.create_connection(('127.0.0.1',ppp),timeout=5)
        path=urllib.parse.urlsplit(dl2['url']).path
        sock.sendall(('GET '+path+' HTTP/1.0\r\nHost: example.test:88\r\nConnection: close\r\n\r\n').encode())
        sock.recv(1024);sock.shutdown(socket.SHUT_RDWR);sock.close()
        wait(lambda:not any(x['id']==target2 for x in targets(cdp)),tab_wait+8,'disconnected client tab cleanup')
        print('PASS: disconnected download does not retain the tab')
    except Exception:
        print('--- RetroWeb log ---\n'+logs()[-12000:],file=sys.stderr);raise
    finally:
        try:os.killpg(proc.pid,signal.SIGTERM)
        except ProcessLookupError:pass
        try:proc.wait(timeout=10)
        except subprocess.TimeoutExpired:os.killpg(proc.pid,signal.SIGKILL);proc.wait()
        fixture.shutdown();fixture.server_close();log.close()
