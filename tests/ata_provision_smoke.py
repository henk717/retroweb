#!/usr/bin/env python3
"""Exercise the shared SPA/PAP flat-profile endpoint over a real HTTP listener."""
import hashlib
import http.client
import json
import pathlib
import re
import socket
import subprocess
import sys
import tempfile
import time
import tomllib
import xml.etree.ElementTree as ET
import uuid

binary = str(pathlib.Path(sys.argv[1]).resolve())
command = (['/bin/sh', binary] if '--ape' in sys.argv else [binary])
GENERIC = '/_ata/provision/default.xml'
USERNAME = 'test&adapter'
PASSWORD = 'p<&>"\'word'
ADMIN = 'test-admin'
with tempfile.TemporaryDirectory(prefix='retroweb-ata-') as tmp:
    root = pathlib.Path(tmp)
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0))
        port = sock.getsockname()[1]
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sock:
        sock.bind(('127.0.0.1', 0))
        sip_port = sock.getsockname()[1]
    cfg = root/'config.toml'
    cfg.write_text(f'listen="127.0.0.1:{port}"\nmail_enabled=false\n'
                   'browservice_enabled=false\nrss_feeds=[]\n'
                   f'[sip_server]\nenabled=true\nbind_address="127.0.0.1:{sip_port}"\n')

    def api(method, path, body=None, host=None, admin=None):
        conn = http.client.HTTPConnection('127.0.0.1', port, timeout=5)
        headers = {'Content-Type': 'application/json'}
        if host is not None:
            headers['Host'] = host
        if admin is not None:
            headers['X-Admin-Token'] = admin
        try:
            conn.request(method, path, None if body is None else json.dumps(body), headers)
            resp = conn.getresponse()
            return resp.status, dict((k.lower(), v) for k,v in resp.getheaders()), resp.read()
        finally:
            conn.close()

    def get_settings():
        status, _, raw = api('GET', '/_api/status')
        assert status == 200
        return json.loads(raw)['settings']

    def change_profile(action, admin=ADMIN):
        return api('POST', '/_api/ata-provision', {'username': USERNAME, 'action': action}, admin=admin)

    def profile(path, proxy, username, password, host=None):
        status, headers, raw = api('GET', path, host=host)
        assert status == 200, (status, raw)
        assert headers['content-type'].startswith('text/xml') and 'no-store' in headers['cache-control']
        for field in ['Outbound_Proxy', 'Registrar_Server', 'Auth_ID'] + ([] if password else ['Password']):
            assert f'<{field}_1_ ua="na"></{field}_1_>'.encode() in raw
        tree = ET.fromstring(raw)
        assert tree.tag == 'flat-profile'
        assert all(child.tag.endswith('_1_') and child.attrib == {'ua': 'na'} for child in tree)
        fields = {child.tag: child.text or '' for child in tree}
        assert fields['Proxy_1_'] == proxy
        assert fields['User_ID_1_'] == username and fields['Display_Name_1_'] == username
        assert fields['Password_1_'] == password
        assert fields['Register_1_'] == 'Yes' and fields['Preferred_Codec_1_'] == 'G711u'
        assert fields['Echo_Canc_Enable_1_'] == 'No' and fields['Silence_Supp_Enable_1_'] == 'No'
        assert fields['FAX_Enable_T38_1_'] == 'No'
        assert fields['Jitter_Buffer_Adjustment_1_'] == 'No'
        assert 'Network_Jitter_Level_1_' not in fields
        assert fields['Dial_Plan_1_'] == '(xx.)' and 'Profile_Rule_1_' not in fields
        assert len(fields) == len(tree)
        return raw

    def register_from_profile(raw, authenticated):
        fields = {child.tag: child.text or '' for child in ET.fromstring(raw)}
        host, port_text = fields['Proxy_1_'].rsplit(':', 1)
        target = (host, int(port_text))
        username = fields['User_ID_1_']
        password = fields['Password_1_']
        uri = f'sip:{host}:{port_text}'
        call_id = uuid.uuid4().hex
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sock:
            sock.bind(('127.0.0.1', 0))
            sock.settimeout(.75)
            local = f'127.0.0.1:{sock.getsockname()[1]}'
            aor = f'<sip:{username}@{host}:{port_text}>'
            def exchange(seq, authorization=None):
                lines = [f'REGISTER {uri} SIP/2.0',
                         f'Via: SIP/2.0/UDP {local};branch=z9hG4bK{uuid.uuid4().hex}',
                         'Max-Forwards: 70', f'From: {aor};tag={call_id}', f'To: {aor}',
                         f'Call-ID: {call_id}', f'CSeq: {seq} REGISTER',
                         f'Contact: <sip:{username}@{local}>', 'Expires: 60']
                if authorization:
                    lines.append('Authorization: ' + authorization)
                lines.append('Content-Length: 0')
                packet = ('\r\n'.join(lines) + '\r\n\r\n').encode()
                for _ in range(10):
                    sock.sendto(packet, target)
                    try:
                        return sock.recv(16384).decode()
                    except (TimeoutError, ConnectionRefusedError):
                        pass
                raise AssertionError('no SIP response from generated profile proxy')
            response = exchange(1)
            if authenticated:
                assert response.startswith('SIP/2.0 401 '), response
                challenge = re.search(r'^WWW-Authenticate: (.*)$', response, re.M | re.I).group(1)
                realm, nonce = (re.search(rf'{key}="([^"]+)"', challenge).group(1) for key in ('realm', 'nonce'))
                md5 = lambda value: hashlib.md5(value.encode()).hexdigest()
                digest = md5(f'{md5(f"{username}:{realm}:{password}")}:{nonce}:{md5(f"REGISTER:{uri}")}')
                response = exchange(2, f'Digest username="{username}", realm="{realm}", nonce="{nonce}", uri="{uri}", response="{digest}", algorithm=MD5')
            assert response.startswith('SIP/2.0 200 '), response

    def run():
        log = (root/'server.log').open('a')
        p = subprocess.Popen(command+['run','-c',str(cfg)], cwd=root, stdout=log, stderr=subprocess.STDOUT)
        for _ in range(300):
            if p.poll() is not None:
                raise RuntimeError((root/'server.log').read_text(errors='replace'))
            try:
                get_settings()
                return p, log
            except (OSError, http.client.HTTPException):
                time.sleep(.1)
        p.terminate(); p.wait(); log.close(); raise RuntimeError('startup timeout')

    def stop(p, log):
        p.terminate()
        try: p.wait(timeout=5)
        except subprocess.TimeoutExpired: p.kill(); p.wait()
        log.close()

    p, log = run()
    try:
        profile(GENERIC, f'ata.example.test:{sip_port}', 'retroweb', '', host='ata.example.test:8080')
        register_from_profile(profile(GENERIC, f'127.0.0.1:{sip_port}', 'retroweb', ''), authenticated=False)
        # HTTP/1.0 ATA without Host must use the accepted local socket IP.
        with socket.create_connection(('127.0.0.1', port), 5) as sock:
            sock.sendall(f'GET {GENERIC} HTTP/1.0\r\n\r\n'.encode())
            data = b''
            while chunk := sock.recv(4096): data += chunk
        assert b'200 OK' in data and f'<Proxy_1_ ua="na">127.0.0.1:{sip_port}</Proxy_1_>'.encode() in data
        assert change_profile('get', admin=None)[0] == 403
        assert api('POST','/_api/admin-token',{'token':ADMIN})[0] == 200
        current = get_settings()
        current['sip_server']['accounts'] = [{'username':USERNAME,'password':PASSWORD}]
        assert api('POST','/_api/settings',current,admin=ADMIN)[0] == 200
        assert api('GET',GENERIC)[0] == 404
        assert change_profile('get', admin=None)[0] == 401
        status, headers, raw = change_profile('get')
        assert status == 200 and 'no-store' in headers['cache-control'], raw
        link = json.loads(raw)['path']
        assert link.startswith('/_ata/provision/') and len(link.rsplit('/',1)[1]) == 68
        assert USERNAME not in link and PASSWORD not in link
        assert json.loads(change_profile('get')[2])['path'] == link
        raw = profile(link, f'sip.local:{sip_port}', USERNAME, PASSWORD, 'sip.local:8080')
        assert b'&amp;' in raw and b'&lt;' in raw
        # After the settings manager's live restart, use the actual saved XML
        # credentials to complete a digest-authenticated UDP registration.
        time.sleep(2)
        register_from_profile(profile(link, f'127.0.0.1:{sip_port}', USERNAME, PASSWORD), authenticated=True)
        assert api('HEAD',link)[0] == 200 and api('HEAD',link)[2] == b''
        assert api('GET',link,host='evil.test@other.test')[0] == 400
        assert api('GET','/_ata/provision/'+'0'*64+'.xml')[0] == 404
        status_raw = api('GET','/_api/status')[2]
        assert link.encode() not in status_raw and link.rsplit('/',1)[1][:-4].encode() not in status_raw
        assert json.loads(status_raw)['settings']['sip_server']['accounts'][0]['password'] == ''
        assert json.loads(status_raw)['settings']['ata_provision_tokens'] == {}
        disk = tomllib.loads(cfg.read_text())
        assert disk['ata_provision_tokens'][USERNAME] == link.rsplit('/',1)[1][:-4]
    finally: stop(p,log)
    p, log = run()
    try:
        profile(link, f'192.0.2.3:{sip_port}', USERNAME, PASSWORD, '192.0.2.3:12345')
        rotated = json.loads(change_profile('rotate')[2])['path']
        assert rotated != link and api('GET',link)[0] == 404
        profile(rotated, f'sip.local:{sip_port}', USERNAME, PASSWORD, 'sip.local')
        assert change_profile('revoke')[0] == 200 and api('GET',rotated)[0] == 404
        replacement = json.loads(change_profile('get')[2])['path']
        # Removing the account revokes its capability even if a same-named account is added later.
        current = get_settings(); current['sip_server']['accounts'] = []
        assert api('POST','/_api/settings',current,admin=ADMIN)[0] == 200
        assert api('GET',replacement)[0] == 404
        profile(GENERIC, f'sip.local:{sip_port}', 'retroweb','', 'sip.local')
        current['sip_server']['accounts'] = [{'username':USERNAME,'password':PASSWORD}]
        assert api('POST','/_api/settings',current,admin=ADMIN)[0] == 200
        assert api('GET',replacement)[0] == 404
        assert tomllib.loads(cfg.read_text())['ata_provision_tokens'] == {}
    finally: stop(p,log)
    assert link.rsplit('/',1)[1][:-4] not in (root/'server.log').read_text(errors='replace')
print('PASS: generic and private flat profiles, host/SIP port detection, HTTP/1.0 fallback, XML escaping, Line 1 only, auth, persistence, redaction, rotation, revocation and live SIP registrations')
