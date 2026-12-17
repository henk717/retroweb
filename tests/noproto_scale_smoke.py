#!/usr/bin/env python3
"""Large-list and concurrent-request regression. Uses only generated local data."""
import concurrent.futures, http.client, http.server, os, pathlib, socket, subprocess, sys, tempfile, threading, time
binary = str(pathlib.Path(sys.argv[1]).resolve())
class Server(http.server.ThreadingHTTPServer): daemon_threads = True
class Proto(http.server.BaseHTTPRequestHandler):
    def log_message(self,*a): pass
    def do_GET(self):
        self.send_response(200); self.send_header('Cache-Control','no-store'); self.send_header('Content-Length','5'); self.end_headers(); self.wfile.write(b'PROTO')
class Archive(http.server.BaseHTTPRequestHandler):
    def log_message(self,*a): pass
    def do_GET(self):
        self.send_response(200); self.send_header('Content-Type','text/plain'); self.send_header('Content-Length','7'); self.end_headers(); self.wfile.write(b'ARCHIVE')
def request(p,url):
    start=time.monotonic(); c=http.client.HTTPConnection('127.0.0.1',p,timeout=40)
    c.request('GET',url,headers={'Connection':'close','User-Agent':'scale-test'}); r=c.getresponse(); body=r.read(); c.close(); return r.status,body,time.monotonic()-start
with tempfile.TemporaryDirectory(prefix='retroweb-domain-scale-') as tmp:
    root=pathlib.Path(tmp); data=root/'data'; data.mkdir(); f=data/'noproto.txt'
    with f.open('w') as out:
        for i in range(800000): out.write(f'domain{i:07d}.example.test\n')
    assert f.stat().st_size > 20*1024*1024
    pw=Server(('127.0.0.1',0),Proto); wb=Server(('127.0.0.1',0),Archive)
    for srv in (pw,wb): threading.Thread(target=srv.serve_forever,daemon=True).start()
    with socket.socket() as s: s.bind(('127.0.0.1',0)); port=s.getsockname()[1]
    cfg=root/'config.toml'; cfg.write_text(f'listen="127.0.0.1:{port}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\nmodem_profile="unlimited"\npipeline_order=["real_protoweb","archive_org"]\nprotoweb_proxy="127.0.0.1:{pw.server_port}"\n')
    log=(root/'log').open('w+'); env=dict(os.environ, NO_COLOR='1', RUST_LOG='info,retroweb::noproto_index=debug',RETROWEB_TEST_WAYBACK_ORIGIN=f'http://127.0.0.1:{wb.server_port}')
    proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(cfg)],cwd=root,stdout=log,stderr=log,env=env)
    try:
        for _ in range(400):
            if proc.poll() is not None: raise RuntimeError((root/'log').read_text())
            try: request(port,'/_api/status'); break
            except (OSError,http.client.HTTPException): time.sleep(.05)
        else: raise AssertionError('not ready')
        # Start several requests simultaneously before the index exists: only
        # one parse should happen; the status endpoint is independent.
        with concurrent.futures.ThreadPoolExecutor(max_workers=9) as pool:
            results=[pool.submit(request,port,'http://not-on-list.example/item'+str(i)) for i in range(8)]
            status=pool.submit(request,port,'/_api/status')
            values=[x.result() for x in results]; status=status.result()
        assert status[0]==200 and all(x[1]==b'PROTO' for x in values),(status,values)
        for i in range(8): assert request(port,'http://not-on-list.example/again'+str(i))[1]==b'PROTO'
        assert request(port,'http://sub.domain0799999.example.test/page')[1]==b'ARCHIVE'
        assert request(port,'http://notdomain0799999.example.test/page')[1]==b'PROTO'
        assert (root/'log').read_text().count('loaded domain bypass index')==1
        with f.open('a') as out: out.write('new-target.test\n')
        assert request(port,'http://new-target.test/page')[1]==b'PROTO'
        f.unlink(); assert request(port,'http://sub.domain0799999.example.test/after')[1]==b'ARCHIVE'
        assert (root/'log').read_text().count('loaded domain bypass index')==1
        # Cross the former periodic refresh boundary, with no second load.
        time.sleep(31)
        assert request(port,'http://sub.domain0799999.example.test/later')[1]==b'ARCHIVE'
        assert (root/'log').read_text().count('loaded domain bypass index')==1
        print('PASS: >20 MiB list, single-flight first load, immutable snapshot past 30 seconds, suffix/boundary matching; status under load %.0f ms' % (status[2]*1000))
    finally:
        proc.terminate()
        try: proc.wait(timeout=5)
        except subprocess.TimeoutExpired: proc.kill(); proc.wait()
        log.close()
        for srv in (pw,wb): srv.shutdown(); srv.server_close()
