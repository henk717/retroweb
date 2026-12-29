#!/usr/bin/env python3
"""Offline regression: raw-live cache, safety, variants, refresh and restart.
Usage: python3 tests/raw_live_cache_smoke.py PATH_TO_RETROWEB
"""
import gzip, hashlib, http.client, http.server, json, os, pathlib, socket, subprocess, sys, tempfile, threading, time
binary = str(pathlib.Path(sys.argv[1]).resolve())
state = {'version': 1, 'error': False, 'gone': False, 'private_switch': False, 'status_mode': False}
class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = 'HTTP/1.1'
    def log_message(self, *args): pass
    def do_CONNECT(self):
        self.send_response(502); self.send_header('Content-Length','0'); self.end_headers()
    def do_POST(self): self.respond()
    def do_GET(self): self.respond()
    def respond(self):
        path = self.path
        if path.startswith('http://'): path = '/' + path.split('/', 3)[3] if self.path.count('/') >= 3 else '/'
        headers = []
        code = 503 if state['error'] else 200
        if path in ('/gone','/missing-no-store') and state['gone']: code = 404
        if path == '/gone410' and state['gone']: code = 410
        if path == '/never': code = 404
        if path.startswith('/code/') and state['status_mode']: code=int(path.split('/')[-1])
        if path == '/redirect-after' and state['status_mode']: code=301; headers.append(('Location','/redirect-target'))
        if path == '/missing-no-store' and state['gone']: headers.append(('Cache-Control','no-store'))
        if path == '/private' or (path == '/change-private' and state['private_switch']): headers.append(('Cache-Control','private, no-store'))
        if path == '/cookie': headers.append(('Set-Cookie','token=secret'))
        if path == '/revalidate': headers.append(('Cache-Control','public, max-age=30, must-revalidate'))
        if path == '/zero-age': headers.append(('Cache-Control','max-age=0'))
        if path == '/vary-cookie': headers.append(('Vary','Cookie'))
        if path == '/vary-language': headers.append(('Vary','Accept-Language'))
        if path == '/gzip': headers.append(('Content-Encoding','gzip'))
        if path == '/binary': headers.append(('Content-Disposition','attachment; filename="fixture.cab"'))
        payload = (b'<html><a href="/next">' + str(state['version']).encode() + b'</a>\x80</html>')
        if path == '/binary': payload = b'MSCF\x00\xffbinary data'
        if path == '/corrupt': payload = b'unique integrity test payload'
        if path == '/gzip': payload = gzip.compress(b'compressed bytes', mtime=0)
        if self.command == 'POST':
            n = int(self.headers.get('Content-Length','0')); self.rfile.read(n)
            payload = b'post response'
        self.send_response(code)
        self.send_header('Content-Type', 'application/octet-stream' if path in ('/binary','/gzip') else 'text/html')
        for k,v in headers: self.send_header(k,v)
        self.send_header('Content-Length',str(len(payload))); self.end_headers()
        try: self.wfile.write(payload)
        except (BrokenPipeError,ConnectionResetError): pass
class Server(http.server.ThreadingHTTPServer): daemon_threads = True

def free_port():
    with socket.socket() as s: s.bind(('127.0.0.1',0)); return s.getsockname()[1]
def request(port, url, method='GET', headers=None, body=None):
    c = http.client.HTTPConnection('127.0.0.1',port,timeout=20)
    h = {'User-Agent':'Retro test browser', 'Connection':'close'}; h.update(headers or {})
    c.request(method,url,body=body,headers=h); r=c.getresponse(); result=(r.status,dict((k.lower(),v) for k,v in r.getheaders()),r.read()); c.close(); return result
def launch(root, port, proxyport):
    cfg=root/'config.toml'; cfg.write_text(f'listen="127.0.0.1:{port}"\ndata_dir="{root}/data"\nmail_enabled=false\nrss_feeds=[]\nmodem_profile="unlimited"\nbrowservice_enabled=false\npipeline_order=["raw_live"]\n')
    env=dict(os.environ, NO_COLOR='1', HTTP_PROXY=f'http://127.0.0.1:{proxyport}', HTTPS_PROXY=f'http://127.0.0.1:{proxyport}', http_proxy=f'http://127.0.0.1:{proxyport}', https_proxy=f'http://127.0.0.1:{proxyport}', NO_PROXY='', no_proxy='')
    log=(root/'log').open('a+'); proc=subprocess.Popen(([binary] if pathlib.Path(binary).read_bytes()[:4]==b"\x7fELF" else ['/bin/sh',binary])+['run','-c',str(cfg)],cwd=root,stdout=log,stderr=subprocess.STDOUT,env=env)
    for _ in range(400):
        if proc.poll() is not None: raise RuntimeError((root/'log').read_text())
        try:
            s=socket.create_connection(('127.0.0.1',port),1); s.close(); return proc,log
        except OSError: time.sleep(.05)
    raise RuntimeError('startup timeout')
def stop(proc, log):
    proc.terminate()
    try: proc.wait(timeout=5)
    except subprocess.TimeoutExpired: proc.kill(); proc.wait()
    log.close()
