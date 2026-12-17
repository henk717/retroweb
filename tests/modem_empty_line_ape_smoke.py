#!/usr/bin/env python3
"""Exercise blank AT lines over the real Linux PTY modem transport.
Usage: python3 tests/modem_empty_line_ape_smoke.py /path/to/retroweb.com
"""
import http.client
import json
import os
import pathlib
import pty
import select
import socket
import subprocess
import sys
import tempfile
import time


def freeport():
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0))
        return sock.getsockname()[1]


def api(port, method, path, data=None):
    conn = http.client.HTTPConnection('127.0.0.1', port, timeout=3)
    conn.request(method, path, None if data is None else json.dumps(data), {'Content-Type': 'application/json'})
    response = conn.getresponse()
    body = response.read()
    conn.close()
    assert response.status == 200, (response.status, body)
    return json.loads(body)


def wait_for(fn, timeout=40):
    until = time.monotonic() + timeout
    while time.monotonic() < until:
        try:
            result = fn()
            if result:
                return result
        except (OSError, http.client.HTTPException):
            pass
        time.sleep(.05)
    raise AssertionError('startup timeout')


def collect(fd, timeout=.6):
    end = time.monotonic() + timeout
    output = b''
    while time.monotonic() < end:
        if select.select([fd], [], [], end - time.monotonic())[0]:
            output += os.read(fd, 65536)
    return output


def main():
    binary = str(pathlib.Path(sys.argv[1]).resolve())
    with tempfile.TemporaryDirectory(prefix='retroweb-modem-test-') as tmp:
        root = pathlib.Path(tmp)
        data = root / 'data'
        port = freeport()
        config = root / 'config.toml'
        config.write_text(f'listen="127.0.0.1:{port}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\n')
        master, slave = pty.openpty()
        log = (root / 'server.log').open('w+')
        process = subprocess.Popen(['/bin/sh', binary, 'run', '-c', str(config)], cwd=root,
                                   stdout=log, stderr=subprocess.STDOUT,
                                   env=dict(os.environ, NO_COLOR='1', RUST_LOG='info'))
        try:
            settings = wait_for(lambda: api(port, 'GET', '/_api/status')['settings'])
            settings.update(virtual_modem_enabled=True, modem_serial_port=os.ttyname(slave), modem_dial_sound_enabled=False)
            api(port, 'POST', '/_api/settings', settings)
            wait_for(lambda: 'virtual Hayes modem command port ready' in (root / 'server.log').read_text(errors='replace'))

            def exchange(data, expected):
                os.write(master, data)
                actual = collect(master)
                assert actual == expected, (data, expected, actual)

            exchange(b'\r\r', b'')
            exchange(b'  \r', b'')
            exchange(b'AT\r', b'\r\nOK\r\n')
            exchange(b'AT@\r', b'\r\nERROR\r\n')
            exchange(b'ATE1\r', b'\r\nOK\r\n')  # echo starts for subsequent input
            exchange(b'\r', b'\r\n')
            exchange(b'AT\r', b'AT\r\nOK\r\n')
            exchange(b'ATE0\r', b'ATE0\r\nOK\r\n')
            exchange(b'\r', b'')
            exchange(b'ATV0\r', b'\r\n0\r\n')
            exchange(b'\r', b'')
            exchange(b'AT@\r', b'\r\n4\r\n')
            exchange(b'ATQ1\r', b'')
            exchange(b'\r', b'')
            exchange(b'ATQ0V1\r', b'\r\nOK\r\n')
            print('PASS: blank lines, E0/E1 echo, AT, invalid AT, numeric and quiet modes via Linux serial PTY')
        except BaseException:
            log.flush()
            print((root / 'server.log').read_text(errors='replace')[-6000:])
            raise
        finally:
            process.terminate()
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
            os.close(master)
            os.close(slave)
            log.close()


if __name__ == '__main__':
    main()
