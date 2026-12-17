#!/usr/bin/env python3
"""End-to-end backend lifetime test with a real Chromium CDP target.

Debug builds accept short timers for this test; release builds ignore the test
variables. Set BV_LIFECYCLE_REAL=1 for the full 30s/600s timing test.
"""
import http.client, http.server, json, os, pathlib, re, signal, socket, subprocess, sys, tempfile, threading, time, urllib.parse

binary = str(pathlib.Path(sys.argv[1]).resolve())
browser = str(pathlib.Path(sys.argv[2]).resolve())
real = os.environ.get('BV_LIFECYCLE_REAL') == '1'
tab_wait = 30 if real else 4
browser_wait = 600 if real else 12
cookie_hits = []
class Fixture(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args): pass
    def do_GET(self):
        cookie_hits.append((self.path, self.headers.get('Cookie', '')))
        if self.path.startswith('/noise'):
            body=b'ok'
        else:
            body=b'''<html><title>lifecycle fixture</title><script>setInterval(function(){fetch('/noise?x='+Date.now())},150)</script><body>busy page</body></html>'''
        self.send_response(200)
        if not self.path.startswith('/noise'):
            self.send_header('Set-Cookie','lifetime=keep; Path=/; Max-Age=3600')
        self.send_header('Content-Length',str(len(body))); self.end_headers()
        try: self.wfile.write(body)
        except OSError: pass

def wait(fn, seconds, desc):
    end=time.monotonic()+seconds
    while time.monotonic()<end:
        try:
            result=fn()
            if result: return result
        except (OSError, ValueError, http.client.HTTPException): pass
        time.sleep(1 if seconds > 60 else .12)
    raise AssertionError('timed out: '+desc)

def request(port,path):
    conn=http.client.HTTPConnection('127.0.0.1',port,timeout=15)
    conn.request('GET',path,headers={'Host':'example.test:88','Connection':'close'})
    r=conn.getresponse(); body=r.read(); code=r.status; conn.close()
    return code,body

def targets(port):
    conn=http.client.HTTPConnection('127.0.0.1',port,timeout=2)
    conn.request('GET','/json/list'); r=conn.getresponse(); data=json.loads(r.read()); conn.close(); return data

