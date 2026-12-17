#!/usr/bin/env python3
"""End-to-end filename tests against real RetroWeb plus local fake upstreams.

Usage: python3 tests/download_filename_smoke.py /path/to/retroweb.com
Tests raw proxy/portal, redirects, ProtoWeb fresh+cached, and old/new Wayback
cache metadata. All payload bytes and requests stay on localhost. The local
raw fixture uses port 80; on Linux without privilege, run inside a disposable
network namespace, e.g. unshare -Urn sh -c "ip link set lo up; python3 ...".
"""
import hashlib,http.client,http.server,json,os,pathlib,socket,ssl,subprocess,sys,tempfile,threading,time

binary=str(pathlib.Path(sys.argv[1]).resolve())
BODY=b'PK\x03\x04original binary\x00\xff'
HTML=b'<html><a href="other.html">unchanged file</a></html>'
def port():
    with socket.socket() as s:s.bind(('127.0.0.1',0));return s.getsockname()[1]
class Upstream(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        path=self.path.split('?',1)[0]
        if path.startswith('http://'):path='/' + path.split('/',3)[-1]
        if path=='/redirect':
            self.send_response(302);self.send_header('Location','/download.php');self.end_headers();return
        if path in ('/download.php','/protoweb.php'):
            body=BODY;disposition='attachment; filename="actual-file.zip"';content='application/octet-stream'
        elif path=='/extended.php':
            body=BODY;disposition="attachment; filename*=UTF-8''caf%C3%A9%20game.zip";content='application/octet-stream'
        elif path=='/inline.php':
            body=BODY;disposition='inline; filename="manual.pdf"';content='application/pdf'
        elif path=='/download-html.php':
            body=HTML;disposition='attachment; filename="source.html"';content='text/html; charset=windows-1252'
        elif path=='/page.html':
            body=HTML;disposition=None;content='text/html; charset=windows-1252'
        else:
            body=b'no disposition';disposition=None;content='application/octet-stream'
        self.send_response(200);self.send_header('Content-Type',content);self.send_header('Content-Length',str(len(body)))
        if disposition:self.send_header('Content-Disposition',disposition)
        self.end_headers();self.wfile.write(body)
    def log_message(self,*args):pass

def launch(root,data,extra):
    p=port();config=root/'config.toml';config.write_text(f'listen="127.0.0.1:{p}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\nmodem_profile="unlimited"\n'+extra)
    log=(root/'server.log').open('a+');proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(config)],cwd=root,stdout=log,stderr=subprocess.STDOUT,env=dict(os.environ,NO_COLOR='1',RUST_LOG='info'))
    deadline=time.monotonic()+30
    while time.monotonic()<deadline:
        if proc.poll() is not None:raise RuntimeError((root/'server.log').read_text(errors='replace'))
        try:
            c=http.client.HTTPConnection('127.0.0.1',p,timeout=1);c.request('GET','/_api/status');r=c.getresponse();r.read();c.close()
            if r.status==200:return p,proc,log
        except OSError:pass
        time.sleep(.05)
    raise AssertionError('startup timeout')
def stop(proc,log):
    proc.terminate()
    try:proc.wait(timeout=5)
    except subprocess.TimeoutExpired:proc.kill();proc.wait()
    log.close()
def req(port,path,method='GET'):
    c=http.client.HTTPConnection('127.0.0.1',port,timeout=25);c.request(method,path,headers={'User-Agent':'RetroWeb filename test IE6','Accept':'*/*'})
    r=c.getresponse();status=r.status;headers={k.lower():v for k,v in r.getheaders()};body=r.read();c.close();return status,headers,body
def check(x,expected,body):
    status,h,b=x;assert status==200,(status,h,b[:500]);assert h.get('content-disposition')==expected,h;assert b==body,(b[:100],body[:100]);return h

