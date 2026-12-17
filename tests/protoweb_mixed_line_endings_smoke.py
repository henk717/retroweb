#!/usr/bin/env python3
"""Real APE proxy regression for ProtoWeb LF headers + CRLF body blank lines.

Run: python3 tests/protoweb_mixed_line_endings_smoke.py PATH_TO_RETROWEB
Optional --live adds online byte-for-byte comparisons to actual ProtoWeb.
"""
import http.client, os, pathlib, socket, socketserver, subprocess, sys, tempfile, threading, time

binary=str(pathlib.Path(sys.argv[1]).resolve());live='--live' in sys.argv
fixtures={
    '/en/mstoolbar.asp': ('text/html', b'<html>\r\n<head><title>toolbar</title></head>\r\n\r\n<body>entire toolbar</body></html>'),
    '/shared/css/mstoolbar.css': ('text/css', b'body { color: blue }\r\n\r\n#banner {color:white}'),
    '/shared/images/banner.gif': ('image/gif', b'GIF89a\x00\x01\r\n\r\n\xff\x00after'),
    '/crlf.html': ('text/html', b'<html>normal\n\nmore body</html>'),
}
class Handler(socketserver.BaseRequestHandler):
    def handle(self):
        self.request.settimeout(10);raw=b''
        while b'\r\n\r\n' not in raw:
            chunk=self.request.recv(4096)
            if not chunk:return
            raw+=chunk
        target=raw.split(b' ',2)[1].decode();path='/' + target.split('/',3)[-1].split('?',1)[0]
        ct,body=fixtures[path]
        sep=b'\r\n' if path=='/crlf.html' else b'\n'
        self.request.sendall(sep.join([b'HTTP/1.1 200 OK',b'Content-Type: '+ct.encode(),b'Content-Length: '+str(len(body)).encode(),b'Content-Disposition: inline; filename="test.dat"',b'',b''])+body)
class Server(socketserver.ThreadingTCPServer):
    allow_reuse_address=True;daemon_threads=True

def port():
    with socket.socket() as s:s.bind(('127.0.0.1',0));return s.getsockname()[1]
def start(root,upstream):
    p=port();(root/'config.toml').write_text(f'listen="127.0.0.1:{p}"\ndata_dir="{root}/data"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\nmodem_profile="unlimited"\npipeline_order=["real_protoweb"]\nprotoweb_proxy="{upstream}"\nprotoweb_timeout_secs=20\n')
    log=(root/'log').open('w+');proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(root/'config.toml')],cwd=root,stdout=log,stderr=subprocess.STDOUT,env=dict(os.environ,NO_COLOR='1'))
    for _ in range(600):
        if proc.poll() is not None:raise RuntimeError((root/'log').read_text())
        try:
            s=socket.create_connection(('127.0.0.1',p),timeout=1);s.close();return p,proc,log
        except OSError:time.sleep(.05)
    raise RuntimeError('server did not start')
def stop(proc,log):
    proc.terminate()
    try:proc.wait(timeout=5)
    except subprocess.TimeoutExpired:proc.kill();proc.wait()
    log.close()
def get(p,url):
    c=http.client.HTTPConnection('127.0.0.1',p,timeout=25);c.request('GET',url,headers={'User-Agent':'Mozilla/4.0 (compatible; MSIE 5.5; Windows 98)','Connection':'close'});r=c.getresponse();data=r.read();h=dict((k.lower(),v) for k,v in r.getheaders());c.close();return r.status,h,data

def upstream_bytes(path):
    s=socket.create_connection(('wayback.protoweb.org',7851),timeout=15);s.settimeout(25)
    host='v4.windowsupdaterestored.com';url='http://'+host+path
    s.sendall(f'GET {url} HTTP/1.0\r\nHost: {host}\r\nUser-Agent: Mozilla/4.0 (compatible; MSIE 5.5; Windows 98)\r\nAccept: */*\r\nConnection: close\r\n\r\n'.encode());b=b''
    while True:
        chunk=s.recv(65536)
        if not chunk:break
        b+=chunk
    s.close();candidates=[(b.find(x),len(x)) for x in (b'\n\n',b'\r\n\r\n') if b.find(x)>=0];assert candidates,(path,b[:500]);offset,n=min(candidates);return b[:offset],b[offset+n:]

with tempfile.TemporaryDirectory(prefix='retroweb-protoweb-ends-') as d:
    root=pathlib.Path(d);server=Server(('127.0.0.1',0),Handler);threading.Thread(target=server.serve_forever,daemon=True).start()
    p,proc,log=start(root,f'127.0.0.1:{server.server_address[1]}')
    try:
        for path,(ct,expected) in fixtures.items():
            for prefix in ['http://fake.protoweb.test','/_proxy/http://fake.protoweb.test']:
                status,h,body=get(p,prefix+path);assert status==200 and h['x-retroweb-source']=='real-protoweb' and h['content-type']==ct and h['content-disposition']=='inline; filename="test.dat"' and body==expected,(path,status,h,body,expected)
        server.shutdown();server.server_close()
        for path,(_,expected) in fixtures.items():
            status,h,body=get(p,'http://fake.protoweb.test'+path);assert status==200 and h['x-retroweb-source']=='protoweb-cache' and body==expected,(path,status,h,body)
        print('PASS: LF/CRLF headers, intact HTML/CSS/binary, portal and forward, ProtoWeb cache')
    finally:stop(proc,log)
if live:
    with tempfile.TemporaryDirectory(prefix='retroweb-real-protoweb-') as d:
        root=pathlib.Path(d);p,proc,log=start(root,'wayback.protoweb.org:7851')
        try:
            for path in ['/en/mstoolbar.asp?corporate=false','/shared/css/mstoolbar.css','/shared/images/mstoolbar_icp.gif']:
                head,expected=upstream_bytes(path);assert b' 200 ' in head.splitlines()[0],head[:500]
                status,h,body=get(p,'http://v4.windowsupdaterestored.com'+path)
                assert status==200 and h['x-retroweb-source']=='real-protoweb' and body==expected,(path,status,h,len(body),len(expected),body[:150],expected[:150])
                print('PASS actual ProtoWeb',path,len(body),'bytes')
        finally:stop(proc,log)
