#!/usr/bin/env python3
"""MindSpring alias, seeded adblock docs and Yahoo's two per-client mail eras."""
import http.client
import os
import pathlib
import re
import socket
import subprocess
import sys
import tempfile
import time
import urllib.parse

binary = pathlib.Path(sys.argv[1]).resolve()
modern = 'Mozilla/4.0 (compatible; MSIE 6.0; Windows NT 5.1)'
classic = 'Mozilla/4.0 (compatible; MSIE 5.0; Windows 98)'
win16 = 'Mozilla/2.0 (compatible; MSIE 3.02; Windows 3.1)'


def request(port, url, ua, method='GET', data=None, cookie=None):
    c = http.client.HTTPConnection('127.0.0.1', port, timeout=30)
    headers = {'User-Agent': ua, 'Connection': 'close', 'Host': urllib.parse.urlsplit(url).netloc or 'retroweb.org'}
    if data is not None:
        data = urllib.parse.urlencode(data)
        headers['Content-Type'] = 'application/x-www-form-urlencoded'
    if cookie:
        headers['Cookie'] = cookie
    try:
        c.request(method, url, data, headers)
        r = c.getresponse()
        return r.status, dict((k.lower(), v) for k, v in r.getheaders()), r.read()
    finally:
        c.close()


with tempfile.TemporaryDirectory(prefix='rw-startpage-mail-fixes-') as tmp:
    root = pathlib.Path(tmp)
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0))
        port = sock.getsockname()[1]
    config = root / 'config.toml'
    config.write_text(f'listen="127.0.0.1:{port}"\ndata_dir="{root}/data"\n'
                      'mail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\n')
    with binary.open('rb') as f:
        runner = [str(binary)] if f.read(4) == b'\x7fELF' else ['/bin/sh', str(binary)]
    log_path = root / 'log'
    with log_path.open('w') as log:
        proc = subprocess.Popen(runner + ['run', '-c', str(config)], cwd=root, stdout=log,
                                stderr=log, env=dict(os.environ, NO_COLOR='1'))
        try:
            for _ in range(300):
                if proc.poll() is not None:
                    raise RuntimeError(log_path.read_text())
                try:
                    socket.create_connection(('127.0.0.1', port), .2).close()
                    break
                except OSError:
                    time.sleep(.1)
            else:
                raise RuntimeError('server did not start')
            assert 'manifest.json' in (root / 'data/adblock/README.txt').read_text()
            status, _, page = request(port, 'http://start.mindspring.net/', win16)
            assert status == 200 and b'Subscriber Tools' in page, (status, page[:200])
            assert b'&bull;' not in page and b'\xe2\x80\xa2' not in page, page[:200]
            for label, base in [('proxy', 'http://mail.yahoo.com'), ('portal', '/__retroweb__/webmail/yahoo')]:
                def q(path, ua=modern, method='GET', data=None, cookie=None):
                    return request(port, base + path, ua, method, data, cookie)
                status, _, page = q('/login')
                assert status == 200 and b'.bodywhite' in page and b'color:#ffffff' in page
                assert b'mail_style.css' not in page
                user = 'yahoofix' + label
                status, headers, page = q('/signup', method='POST', data={
                    'username': user, 'password': 'secret123', 'password2': 'secret123', 'full_name': 'Yahoo Test',
                })
                assert status == 200 and b'04_maillogo.gif' in page, (status, page[:200])
                cookie = headers['set-cookie'].split(';')[0]
                status, _, page = q('/compose', cookie=cookie)
                assert status == 200 and b'04_maillogo.gif' in page and b'name="body"' in page
                assert b'<span class=btn>' not in page
                status, _, page = q('/compose', classic, cookie=cookie)
                assert status == 200 and b'04_maillogo.gif' not in page and b'name="body"' in page
                status, _, page = q('/send', method='POST', data={
                    'to': user + '@yahoo.com', 'subject': 'Round two fixture', 'body': '<escaped>\nNext line',
                }, cookie=cookie)
                assert status == 200 and b'Message sent!' in page
                status, _, page = q('/inbox', cookie=cookie)
                ids = re.findall(rb'read\?sid=[^"&]+&amp;uid=(\d+)">Round two fixture', page)
                assert ids, page[:200]
                status, _, page = q('/read?uid=' + ids[0].decode(), cookie=cookie)
                assert status == 200 and b'04_maillogo.gif' in page and b'Read Message' in page
                assert b'&lt;escaped&gt;<br>Next line' in page and b'folder=INBOX&amp;show=old' in page
                status, _, page = q('/read?uid=' + ids[0].decode(), classic, cookie=cookie)
                assert status == 200 and b'04_maillogo.gif' not in page and b'&lt;escaped&gt;' in page
                print('PASS: modern Yahoo login, buttons, compose/send/read and older-era isolation via', label, flush=True)
            print('PASS: MindSpring alias and ASCII separators; adblock README seeded', flush=True)
        except Exception:
            print(log_path.read_text(errors='replace')[-10000:], file=sys.stderr)
            raise
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
