#!/usr/bin/env python3
"""Experimental BBS serial integration test. Linux PTY, no real DOS doors."""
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
    with socket.socket() as s:
        s.bind(('127.0.0.1', 0))
        return s.getsockname()[1]


def api(port, method, path, body=None):
    c = http.client.HTTPConnection('127.0.0.1', port, timeout=5)
    c.request(method, path, None if body is None else json.dumps(body), {'Content-Type':'application/json'})
    r = c.getresponse(); data = r.read(); c.close()
    assert r.status == 200, (r.status, data)
    return json.loads(data)


def wait_for(f, timeout=30):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        try:
            result = f()
            if result:
                return result
        except (OSError, http.client.HTTPException):
            pass
        time.sleep(.05)
    raise AssertionError('timed out waiting for server')


class Serial:
    def __init__(self, fd): self.fd, self.buf = fd, b''
    def send(self, data): os.write(self.fd, data)
    def until(self, marker, timeout=8):
        end = time.monotonic() + timeout
        while marker not in self.buf:
            left = end - time.monotonic()
            if left <= 0: raise AssertionError((marker, self.buf[-3000:]))
            if select.select([self.fd], [], [], min(.1, left))[0]:
                self.buf += os.read(self.fd, 65536)
        idx = self.buf.index(marker) + len(marker)
        result, self.buf = self.buf[:idx], self.buf[idx:]
        return result

