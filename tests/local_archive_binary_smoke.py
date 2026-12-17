#!/usr/bin/env python3
"""Offline byte-preservation regression for locally hosted archives.
Usage: python3 tests/local_archive_binary_smoke.py APE [CAB_FILE ...]
Optional CAB inputs are read as inert data; they are never executed or extracted.
"""
import hashlib, http.client, os, pathlib, socket, subprocess, sys, tempfile, time

binary = str(pathlib.Path(sys.argv[1]).resolve())
def port():
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0)); return sock.getsockname()[1]
def request(port, path, method='GET'):
    conn=http.client.HTTPConnection('127.0.0.1',port,timeout=20)
    conn.request(method,path,headers={'Connection':'close'})
    response=conn.getresponse(); data=response.read()
    result=(response.status,dict((k.lower(),v) for k,v in response.getheaders()),data);conn.close();return result
with tempfile.TemporaryDirectory(prefix='retroweb-local-binary-') as tmp:
    root=pathlib.Path(tmp);site=root/'data/sites/fixture.example';site.mkdir(parents=True)
    # Deliberately invalid UTF-8, an HTML-looking fragment, and binary NULs.
    fixture=b'MSCF'+bytes(range(256))*16+b'<a href="/do-not-rewrite">\xff\x80</a>'
    assets={'demo.cab':('application/vnd.ms-cab-compressed',fixture),
            'UPPER.CAB':('application/vnd.ms-cab-compressed',fixture),
            'demo.jar':('application/java-archive',fixture),
            'demo.class':('application/java-vm',fixture),
            'demo.swf':('application/x-shockwave-flash',fixture),
            'demo.weird':('application/octet-stream',fixture),
            'demo.exe':('application/octet-stream',fixture),
            'noextension':('application/octet-stream',fixture),
            'misnamed.html':('application/octet-stream',fixture)}
    for index,p in enumerate(sys.argv[2:]):
        data=pathlib.Path(p).read_bytes(); assert data.startswith(b'MSCF')
        assets[f'sample{index}.cab']=('application/vnd.ms-cab-compressed',data)
    for name,(_,data) in assets.items(): (site/name).write_bytes(data)
    (site/'index.html').write_text('<html><a href="/page.htm">Hello</a></html>')
    (site/'page.htm').write_text('<html>HTML page</html>')
    p=port();cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{p}"\ndata_dir="{root}/data"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\nmodem_profile="unlimited"\npipeline_order=["local_cache"]\n')
    log=(root/'server.log').open('w+');proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(cfg)],cwd=root,stdout=log,stderr=subprocess.STDOUT,env=dict(os.environ,NO_COLOR='1'))
    try:
        for _ in range(500):
            if proc.poll() is not None:raise RuntimeError((root/'server.log').read_text())
            try:socket.create_connection(('127.0.0.1',p),1).close();break
            except OSError:time.sleep(.05)
        else:raise RuntimeError('startup timeout')
        for name,(mime,expected) in assets.items():
            for prefix in ('','/_proxy/'):
                status,headers,body=request(p,prefix+'http://fixture.example/'+name+'?v=1')
                assert status==200 and headers.get('x-retroweb-source')=='local-archive' and headers.get('content-type')==mime and body==expected,(name,prefix,status,headers,len(body),len(expected),hashlib.sha256(body).hexdigest())
            status,headers,body=request(p,'http://fixture.example/'+name,'HEAD')
            assert status==200 and not body and headers['content-length']==str(len(expected)),(name,status,headers)
        status,headers,body=request(p,'/_proxy/http://fixture.example/')
        assert status==200 and headers['content-type']=='text/html' and b'Hello' in body and b'/_proxy/http://fixture.example/page.htm' in body,(status,headers,body)
        status,headers,body=request(p,'http://fixture.example/page.htm')
        assert status==200 and headers['content-type']=='text/html' and b'HTML page' in body
        print('PASS: exact binary bytes, CAB/JAR/class/Flash/unknown/extensionless MIME, HEAD, query, portal, HTML rewriting, optional static CAB samples:',len(sys.argv)-2)
    finally:
        proc.terminate()
        try:proc.wait(timeout=5)
        except subprocess.TimeoutExpired:proc.kill();proc.wait()
        log.close()