server=http.server.ThreadingHTTPServer(('127.0.0.1',80),Upstream);threading.Thread(target=server.serve_forever,daemon=True).start();u=server.server_port
with tempfile.TemporaryDirectory(prefix='retroweb-filenames-') as tmp:
    root=pathlib.Path(tmp);data=root/'data';data.mkdir();p,proc,log=launch(root,data,f'pipeline_order=["real_protoweb"]\nprotoweb_proxy="127.0.0.1:{u}"\nhttps_interception_enabled=true\n')
    try:
        url='http://127.0.0.1'
        # URL is a server script, not the suggested file name.
        for path in ('/download.php','/redirect'):
            check(req(p,url+path),'attachment; filename="actual-file.zip"',BODY)
            check(req(p,'/_proxy/'+url+path),'attachment; filename="actual-file.zip"',BODY)
        ext="attachment; filename=\"caf_ game.zip\"; filename*=UTF-8''caf%C3%A9%20game.zip"
        check(req(p,url+'/extended.php'),ext,BODY)
        check(req(p,url+'/inline.php'),'inline; filename="manual.pdf"',BODY)
        check(req(p,'/_proxy/'+url+'/download-html.php'),'attachment; filename="source.html"',HTML)
        st,h,b=req(p,'/_proxy/'+url+'/page.html');assert st==200 and 'content-disposition' not in h and b!=HTML and b'/_proxy/' in b,(h,b)
        st,h,b=req(p,url+'/download.php','HEAD');assert st==200 and h.get('content-disposition')=='attachment; filename="actual-file.zip"' and not b,(st,h,b)
        with socket.create_connection(('127.0.0.1',p),timeout=10) as sock:
            sock.sendall(b'GET http://127.0.0.1/download.php HTTP/1.0\r\nHost: 127.0.0.1\r\n\r\n')
            parts=[]
            while True:
                chunk=sock.recv(65536)
                if not chunk:break
                parts.append(chunk)
            raw=b''.join(parts);headers,body=raw.split(b'\r\n\r\n',1)
            assert headers.startswith(b'HTTP/1.0 200 ') and b'content-disposition: attachment; filename="actual-file.zip"' in headers.lower() and body==BODY,raw
        # HTTP CONNECT / legacy wire formatting must preserve the same header.
        sock=socket.create_connection(('127.0.0.1',p),timeout=10)
        sock.sendall(b'CONNECT 127.0.0.1:443 HTTP/1.1\r\nHost: 127.0.0.1:443\r\n\r\n')
        connect=b''
        while not connect.endswith(b'\r\n\r\n'):connect+=sock.recv(1)
        assert b' 200 ' in connect,connect
        tls=ssl._create_unverified_context().wrap_socket(sock,server_hostname='127.0.0.1')
        tls.sendall(b'GET /download.php HTTP/1.0\r\nHost: 127.0.0.1\r\nUser-Agent: Mozilla/4.0 (compatible; MSIE 5.0; Windows 98)\r\nConnection: close\r\n\r\n')
        chunks=[]
        while True:
            part=tls.recv(65536)
            if not part:break
            chunks.append(part)
        tls.close();headers,body=b''.join(chunks).split(b'\r\n\r\n',1)
        assert headers.startswith(b'HTTP/1.0 200 ') and b'content-disposition: attachment; filename="actual-file.zip"' in headers.lower() and body==BODY,(headers,body)
        st,h,b=req(p,url+'/none.php');assert st==200 and 'content-disposition' not in h and b==b'no disposition'
        # A public-looking hostname uses our fake ProtoWeb proxy, then its cache.
        target='http://files.example.test/protoweb.php';h=check(req(p,target),'attachment; filename="actual-file.zip"',BODY);assert h['x-retroweb-source']=='real-protoweb',h
        server.shutdown();server.server_close()
        h=check(req(p,target),'attachment; filename="actual-file.zip"',BODY);assert h['x-retroweb-source']=='protoweb-cache',h
        # An old ProtoWeb cache entry without the new field still loads.
        metas=list((data/'cache/protoweb').rglob('*.meta.json'));assert len(metas)==1,metas
        meta=json.loads(metas[0].read_text());meta.pop('content_disposition');metas[0].write_text(json.dumps(meta))
        st,h,b=req(p,target);assert st==200 and h['x-retroweb-source']=='protoweb-cache' and 'content-disposition' not in h and b==BODY,(st,h,b)
        # Explicit Wayback year-port routing reads existing new/old cache metadata.
        def wayback_cache(url,disposition,old=False):
            host='archive.example.test';d=data/'cache/wayback/1998'/host;d.mkdir(parents=True,exist_ok=True);key=hashlib.sha256(url.encode()).hexdigest()
            meta={'original_url':url,'host':host,'requested_era':'1998','snapshot_ts':'19981201000000','status':200,'content_type':'application/octet-stream','redirect_location':None,'cached_unix':1}
            if not old:meta['content_disposition']=disposition
            (d/(key+'.meta.json')).write_text(json.dumps(meta));(d/(key+'.body')).write_bytes(BODY)
        wb='http://archive.example.test/download.php';wayback_cache(wb,'attachment; filename="cached.zip"')
        check(req(p,'http://archive.example.test:1998/download.php'),'attachment; filename="cached.zip"',BODY)
        old='http://archive.example.test/old.php';wayback_cache(old,None,True)
        st,h,b=req(p,'http://archive.example.test:1998/old.php');assert st==200 and 'content-disposition' not in h and b==BODY,(st,h,b)
        print('PASS: raw proxy/portal/CONNECT, redirects, RFC5987 fallback, inline/HTML, HEAD, ProtoWeb live/cache, Wayback old/new cache and bytes',flush=True)
    except BaseException:
        log.flush();print('SERVER LOG:',(root/'server.log').read_text(errors='replace')[-12000:]);raise
    finally:stop(proc,log)
