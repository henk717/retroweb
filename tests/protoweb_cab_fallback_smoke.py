#!/usr/bin/env python3
"""Exercise best-effort CAB fallback with a real RetroWeb APE and fake ProtoWeb.
Usage: python3 tests/protoweb_cab_fallback_smoke.py PATH_TO_RETROWEB
"""
import http.client,os,pathlib,socket,socketserver,subprocess,sys,tempfile,threading,time
from urllib.parse import urlsplit
binary=str(pathlib.Path(sys.argv[1]).resolve())

def cab(label):
    data=bytearray(36);data[:4]=b'MSCF';data.extend(label.encode());data[8:12]=len(data).to_bytes(4,'little');return bytes(data)
OLD=cab('old');NEW=cab('new');LIVE=cab('live')
class Fake(socketserver.BaseRequestHandler):
    def handle(self):
        raw=b''
        while b'\r\n\r\n' not in raw:
            part=self.request.recv(8192)
            if not part:return
            raw+=part
        first=raw.split(b'\r\n',1)[0].decode();method,target,_=first.split();u=urlsplit(target)
        query=u.query;status='200 OK';body=b'';extra=[]
        if u.path.endswith('/control.cab'):
            if query in ('a','old'):body=OLD
            elif query in ('b','new'):body=NEW
            elif query=='live':body=LIVE
            elif query=='401':status='401 Unauthorized'
            elif query=='500':status='500 Internal Server Error'
            else:status='404 Not Found'
            extra=['Last-Modified: Sun, 08 Nov 2026 21:22:57 GMT','Cache-Control: no-cache']
        elif u.path.endswith('/fake.cab'):body=b'not really a CAB'
        elif u.path.endswith('/private.cab'):body=NEW;extra=['Cache-Control: private']
        elif u.path.endswith('/nostore.cab'):body=NEW;extra=['Cache-Control: no-store']
        elif u.path.endswith('/page.asp'):body=b'page '+query.encode()
        else:status='404 Not Found'
        if method=='POST':status='500 Internal Server Error';body=b'post failed'
        response=('\n'.join(['HTTP/1.1 '+status,'Content-Type: application/octet-stream','Content-Length: '+str(len(body))]+extra)+'\n\n').encode()+body
        self.request.sendall(response)
class Server(socketserver.ThreadingTCPServer):allow_reuse_address=True;daemon_threads=True

def request(port,url,method='GET',headers=None,body=None):
    conn=http.client.HTTPConnection('127.0.0.1',port,timeout=20)
    h={'User-Agent':'MSIE 6 Windows NT 5.1','Connection':'close'};h.update(headers or {})
    conn.request(method,url,body=body,headers=h);r=conn.getresponse();data=r.read();hs=dict((k.lower(),v) for k,v in r.getheaders());st=r.status;conn.close();return st,hs,data

def expect(got,status,body,source):
    st,h,b=got;assert (st,b,h.get('x-retroweb-source'))==(status,body,source),(st,h,b)

with tempfile.TemporaryDirectory(prefix='retroweb-cab-fallback-') as d:
    root=pathlib.Path(d);server=Server(('127.0.0.1',0),Fake);threading.Thread(target=server.serve_forever,daemon=True).start()
    with socket.socket() as s:s.bind(('127.0.0.1',0));port=s.getsockname()[1]
    cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{port}"\ndata_dir="{root}/data"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\nmodem_profile="unlimited"\npipeline_order=["real_protoweb"]\nprotoweb_proxy="127.0.0.1:{server.server_address[1]}"\n')
    log=(root/'server.log').open('w+');proc=subprocess.Popen(([binary] if pathlib.Path(binary).read_bytes()[:4]==b'\x7fELF' else ['/bin/sh',binary])+['run','-c',str(cfg)],cwd=root,stdout=log,stderr=subprocess.STDOUT,env=dict(os.environ,NO_COLOR='1'))
    try:
        for _ in range(500):
            if proc.poll() is not None:raise RuntimeError((root/'server.log').read_text())
            try:s=socket.create_connection(('127.0.0.1',port),1);s.close();break
            except OSError:time.sleep(.05)
        else:raise RuntimeError('startup timeout')
        base='http://v4.windowsupdaterestored.com';url=base+'/control.cab?'
        expect(request(port,url+'old',headers={'Pragma':'no-cache'}),200,OLD,'real-protoweb')
        time.sleep(.08)
        expect(request(port,url+'new',headers={'Cache-Control':'no-cache'}),200,NEW,'real-protoweb')
        expect(request(port,url+'missing'),200,NEW,'protoweb-cache-stale-cab')
        expect(request(port,url+'500'),200,NEW,'protoweb-cache-stale-cab')
        expect(request(port,url+'401'),401,b'','real-protoweb')
        # Live success always wins, and HEAD uses equivalent cached headers without a body.
        expect(request(port,url+'live'),200,LIVE,'real-protoweb')
        st,h,b=request(port,url+'missing',method='HEAD');assert st==200 and not b and h['content-length']==str(len(LIVE)) and h['last-modified'] and h['x-retroweb-source']=='protoweb-cache-stale-cab',(st,h,b)
        for path in ('/fake.cab','/private.cab','/nostore.cab','/page.asp'):
            result=request(port,base+path+'?a');assert result[0]==200,(path,result)
        # No cross-host/path, private, malformed, or general-page fallback. Browser identity does not partition archival CABs.
        assert request(port,'http://other.example.test/control.cab?missing')[0]!=200
        assert request(port,base+'/different.cab?missing')[0]==404
        expect(request(port,url+'missing',headers={'User-Agent':'different browser'}),200,LIVE,'protoweb-cache-stale-cab')
        assert request(port,base+'/page.asp?missing')[2]==b'page missing'
        assert request(port,url+'missing',headers={'Cookie':'SID=private'})[0]==404
        assert request(port,url+'missing',headers={'Range':'bytes=0-3'})[0]==404
        assert request(port,url+'missing',headers={'If-None-Match':'"x"'})[0]==404
        assert request(port,url+'missing',headers={'Cache-Control':'no-store'})[0]==404
        assert request(port,url+'missing',method='POST',body=b'x')[0]==500
        server.shutdown();server.server_close()
        expect(request(port,url+'new',headers={'User-Agent':'different browser'}),200,NEW,'protoweb-cache')
        expect(request(port,url+'offline'),200,LIVE,'protoweb-cache-stale-cab')
        expect(request(port,url+'offline',headers={'Cache-Control':'no-cache'}),200,LIVE,'protoweb-cache-stale-cab')
        for path in ('/fake.cab?other','/private.cab?other','/nostore.cab?other','/page.asp?other'):
            assert request(port,base+path)[0]!=200,path
        print('PASS: latest matching CAB, exact-match priority, live precedence, unavailable/404/500, HEAD, no-cache, isolation, invalid/private/no-store rejection, POST and non-CAB safety')
    finally:
        proc.terminate()
        try:proc.wait(timeout=5)
        except subprocess.TimeoutExpired:proc.kill();proc.wait()
        log.close()