with tempfile.TemporaryDirectory(prefix='retroweb-lifecycle-') as tmp:
    root=pathlib.Path(tmp)
    fixture=http.server.ThreadingHTTPServer(('127.0.0.1',0),Fixture)
    fixture.daemon_threads=True; threading.Thread(target=fixture.serve_forever,daemon=True).start()
    s=socket.socket(); s.bind(('127.0.0.1',0)); web=s.getsockname()[1]; s.close()
    cfg=root/'config.toml'; cfg.write_text(f'listen="127.0.0.1:{web}"\ndata_dir="{root}/data"\nmail_enabled=false\nbrowservice_enabled=true\nrss_feeds=[]\n')
    log=(root/'log').open('w+'); env=dict(os.environ,RETROWEB_BROWSER_BIN=browser,NO_COLOR='1')
    if not real: env.update(RETROWEB_TEST_TAB_IDLE_MS='4000',RETROWEB_TEST_BROWSER_IDLE_MS='12000')
    runner=[binary] if pathlib.Path(binary).read_bytes()[:4]==b'\x7fELF' else ['/bin/sh',binary]
    proc=subprocess.Popen(runner+['run','-c',str(cfg)],cwd=root,stdout=log,stderr=log,start_new_session=True,env=env)
    try:
        def logs(): return (root/'log').read_text(errors='replace')
        ppp=int(wait(lambda: (re.search(r'Transparent HTTP Capture\s*:\s*127\.0\.0\.1:(\d+)',logs()) or [None,None])[1],30,'private HTTP listener'))
        def frame(wid, suffix):
            url=f'http://127.0.0.1:{fixture.server_port}/{suffix}'
            query=urllib.parse.urlencode({'wid':wid,'u':url,'w':640,'h':480,'s':'test'})
            code,body=request(ppp,'/__bv__/frame.jpg?'+query)
            assert code==200 and body[:2]==b'\xff\xd8',(wid,code,body[:100])
        frame('clientA','a')
        cdp=int(wait(lambda: (re.search(r'Browservice active on local CDP 127\.0\.0\.1:(\d+)',logs()) or [None,None])[1],20,'browser CDP'))
        def target(suffix):
            return next((x for x in targets(cdp) if x.get('url','').endswith('/'+suffix)),None)
        target_a=wait(lambda:target('a'),10,'client A target')['id']
        # Record the actual browser root process, not just its CDP socket.
        ps=subprocess.check_output(['ps','-eo','pid=,args='],text=True)
        browser_pids=[int(line.strip().split(None,1)[0]) for line in ps.splitlines()
                      if f'--remote-debugging-port={cdp}' in line and '--type=' not in line]
        assert browser_pids, 'could not find backend browser process'
        frame('clientB','b')
        target_b=wait(lambda:target('b'),10,'client B target')['id']
        assert target_a != target_b
        start=time.monotonic()
        # Only B requests viewport images; A's page is still doing its own network
        # requests but this must not stop A from expiring.
        while time.monotonic()-start < tab_wait+2:
            frame('clientB','b'); time.sleep(min(1,tab_wait/4))
        wait(lambda: not any(t['id']==target_a for t in targets(cdp)),8,'inactive busy-page target closure')
        assert any(t['id']==target_b for t in targets(cdp)), 'image requests did not keep B alive'
        assert len([x for x in cookie_hits if x[0].startswith('/noise')])>1, 'busy page fixture did not run'
        print('PASS: busy page expired; independent image requests keep other target alive',flush=True)
        # Cookie remains within a live browser even after a tab closed.
        frame('clientC','cookie-before')
        last_client_activity=time.monotonic()
        wait(lambda:any(path.startswith('/cookie-before') for path,_ in cookie_hits),5,'cookie test request')
        assert any('lifetime=keep' in cookie for path,cookie in cookie_hits if path.startswith('/cookie-before')),cookie_hits[-10:]
        wait(lambda:not any(t['id']==target_b for t in targets(cdp)),tab_wait+8,'B closes after image requests stop')
        print('PASS: tab timeout preserves cookies while browser remains active',flush=True)
        if os.environ.get('BV_TAB_ONLY') == '1': sys.exit(0)
        # Timing is measured from the last client request, not from tab closure.
        def browser_gone():
            try: targets(cdp); return False
            except (OSError,http.client.HTTPException): return True
        wait(browser_gone,browser_wait+8,'browser inactivity shutdown')
        elapsed=time.monotonic()-last_client_activity
        def all_gone():
            for pid in browser_pids:
                try: os.kill(pid,0); return False
                except ProcessLookupError: pass
            return True
        wait(all_gone,8,'backend browser process exit')
        assert browser_wait-1 <= elapsed <= browser_wait+7, ('incorrect browser timeout', elapsed, browser_wait)
        assert 'Stopping Browservice browser after 10 minutes' in logs()
        frame('clientD','cookie-after')
        wait(lambda:any(path.startswith('/cookie-after') for path,_ in cookie_hits),10,'new browser request')
        assert all('lifetime=keep' not in cookie for path,cookie in cookie_hits if path.startswith('/cookie-after')),cookie_hits[-10:]
        print('PASS: browser exited and new isolated profile cleared persistent cookie',flush=True)
    except Exception:
        print('--- RetroWeb log ---\n'+logs()[-10000:],file=sys.stderr)
        raise
    finally:
        try: os.killpg(proc.pid,signal.SIGTERM)
        except ProcessLookupError: pass
        try: proc.wait(timeout=10)
        except subprocess.TimeoutExpired: os.killpg(proc.pid,signal.SIGKILL); proc.wait()
        fixture.shutdown(); fixture.server_close(); log.close()