binary = str(pathlib.Path(sys.argv[1]).resolve()); ape = '--ape' in sys.argv
with tempfile.TemporaryDirectory(prefix='retroweb-bbs-') as tmp:
    root = pathlib.Path(tmp); data = root/'data'; (data/'bbs').mkdir(parents=True)
    (data/'bbs/settings.toml').write_text('idle_timeout_seconds = 2\n')
    master, slave = pty.openpty(); serial = os.ttyname(slave); port = freeport(); line = Serial(master)
    cfg = root/'config.toml'; cfg.write_text(f'listen="127.0.0.1:{port}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\n')
    log = root/'server.log'; out = log.open('w+')
    cmd = (['/bin/sh',binary] if ape else [binary])+['run','-c',str(cfg)]
    proc = subprocess.Popen(cmd, cwd=root, stdout=out, stderr=subprocess.STDOUT, env=dict(os.environ,NO_COLOR='1',RUST_LOG='info'))
    try:
        def status():
            if proc.poll() is not None: raise RuntimeError(log.read_text(errors='replace'))
            return api(port,'GET','/_api/status')
        st = wait_for(status); settings = st['settings']
        # Installed on startup, before a caller dials; existing edits are sacred.
        example = data/'bbs-doors/_example-door/door.toml'
        assert example.is_file() and 'executable = "GAME.EXE"' in example.read_text()
        example.write_text('# sysop-edited example\n')
        settings.update(virtual_modem_enabled=True, modem_serial_port=serial, modem_dial_sound_enabled=False,
                        modem_custom_dials=[{'dial_number':'5','command':'/bin/cat'}])
        api(port,'POST','/_api/settings',settings)
        wait_for(lambda:'virtual Hayes modem command port ready' in log.read_text(errors='replace'))
        # A single serial read may contain the dial command and the first
        # terminal response. Neither should leak into the next Hayes command.
        for dial in (b'ATD5\r', b'ATDT5\r\n'):
            line.send(dial + b'RIPSCRIP015200\r')
            line.until(b'CONNECT')
            line.until(b'Enter username and password.', timeout=5)
            line.send(b'\x07')
            line.until(b'NO CARRIER')
            line.send(b'AT\r')
            line.until(b'OK')
        # A stray terminal identification and an invalid AT command must not
        # poison command mode: the next AT and actual dial still need to work.
        line.send(b'RIPSCRIP015200\r'); line.until(b'ERROR')
        line.send(b'AT@\r'); line.until(b'ERROR')
        line.send(b'AT\r'); line.until(b'OK')
        # The reserved BBS number wins over a conflicting custom route.
        line.send(b'ATD5\r'); line.until(b'CONNECT'); connected = time.monotonic()
        # A terminal can start typing before the delayed welcome; no bytes are lost.
        line.send(b'N\r')
        line.until(b'Choice: '); assert time.monotonic()-connected >= 1.2
        line.until(b'): ');line.send(b'Alice\r');line.until(b'Password (not echoed): ');line.send(b'testpass\r');line.until(b'Confirm password: ');line.send(b'testpass\r');line.until(b'Welcome, Alice!');line.until(b'Command: ')
        line.send(b'P\r'); line.until(b'Message ('); line.send(b'Hello from serial!\r')
        line.until(b'Message saved.'); line.until(b'Command: ')
        line.send(b'D\r'); line.until(b'Door: '); line.send(b'0\r'); line.until(b'Command: ')
        line.send(b'G\r'); line.until(b'NO CARRIER')
        line.send(b'AT\r'); line.until(b'OK')
        # The full fictional number is another route to the same persistent board.
        line.send(b'ATDT+1(202)555-0144\r'); line.until(b'CONNECT'); line.until(b'Choice: ');line.send(b'N\r');line.until(b'): ');line.send(b'Bob\r');line.until(b'Password (not echoed): ');line.send(b'testpass\r');line.until(b'Confirm password: ');line.send(b'testpass\r'); line.until(b'Command: '); line.send(b'R\r')
        line.until(b'Alice: Hello from serial!'); line.until(b'[Enter] Return'); line.send(b'\r'); line.until(b'Command: ')
        # No PPP-style keepalive is sent; idle policy drops back to modem.
        line.until(b'NO CARRIER',timeout=6); line.send(b'AT\r'); line.until(b'OK')
        # The ten-digit alias reaches the same BBS too.
        line.send(b'ATD2025550144\r'); line.until(b'CONNECT'); line.until(b'Choice: ')
        line.until(b'NO CARRIER',timeout=6); line.send(b'AT\r'); line.until(b'OK')
        # Guarded +++ and ATH return to modem without terminating the server.
        (data/'bbs/settings.toml').write_text('idle_timeout_seconds = 10\nbanner_delay_ms = 0\n')
        line.send(b'ATD5\r'); line.until(b'CONNECT'); connected = time.monotonic(); line.until(b'Choice: ')
        assert time.monotonic()-connected < 1.0, 'explicit zero should disable banner delay'
        # A fourth byte before the post-guard must pass through unmodified.
        time.sleep(1.15); line.send(b'+++X\r'); line.until(b'Choose L, N or G.');line.until(b'Choice: ');line.send(b'L\r');line.until(b'): ');line.send(b'Alice\r');line.until(b'Password (not echoed): ');line.send(b'testpass\r');line.until(b'Command: ')
        time.sleep(1.15); line.send(b'+++'); line.until(b'OK',timeout=4)
        line.send(b'ATO\r'); line.until(b'CONNECT'); line.send(b'I\r'); line.until(b'Public handles'); line.until(b'[Enter] Return'); line.send(b'\r'); line.until(b'Command: ')
        time.sleep(1.15); line.send(b'+++'); line.until(b'OK',timeout=4)
        line.send(b'ATH\r'); line.until(b'NO CARRIER'); line.send(b'AT\r'); line.until(b'OK')
        assert (data/'bbs-doors').is_dir()
        assert example.read_text() == '# sysop-edited example\n'
        assert json.loads((data/'bbs/messages.json').read_text())[0]['body'] == 'Hello from serial!'
        if '--door-hangup' in sys.argv:
            # Exercise the real companion. Leave the guest waiting in DOS
            # after writing a save, then hang up from Hayes command mode.
            game = data/'bbs-doors'/'hangup'
            game.mkdir()
            (game/'WAIT.BAT').write_bytes(b'@echo off\r\necho saved>SAVE.DAT\r\n:again\r\npause\r\ngoto again\r\n')
            for shared in (False, True):
                (game/'door.toml').write_text('name="!Hangup"\nexecutable="WAIT.BAT"\nmulti_user=' + str(shared).lower() + '\n')
                line.send(b'ATD5\rL\rAlice\rtestpass\rD\r1\r')
                line.until(b'Starting !Hangup...')
                def saved():
                    directory = game if shared else next((data/'bbs').glob('.door-run-*/game'), None)
                    return directory and any(f.name.lower() == 'save.dat' and b'saved' in f.read_bytes() for f in directory.iterdir())
                wait_for(saved, 8)
                time.sleep(1.15)
                line.send(b'+++'); line.until(b'OK', timeout=4)
                line.send(b'ATH\r'); line.until(b'NO CARRIER')
                assert not list((data/'bbs').glob('.door-run-*'))
                save = next(f for f in game.iterdir() if f.name.lower() == 'save.dat')
                assert b'saved' in save.read_bytes()
                save.unlink()
                line.send(b'AT\r'); line.until(b'OK')
            assert 'door working directory retained' not in log.read_text(errors='replace')
        # A long banner delay must be cancellable when the modem is disabled.
        (data/'bbs/settings.toml').write_text('idle_timeout_seconds = 10\nbanner_delay_ms = 10000\n')
        line.send(b'ATD5\r'); line.until(b'CONNECT')
        settings['virtual_modem_enabled'] = False; api(port,'POST','/_api/settings',settings)
        end = time.monotonic() + 1.0
        while time.monotonic() < end:
            if select.select([master], [], [], .05)[0]: line.buf += os.read(master, 65536)
        assert b'Choice: ' not in line.buf
        assert proc.poll() is None and api(port,'GET','/_api/status')['settings']['virtual_modem_enabled'] is False
        print('PASS: seeded example preservation, cancellable CONNECT/banner delay, early input, serial BBS, invalid-command recovery, timeout and modem recovery')
    finally:
        proc.terminate()
        try: proc.wait(timeout=5)
        except subprocess.TimeoutExpired: proc.kill(); proc.wait()
        os.close(master); os.close(slave); out.close()
