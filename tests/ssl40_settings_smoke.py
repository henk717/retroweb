#!/usr/bin/env python3
"""40-bit default, disable switch, UI settings and IE-style hello smoke test."""
import http.client,json,os,pathlib,socket,subprocess,sys,tempfile,time

def freeport():
    s=socket.socket(); s.bind(('127.0.0.1',0)); n=s.getsockname()[1]; s.close(); return n

def send_hello(port):
    s=socket.create_connection(('127.0.0.1',port),timeout=5)
    s.sendall(b'CONNECT msn.com:443 HTTP/1.0\r\n\r\n')
    head=b''
    while not head.endswith(b'\r\n\r\n'): head+=s.recv(1)
    assert b'200 ' in head,head
    suites=bytes.fromhex('000003000008000006020080040080')
    body=bytes([1,3,0,0,len(suites),0,0,0,16])+suites+bytes(range(16))
    hello=bytes([0x80|(len(body)>>8),len(body)&255])+body
    s.sendall(hello[:3]); time.sleep(.01); s.sendall(hello[3:])
    s.settimeout(5)
    try: response=s.recv(5)
    except ConnectionResetError: response=b''
    s.close(); return response

def api(port,method,path,data=None):
    c=http.client.HTTPConnection('127.0.0.1',port,timeout=5)
    c.request(method,path,body=None if data is None else json.dumps(data),headers={'Content-Type':'application/json'})
    r=c.getresponse(); raw=r.read(); assert r.status==200,(r.status,raw); c.close(); return json.loads(raw)

binary=str(pathlib.Path(sys.argv[1]).resolve()); ape='--ape' in sys.argv
with tempfile.TemporaryDirectory(prefix='retroweb-40-settings-') as d:
    d=pathlib.Path(d); port=freeport(); cfg=d/'config.toml'; log=d/'server.log'
    cfg.write_text(f'listen="127.0.0.1:{port}"\ndata_dir="{d}/data"\nmail_enabled=false\nbrowservice_enabled=false\nhttps_interception_enabled=true\nhttps_sslv3_enabled=true\nrss_feeds=[]\n')
    with log.open('w+') as out:
        proc=subprocess.Popen((['/bin/sh',binary] if ape else [binary])+['run','-c',str(cfg)],cwd=d,stdout=out,stderr=subprocess.STDOUT,env=dict(os.environ,RUST_LOG='info',NO_COLOR='1'))
        try:
            for _ in range(300):
                if proc.poll() is not None: raise RuntimeError(log.read_text(errors='replace'))
                try: st=api(port,'GET','/_api/status'); break
                except (OSError, http.client.HTTPException): time.sleep(.1)
            else: raise RuntimeError('no startup')
            settings=st['settings']; assert settings['https_export40_enabled'] is True
            assert send_hello(port)[:3] == b'\x16\x03\x00', '40-bit should work by default'
            settings['https_export40_enabled']=False
            api(port,'POST','/_api/settings',settings)
            assert send_hello(port)[:1] != b'\x16', '40-bit should stop when explicitly disabled'
            assert json.loads((d/'data/runtime_state.json').read_text())['https_export40_enabled'] is False
            # Older control clients that omit this new field should not reset it.
            del settings['https_export40_enabled']; api(port,'POST','/_api/settings',settings)
            assert api(port,'GET','/_api/status')['settings']['https_export40_enabled'] is False
            settings['https_export40_enabled']=True
            api(port,'POST','/_api/settings',settings)
            assert send_hello(port)[:3] == b'\x16\x03\x00', '40-bit should resume when re-enabled'
            settings['https_sslv3_enabled']=False
            api(port,'POST','/_api/settings',settings)
            assert send_hello(port)[:1] != b'\x16', 'SSLv3 off must disable export too'
            assert 'rejected 40-bit SSLv3' in log.read_text(errors='replace')
            print('PASS: 40-bit default on, explicit disable/re-enable, persisted UI setting, SSLv3 master switch')
        finally:
            proc.terminate()
            try: proc.wait(timeout=5)
            except subprocess.TimeoutExpired: proc.kill(); proc.wait()
