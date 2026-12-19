#!/usr/bin/env python3
"""Independent emulator probe, NOT a RetroWeb integration test.

Usage: python3 tests/dos_emulator_probe.py /path/to/door_emulator /path/to/pit417.zip
Requires the unmodified The Pit 4.17 archive supplied by the operator. Its files
remain in a temporary directory; no game software is included in the release.
"""
import argparse
import pathlib
import select
import shutil
import socket
import subprocess
import tempfile
import time
import zipfile

ROOT = pathlib.Path(__file__).resolve().parents[1]


def unpack(archive, destination):
    destination = pathlib.Path(destination)
    with zipfile.ZipFile(archive) as z:
        for info in z.infolist():
            # The original distribution is flat. Reject unexpected paths.
            name = info.filename.replace('\\', '/')
            if '/' in name or name in ('', '.', '..'):
                raise ValueError('Unexpected ZIP member: ' + repr(info.filename))
            if not info.is_dir():
                (destination / name).write_bytes(z.read(info))


def door_sys():
    lines = ['COM1:', '38400', '8', '1', '38400', 'Y', 'N', 'Y', 'Y',
             'Test User', 'The World', '555-0100', '555-0100', 'password',
             '10', '1', '11-30-26', '3600', '60', 'GR', '25', 'N', '', '',
             '12-31-99', '1', 'Z', '0', '0', '0', '99999', '01-01-80',
             'C:\\PIT4\\', 'C:\\PIT4\\', 'Retro Sysop', 'Test User', 'none',
             'Y', 'N', 'Y', '7', '0', '11-30-26', '12:00', '12:00',
             '32768', '0', '0', '0', '', '0', '0']
    assert len(lines) == 52
    return ('\r\n'.join(lines) + '\r\n').encode('ascii')


class Probe:
    def __init__(self, emulator, work, exe, args=()):
        self.listener = socket.socket()
        self.listener.bind(('127.0.0.1', 0))
        self.listener.listen(1)
        self.listener.settimeout(20)
        self.log = open(work / 'emulator.log', 'wb')
        cmd = [str(emulator), '--headless', '--max-seconds=90',
               '--com1=tcp:127.0.0.1:' + str(self.listener.getsockname()[1]),
               str(work / exe), *args]
        self.proc = subprocess.Popen(cmd, cwd=work, stdout=self.log, stderr=subprocess.STDOUT)
        try:
            self.conn, _ = self.listener.accept()
        except BaseException:
            self.close()
            raise
        self.conn.setblocking(False)
        self.buffer = b''

    def until(self, marker, timeout=20):
        deadline = time.monotonic() + timeout
        while marker not in self.buffer:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise AssertionError('missing %r; received tail %r' % (marker, self.buffer[-1500:]))
            ready, _, _ = select.select([self.conn], [], [], remaining)
            if not ready:
                continue
            chunk = self.conn.recv(65536)
            if not chunk:
                raise AssertionError('disconnected before %r; tail %r' % (marker, self.buffer[-1500:]))
            self.buffer += chunk
        pos = self.buffer.index(marker) + len(marker)
        self.buffer = self.buffer[pos:]

    def send(self, data):
        # Give the DOS program time to finish rendering and begin polling COM1.
        time.sleep(0.8)
        for byte in data:
            self.conn.sendall(bytes([byte]))
            time.sleep(0.05)

    def close(self):
        if hasattr(self, 'conn'):
            self.conn.close()
        self.listener.close()
        if self.proc.poll() is None:
            self.proc.terminate()
            try:
                self.proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait()
        self.log.close()


def diagnostic(emulator, work):
    shutil.copy(ROOT / 'third_party/oxide-door-check/OXIDECHK.EXE', work)
    (work / 'DORINFO1.DEF').write_bytes(
        b'RetroWeb BBS\r\nRetro\r\nSysop\r\nCOM1\r\n38400 BAUD,N,8,1\r\n0\r\n'
        b'Test\r\nUser\r\nThe World\r\n1\r\n10\r\n30\r\n')
    for run in (1, 2):
        p = Probe(emulator, work, 'OXIDECHK.EXE')
        try:
            p.until(b'Caller: Test User')
            p.until(('Current runs: %d' % run).encode())
            p.until(b'[Q]uit:')
            p.send(b'I')
            p.until(b'Caller: Test User')
            p.until(b'[Q]uit:')
            p.send(b'Q')
            p.until(b'Returning to OxideBB')
            rc = p.proc.wait(timeout=10)
            assert rc == 0, 'diagnostic exited %d' % rc
        finally:
            p.close()
    assert 'runs=2' in (work / 'OXIDECHK.DAT').read_text()
    print('PASS: diagnostic COM1 input/output, DORINFO1.DEF, exit and persistence')


def pit(emulator, archive, work):
    dist = work / 'dist'
    game = work / 'PIT4'
    dist.mkdir(); game.mkdir()
    unpack(archive, dist)
    unpack(dist / 'PIT417E.ZIP', game)
    unpack(dist / 'PIT417G.ZIP', game)
    for name in ('CONFIG', 'GAME', 'BATTLE'):
        (game / name).mkdir()
    unpack(game / 'CONFIG.ZIP', game / 'CONFIG')
    unpack(game / 'GAME.ZIP', game / 'GAME')
    (game / 'DOOR.SYS').write_bytes(door_sys())
    p = Probe(emulator, game, 'PIT.EXE', ['/NODE=1'])
    try:
        p.until(b'<Space Bar>')
        p.send(b' ')
        p.until(b'COLOR MONITOR?')
        p.send(b'Y')
        p.until(b'Music. Did you hear any MUSIC')
        p.send(b'N')
        p.until(b'ANSI')
        p.send(b'R')
        p.until(b'TEST USER')
        p.send(b'Hero\r')
        p.until(b'Hero')
        time.sleep(1)
        p.send(b'Have at you!\r')
        p.until(b'Have at you!')
        time.sleep(1)
        p.send(b'Ouch!\r')
        p.until(b'<PRESS ANY KEY>')
        p.send(b'\r')
        p.until(b'FAST LOGON')
        print('PASS: The Pit 4.17: DOOR.SYS, COM1, ANSI output, serial input and new-player prompts')
    finally:
        p.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('emulator', type=pathlib.Path)
    parser.add_argument('pit_archive', type=pathlib.Path)
    args = parser.parse_args()
    emulator = args.emulator.resolve()
    archive = args.pit_archive.resolve()
    with tempfile.TemporaryDirectory(prefix='retroweb-door-probe-') as tmp:
        root = pathlib.Path(tmp)
        check = root / 'check'; check.mkdir()
        diagnostic(emulator, check)
        pit(emulator, archive, root)


if __name__ == '__main__':
    main()
