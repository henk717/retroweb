#!/usr/bin/env python3
"""End-to-end test using a separate OpenSSL 1.0.2u client and actual proxy CONNECT.

Usage: python3 tests/ssl40_integration.py PATH_TO_RETROWEB PATH_TO_OLD_OPENSSL [--ape]
The historical client must be built with enable-weak-ssl-ciphers + enable-ssl3.
Never run the test proxy on an untrusted interface. All test sockets bind loopback.
"""
import os, pathlib, re, select, socket, subprocess, sys, tempfile, threading, time, concurrent.futures

def port():
    s = socket.socket(); s.bind(('127.0.0.1', 0)); n = s.getsockname()[1]; s.close(); return n

def relay(listener, proxy_port, first, transparent=False):
    client,_ = listener.accept(); listener.close()
    upstream = socket.create_connection(('127.0.0.1', proxy_port), timeout=5)
    if transparent:
        upstream.sendall(b'RETROWEB-PPP-HTTPS 192.0.2.10\r\n')
    else:
        upstream.sendall(b'CONNECT legacy.test:443 HTTP/1.1\r\nHost: legacy.test:443\r\n\r\n')
        head = b''
        while not head.endswith(b'\r\n\r\n'): head += upstream.recv(1)
        assert b'200 ' in head, head
    client.settimeout(None); upstream.settimeout(None)
    sockets = [client, upstream]
    while sockets:
        r,_,_ = select.select(sockets, [], [], 10)
        if not r: break
        for source in r:
            target = upstream if source is client else client
            try: data = source.recv(16384)
            except OSError: data = b''
            if source is client and data and not first: first.append(data[:5].hex())
            if data:
                try: target.sendall(data)
                except OSError: sockets=[]; break
            else:
                sockets.remove(source)
                try: target.shutdown(socket.SHUT_WR)
                except OSError: pass
    client.close(); upstream.close()