def src(result): return result[1].get('x-retroweb-source')
with tempfile.TemporaryDirectory(prefix='retroweb-raw-cache-') as d:
    root=pathlib.Path(d); up=Server(('127.0.0.1',0),Handler); threading.Thread(target=up.serve_forever,daemon=True).start()
    p=free_port(); proc,log=launch(root,p,up.server_port)
    base='http://raw.example.test'
    live='http://fallback.example.test'
    try:
        # Public synthetic names reach the fixture through the configured test
        # proxy. A backend pinned to loopback is LAN and is covered separately
        # by raw_lan_cache_smoke.py, not eligible for this public cache suite.
        r=request(p,base+'/page'); assert r[0]==200 and src(r)=='live-raw' and b'>1<' in r[2],r
        assert src(request(p,live+'/page'))=='live-raw'
        r=request(p,base+'/binary'); assert r[2]==b'MSCF\x00\xffbinary data'
        r=request(p,base+'/gzip',headers={'Accept-Encoding':'gzip'}); assert (gzip.decompress(r[2]) if r[2].startswith(b'\x1f\x8b') else r[2])==b'compressed bytes'
        assert request(p,base+'/corrupt')[0]==200
        cachedir = root/'data/cache/raw-live'
        # A live response no longer waits for cache persistence.
        deadline=time.monotonic()+10
        damaged=[]
        while time.monotonic()<deadline:
            damaged=[f for f in cachedir.glob('*.body') if f.read_bytes()==b'unique integrity test payload']
            if damaged: break
            time.sleep(.05)
        assert len(damaged)==1
        with damaged[0].open('r+b') as f: f.seek(-1,2); f.write(b'X')
        # Oversized old entries are evicted without touching unrelated files.
        filler = cachedir/'old.cache'
        with filler.open('wb') as f: f.truncate(256 * 1024 * 1024)
        os.utime(filler,(1,1)); marker=cachedir/'keep.txt'; marker.write_text('keep')
        assert request(p,base+'/evict-trigger')[0]==200
        # Budget maintenance is intentionally deferred until traffic is quiet.
        deadline=time.monotonic()+15
        while filler.exists() and time.monotonic()<deadline: time.sleep(.1)
        assert not filler.exists() and marker.read_text()=='keep'
        for path in ['/private','/cookie','/revalidate','/zero-age','/vary-cookie','/vary-language','/gone','/gone410','/missing-no-store','/change-private','/query?secret=abc','/auth','/cookie-request','/post-only']:
            if path=='/auth': request(p,base+path,headers={'Authorization':'Basic c2VjcmV0'})
            elif path=='/cookie-request': request(p,base+path,headers={'Cookie':'SID=secret'})
            elif path=='/post-only': request(p,base+path,'POST',body=b'private')
            else: request(p,base+path)
        # Every non-2xx final response can use a prior eligible success, including
        # authorization/forbidden, rate limiting and Cloudflare-specific errors.
        statuses = [300,301,302,304,400,401,403,404,410,418,429,451,500,501,502,503,504,520,521,522,523,524,525,526,527,530,599]
        for origin in (base,live):
            for code in statuses:
                assert request(p,origin+'/code/'+str(code))[0]==200
            assert request(p,origin+'/redirect-after')[0]==200
        state['status_mode']=True
        for origin in (base,live):
            for code in statuses:
                path=origin+'/code/'+str(code)
                r=request(p,path)
                assert r[0]==200 and src(r)=='raw-live-cache' and r[1].get('x-retroweb-upstream-status') in (None,str(code)),(origin,code,r)
            # 403 without a prior response and private requests must stay 403.
            assert request(p,origin+'/code/403',headers={'Cookie':'private=1'})[0] in (403,502)
            assert request(p,origin+'/code/403',headers={'Authorization':'Basic secret'})[0] in (403,502)
        # The live client follows redirects and sees the final response.
        for origin in (base,live):
            r=request(p,origin+'/redirect-after'); assert src(r)=='live-raw' and r[0]==200,r
        state['status_mode']=False
        # Previously public pages survive 404/410 on both routes, but are
        # identified as stale and a live recovery refreshes the saved version.
        assert request(p,live+'/gone')[0]==200
        assert request(p,live+'/gone410')[0]==200
        state['version']=2
        assert b'>2<' in request(p,base+'/page')[2]
        assert b'>2<' in request(p,live+'/page')[2]
        state['gone']=True
        for origin in (base,live):
            for path, upstream in [('/gone','404'),('/gone410','410')]:
                r=request(p,origin+path)
                assert r[0]==200 and src(r)=='raw-live-cache' and r[1].get('x-retroweb-upstream-status') in (None,upstream) and r[1].get('cache-control')=='no-store' and b'>1<' in r[2],(origin,path,r)
                assert r[1].get('warning','').startswith('110 '),r
                # Session, validation, writes and uncached variants do not use fallback.
                assert request(p,origin+path,headers={'Cookie':'SID=private'})[0] in (int(upstream),502)
                assert request(p,origin+path,headers={'Authorization':'Basic c2VjcmV0'})[0] in (int(upstream),502)
                assert src(request(p,origin+path,headers={'User-Agent':'Different'}))=='raw-live-cache'
                assert request(p,origin+path,'POST',body=b'private')[0] in (int(upstream),502)
            assert request(p,origin+'/never')[0] in (404,502)
        # no-store on a 404 is not saved; previously public content remains usable.
        r=request(p,base+'/missing-no-store'); assert src(r)=='raw-live-cache' and r[1].get('x-retroweb-upstream-status') in (None,'404'),r
        state['gone']=False
        assert b'>2<' in request(p,base+'/gone')[2]
        state['gone']=True
        assert b'>2<' in request(p,base+'/gone')[2]
        state['private_switch']=True; assert request(p,base+'/change-private')[0]==200
        state['error']=True
        r=request(p,base+'/page'); assert r[0]==200 and src(r)=='raw-live-cache' and b'>2<' in r[2],r
        r=request(p,live+'/page'); assert r[0]==200 and src(r)=='raw-live-cache' and b'>2<' in r[2],r
        for path in ['/private','/cookie','/revalidate','/zero-age','/vary-cookie','/change-private','/query?secret=abc','/auth','/cookie-request','/post-only','/corrupt']:
            r=request(p,base+path); assert r[0] in (404,502,503) and src(r)!='raw-live-cache',(path,r)
        # Request with session or a different representation must never receive shared cache.
        for headers in [{'Cookie':'SID=secret'}, {'Authorization':'Basic c2VjcmV0'}, {'Range':'bytes=0-3'}, {'Cache-Control':'no-cache'}, {'X-API-Key':'secret'}, {'Origin':'https://private.example'}]:
            r=request(p,base+'/page',headers=headers); assert r[0] in (502,503) and src(r)!='raw-live-cache',(headers,r)
        assert request(p,base+'/page','POST',body=b'x')[0] in (502,503)
        assert src(request(p,base+'/vary-language'))=='raw-live-cache'
        assert src(request(p,base+'/vary-language',headers={'Accept-Language':'nl'}))=='raw-live-cache'
        assert src(request(p,base+'/page',headers={'User-Agent':'Different browser','Accept':'*/*','Accept-Language':'fr'}))=='raw-live-cache'
        r=request(p,base+'/binary'); assert src(r)=='raw-live-cache' and r[2]==b'MSCF\x00\xffbinary data' and 'fixture.cab' in r[1].get('content-disposition',''),r
        r=request(p,base+'/gzip',headers={'Accept-Encoding':'gzip'}); assert src(r)=='raw-live-cache' and (gzip.decompress(r[2]) if r[2].startswith(b'\x1f\x8b') else r[2])==b'compressed bytes',r
        r=request(p,'/_proxy/'+base+'/page'); assert src(r)=='raw-live-cache' and ('/_proxy/'+base+'/next').encode() in r[2],r
        stop(proc,log); proc,log=launch(root,p,up.server_port)
        r=request(p,base+'/page'); assert src(r)=='raw-live-cache' and b'>2<' in r[2],r
        r=request(p,live+'/page'); assert src(r)=='raw-live-cache' and b'>2<' in r[2],r
        # An original request still recovers an old inline cache key and
        # promotes it for other browsers. No upstream copy of the URL exists.
        old_url=base+'/legacy-offline'
        def cache_hash(fields):
            h=hashlib.sha256()
            for field in fields:
                value=field.encode();h.update(len(value).to_bytes(8,'big'));h.update(value)
            return h.hexdigest()
        # http.client adds Accept-Encoding: identity by default.
        old_key=cache_hash(['live-raw',old_url,'','Retro test browser','','','identity',''])
        new_key=cache_hash(['live-raw',old_url,'','','','','',''])
        old_body=b'legacy raw body'
        old_meta=json.dumps(dict(content_type='text/plain',headers=[],final_url=old_url,body_sha256=hashlib.sha256(old_body).hexdigest())).encode()
        old_file=cachedir/(old_key+'.cache')
        old_file.write_bytes(len(old_meta).to_bytes(4,'big')+old_meta+old_body)
        r=request(p,old_url);assert src(r)=='raw-live-cache' and r[2]==old_body,r
        deadline=time.monotonic()+10
        while not (cachedir/(new_key+'.cache')).exists() and time.monotonic()<deadline:time.sleep(.02)
        assert old_file.exists() and (cachedir/(new_key+'.cache')).exists()
        r=request(p,old_url,headers={'User-Agent':'Third browser','Accept-Language':'nl'});assert src(r)=='raw-live-cache' and r[2]==old_body,r
        # Real network failure, not only HTTP errors.
        up.shutdown(); up.server_close()
        r=request(p,base+'/page'); assert src(r)=='raw-live-cache' and b'>2<' in r[2],r
        r=request(p,live+'/page'); assert src(r)=='raw-live-cache' and b'>2<' in r[2],r
        print('PASS: raw non-success statuses including 403/429/52x and redirects, 404/410 recovery, live refresh, privacy, variants, offline/restart, binary/gzip, portal and invalidation')
    finally:
        stop(proc,log)
        if up.socket.fileno() >= 0: up.shutdown(); up.server_close()
