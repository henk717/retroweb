#!/usr/bin/env python3
"""End-to-end no-ProtoWeb bypass checks; all upstream servers are local."""
import http.client, http.server, os, pathlib, socket, socketserver, ssl, subprocess, sys, tempfile, threading, time, urllib.parse

binary = str(pathlib.Path(sys.argv[1]).resolve())
seen_proto, seen_archive = [], []
class Server(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True
class Proto(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args): pass
    def respond(self):
        seen_proto.append((self.command, self.path))
        body = b'PROTOWEB'
        self.send_response(200); self.send_header('Content-Type', 'text/plain'); self.send_header('Content-Length', str(len(body))); self.end_headers()
        if self.command != 'HEAD': self.wfile.write(body)
    do_GET = do_HEAD = do_POST = respond
class Archive(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args): pass
    def do_GET(self):
        seen_archive.append(self.path)
        body = b'WAYBACK'
        self.send_response(200); self.send_header('Content-Type', 'text/plain'); self.send_header('Content-Length', str(len(body))); self.end_headers(); self.wfile.write(body)
def port():
    with socket.socket() as s:
        s.bind(('127.0.0.1', 0)); return s.getsockname()[1]
def request(p, url, method='GET', body=None):
    c = http.client.HTTPConnection('127.0.0.1', p, timeout=20)
    c.request(method, url, body=body, headers={'User-Agent':'NoProto Test', 'Connection':'close'})
    r = c.getresponse(); result = (r.status, dict((k.lower(), v) for k,v in r.getheaders()), r.read()); c.close(); return result
with tempfile.TemporaryDirectory(prefix='retroweb-noproto-') as tmp:
    root=pathlib.Path(tmp); data=root/'data'; data.mkdir(); (data/'noproto.txt').write_bytes(b' # comment\r\n EXAMPLE.TEST.  # bypass\r\nhttp://invalid.test/\r\n*.wild.test\r\n'); p=port()
    pw=Server(('127.0.0.1', 0), Proto); wb=Server(('127.0.0.1', 0), Archive)
    for server in (pw, wb): threading.Thread(target=server.serve_forever, daemon=True).start()
    config=root/'config.toml'
    config.write_text(f'listen="127.0.0.1:{p}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\nmodem_profile="unlimited"\ndefault_era="1998"\nauto_era=false\npipeline_order=["local_cache","real_protoweb","archive_org"]\nprotoweb_proxy="127.0.0.1:{pw.server_address[1]}"\n')
    log=(root/'log').open('w+')
    env=dict(os.environ, NO_COLOR='1', RETROWEB_TEST_WAYBACK_ORIGIN=f'http://127.0.0.1:{wb.server_address[1]}')
    proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(config)],cwd=root,stdout=log,stderr=subprocess.STDOUT,env=env)
    try:
        for _ in range(500):
            if proc.poll() is not None: raise RuntimeError((root/'log').read_text())
            try: socket.create_connection(('127.0.0.1',p),timeout=1).close(); break
            except OSError: time.sleep(.05)
        else: raise RuntimeError('not ready')
        # The list is loaded at startup; exact and suffix rules apply to all
        # proxy paths, including requests previously cached from elsewhere.
        url='http://example.test/cached'
        before=len(seen_proto)
        assert request(p,url)[2] == b'WAYBACK' # even the ProtoWeb cache is skipped
        assert request(p,'http://Sub.Example.Test/other')[2] == b'WAYBACK'
        assert request(p,'http://example.test/head','HEAD')[0] == 200
        assert request(p,'http://example.test/post','POST',b'x=1')[0] == 405
        assert len(seen_proto)==before, seen_proto
        # CONNECT TLS-intercepted requests follow the same bypass rule.
        sock=socket.create_connection(('127.0.0.1',p),timeout=10)
        sock.sendall(b'CONNECT example.test:443 HTTP/1.1\r\nHost: example.test:443\r\n\r\n')
        reply=b''
        while not reply.endswith(b'\r\n\r\n'): reply+=sock.recv(1)
        assert b' 200 ' in reply, reply
        tls=ssl._create_unverified_context().wrap_socket(sock,server_hostname='example.test')
        tls.sendall(b'GET /tls HTTP/1.0\r\nHost: example.test\r\nUser-Agent: NoProto Test\r\nConnection: close\r\n\r\n')
        raw=b''
        while True:
            chunk=tls.recv(65536)
            if not chunk: break
            raw+=chunk
        tls.close(); assert b'WAYBACK' in raw and len(seen_proto)==before, raw
        # DNS label boundaries and invalid entries must not broaden matches.
        assert request(p,'http://notexample.test/x')[2] == b'PROTOWEB'
        assert request(p,'http://invalid.test/x')[2] == b'PROTOWEB'
        assert request(p,'http://wild.test/x')[2] == b'PROTOWEB'
        # Snapshot is stable despite replacement/deletion, until restart.
        file=data/'noproto.txt';file.write_text('edit-two.test\n')
        assert request(p,'http://edit-two.test/before')[2] == b'PROTOWEB'
        assert request(p,'http://example.test/still')[2] == b'WAYBACK'
        site=data/'sites'/'example.test';site.mkdir(parents=True);(site/'index.html').write_text('LOCAL')
        assert b'LOCAL' in request(p,'http://example.test/')[2]
        (site/'index.html').unlink();site.rmdir()
        proc.terminate();proc.wait(timeout=5)
        proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(config)],cwd=root,stdout=log,stderr=subprocess.STDOUT,env=env)
        for _ in range(500):
            if proc.poll() is not None: raise RuntimeError((root/'log').read_text())
            try: socket.create_connection(('127.0.0.1',p),timeout=1).close(); break
            except OSError: time.sleep(.05)
        else: raise RuntimeError('restart timeout')
        assert request(p,'http://edit-two.test/after')[2] == b'WAYBACK'
        assert request(p,'http://example.test/after')[2] == b'PROTOWEB'
        file.unlink()
        assert request(p,'http://edit-two.test/deleted')[2] == b'WAYBACK'
        print('PASS: local priority, case/CRLF/comments, exact and subdomain matching, TLS, GET/HEAD/POST, snapshot and restart, boundary/invalid entries')
    finally:
        proc.terminate()
        try: proc.wait(timeout=5)
        except subprocess.TimeoutExpired: proc.kill(); proc.wait()
        log.close()
        for server in (pw,wb): server.shutdown(); server.server_close()