binary, old = map(lambda x: str(pathlib.Path(x).resolve()), sys.argv[1:3])
ape = '--ape' in sys.argv
with tempfile.TemporaryDirectory(prefix='retroweb-ssl40-') as d:
    root=pathlib.Path(d); p=port()
    cfg=root/'config.toml'
    site=root/'data/sites/legacy.test'; site.mkdir(parents=True)
    payload=b'0123456789abcdef' * 32768
    (site/'large.bin').write_bytes(payload)
    cfg.write_text(f'listen="127.0.0.1:{p}"\ndata_dir="{d}/data"\nmail_enabled=false\nbrowservice_enabled=false\nhttps_interception_enabled=true\nhttps_sslv3_enabled=true\nhttps_export40_enabled=true\ndefault_mode="local_only"\nrss_feeds=[]\n')
    log=root/'server.log'
    cmd=(['/bin/sh', binary] if ape else [binary])+['run','-c',str(cfg)]
    with log.open('w+') as l:
        server=subprocess.Popen(cmd, cwd=d, stdout=l, stderr=subprocess.STDOUT, env=dict(os.environ,RUST_LOG='info',NO_COLOR='1'))
        try:
            for _ in range(400):
                if server.poll() is not None: raise RuntimeError(log.read_text(errors='replace'))
                try: s=socket.create_connection(('127.0.0.1',p),timeout=.2); s.close(); break
                except OSError: time.sleep(.1)
            else: raise RuntimeError('server did not start')
            ca=root/'data/https-ca/ca-cert.pem'
            def run_case(cipher,hello,large=False):
                listener=socket.socket(); listener.bind(('127.0.0.1',0)); listener.listen(1)
                tport=listener.getsockname()[1]; first=[]
                worker=threading.Thread(target=relay,args=(listener,p,first),daemon=True); worker.start()
                opts=['-ssl3'] if hello=='native' else ['-no_tls1','-no_tls1_1','-no_tls1_2']
                cmd=[old,'s_client','-connect',f'127.0.0.1:{tport}','-cipher',cipher,'-quiet','-ign_eof','-verify_return_error','-verify_hostname','legacy.test','-CAfile',str(ca)]+opts
                path=b'/large.bin' if large else b'/__retroweb__/ca.cer'
                request=b'GET '+path+b' HTTP/1.0\r\nHost: legacy.test\r\n\r\n'
                r=subprocess.run(cmd,input=request,capture_output=True,timeout=20,env=dict(os.environ,OPENSSL_CONF='/dev/null'))
                worker.join(5)
                if b'HTTP/1.0 200' not in r.stdout or r.returncode != 0:
                    raise AssertionError(f'{cipher}/{hello}, prefix={first}, exit={r.returncode}, stderr={r.stderr.decode(errors="replace")}, stdout={r.stdout[:300]!r}\nSERVER LOG:\n{log.read_text(errors="replace")}')
                if hello == 'negotiate': assert first and int(first[0][:2],16) & 0x80, first
                if large: assert r.stdout.split(b'\r\n\r\n',1)[1] == payload, 'large response truncated or altered'
                return first
            for cipher in ('EXP-RC4-MD5','EXP-RC2-CBC-MD5','EXP-DES-CBC-SHA'):
                for hello in ('native','negotiate'):
                    first=run_case(cipher,hello)
                    print('PASS',cipher,hello,'client record prefix',first)
            print('PASS 512 KiB response',run_case('EXP-RC4-MD5','negotiate',True))
            with concurrent.futures.ThreadPoolExecutor(max_workers=8) as pool:
                cases=[pool.submit(run_case,'EXP-RC4-MD5','negotiate') for _ in range(8)]
                for case in cases: case.result()
            print('PASS 8 parallel clients')
            # Exercise no-DNS/no-SNI transparent fallback over 40-bit SSLv3.
            for _ in range(50):
                match=re.search(r'Transparent HTTP Capture : 127\.0\.0\.1:(\d+)',log.read_text(errors='replace'))
                if match: break
                time.sleep(.05)
            assert match, 'private listener address missing from log'
            private_port=int(match.group(1))
            def unknown_case(check_name):
                listener=socket.socket(); listener.bind(('127.0.0.1',0)); listener.listen(1)
                lp=listener.getsockname()[1]; first=[]
                thread=threading.Thread(target=relay,args=(listener,private_port,first,True),daemon=True); thread.start()
                cmd=[old,'s_client','-connect',f'127.0.0.1:{lp}','-cipher','EXP-RC4-MD5','-quiet','-ign_eof','-verify_return_error','-CAfile',str(ca),'-no_tls1','-no_tls1_1','-no_tls1_2']
                if check_name: cmd.extend(['-verify_hostname','msn.com'])
                r=subprocess.run(cmd,input=b'GET /__retroweb__/ca.cer HTTP/1.0\r\nHost: msn.com\r\n\r\n',capture_output=True,timeout=20,env=dict(os.environ,OPENSSL_CONF='/dev/null'))
                thread.join(5)
                return r
            r=unknown_case(False)
            assert r.returncode==0 and b'HTTP/1.0 200' in r.stdout, (r.returncode,r.stderr,r.stdout[:150])
            print('PASS 40-bit transparent unknown-host fallback (CA verified; hostname verification intentionally disabled)')
            r=unknown_case(True)
            print('INFO historical OpenSSL hostname check for *.com:', 'ACCEPTED' if r.returncode==0 and b'HTTP/1.0 200' in r.stdout else 'REJECTED; IE behavior remains untested')
            data=log.read_text(errors='replace')
            assert 'SSLv3 / EXP-RC4-MD5' in data and 'SSLv3 / EXP-RC2-CBC-MD5' in data and 'SSLv3 / EXP-DES-CBC-SHA' in data
        finally:
            server.terminate()
            try: server.wait(timeout=5)
            except subprocess.TimeoutExpired: server.kill(); server.wait()
