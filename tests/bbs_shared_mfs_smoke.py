#!/usr/bin/env python3
"""Linux integration of the same DOS MFS broker used by Windows shared doors.

Usage: python3 tests/bbs_shared_mfs_smoke.py [path/to/dosemu2.com]
Requires rustc and nasm. No commercial door game is needed.
"""
import json
import os
import pathlib
import secrets
import shutil
import signal
import subprocess
import sys
import tempfile
import time

ROOT = pathlib.Path(__file__).resolve().parents[1]
RUNTIME = ROOT / "third_party/dosemu-runtime"
COMPANION = pathlib.Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else RUNTIME / "dosemu2.com"

# The first DOS guest opens a common game file deny-none, locks its first
# byte, writes a value and stays alive. The second must see sharing/record
# conflicts while the first is alive, then acquire the same lock later.
ASM = r"""
org 100h
%if NODE = 2
mov ax,3d12h                 ; deny all read/write open must fail
mov dx,filename
int 21h
jnc share_fail
mov dx,share_ok
mov ah,09h
int 21h
%endif
mov ax,3d42h                 ; deny none, read/write
mov dx,filename
int 21h
jc fail
mov bx,ax
mov ax,5c00h                 ; DOS record lock [0,1)
xor cx,cx
xor dx,dx
xor si,si
mov di,1
int 21h
jc denied
%if NODE = 1
mov ah,40h
mov cx,1
mov dx,value
int 21h
jc fail
%elif NODE = 3
mov ah,3fh
mov cx,1
mov dx,readval
int 21h
jc fail
cmp byte [readval],'A'
jne fail
%endif
mov dx,acquired
mov ah,09h
int 21h
%if NODE = 1
; Keep the record locked while the second VM runs.
mov cx,180
waitloop:
push cx
mov ax,8600h
mov cx,1
mov dx,0
int 15h
pop cx
loop waitloop
%endif
jmp done
share_fail:
mov dx,share_bad
jmp result
denied:
mov dx,lock_denied
jmp result
fail:
mov dx,error
result:
mov ah,09h
int 21h
done:
mov ax,4c00h
int 21h
filename db 'E:\LOCK.DAT',0
value db 'A'
readval db 0
acquired db 'LOCK_ACQUIRED',13,10,'$'
lock_denied db 'LOCK_DENIED',13,10,'$'
share_ok db 'SHARE_DENIED',13,10,'$'
share_bad db 'SHARE_UNEXPECTEDLY_GRANTED',13,10,'$'
error db 'TEST_FAILED',13,10,'$'
"""


def wait_for(path, marker, proc, timeout=15):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if marker in path.read_bytes():
            return
        if proc.poll() is not None:
            break
        time.sleep(0.02)
    raise AssertionError((marker, path.read_bytes()[-2000:]))


with tempfile.TemporaryDirectory(prefix="retroweb-shared-door-") as tmp:
    root = pathlib.Path(tmp)
    shared = root / "shared game"
    shared.mkdir()
    (shared / "LOCK.DAT").write_bytes(b"0000")
    # Compile the actual std-only RetroWeb broker, not a mock.
    runner = root / "broker.rs"
    runner.write_text(
        f'#[path = {json.dumps(str(ROOT / "src/bbs_door_locks.rs"))}]\nmod locks;\n'
        'fn main() { println!("{}", locks::start(std::env::args().nth(1).unwrap()).unwrap());'
        'loop { std::thread::park(); }}\n'
    )
    binary = root / "broker"
    subprocess.run(["rustc", "--edition=2021", str(runner), "-o", str(binary)], check=True)
    token = secrets.token_hex(32)
    broker = subprocess.Popen([str(binary), token], stdout=subprocess.PIPE, text=True)
    guests = []
    try:
        port = broker.stdout.readline().strip()
        assert port.isdecimal(), port
        # Force the old Windows local-lock branch on Linux: broker must
        # take precedence and actually coordinate the separate processes.
        env = dict(os.environ, RETROWEB_MFS_BROKER_PORT=port,
                   RETROWEB_MFS_BROKER_TOKEN=token,
                   RETROWEB_TEST_LOCAL_MFS_LOCKS="1")
        for node in range(1, 4):
            d = root / str(node)
            (d / "game").mkdir(parents=True)
            (d / "local/drive_c").mkdir(parents=True)
            shutil.copyfile(RUNTIME / "freedos.img", d / "boot.img")
            (d / "lock.asm").write_text(ASM)
            subprocess.run(["nasm", "-f", "bin", f"-DNODE={node}", str(d / "lock.asm"),
                            "-o", str(d / "game/LOCK.COM")], check=True)
            (d / "game/RWDOOR.BAT").write_bytes(b"@echo off\r\nLOCK.COM\r\n")

        def start(node):
            d = root / str(node)
            cmd = ["/bin/sh", str(COMPANION), "--Fcmddir", str(RUNTIME / "commands"),
                   "--Flibdir", str(RUNTIME / "etc"), "--Flocal_dir", str(d / "local"),
                   "--Fdrive_c", str(d / "game"), "-o", str(d / "boot.log"),
                   "-n", "-A" + str(d / "boot.img"), "-ks",
                   "-I", f'disk {{ directory "{shared}" }}']
            with (d / "out").open("wb") as out:
                proc = subprocess.Popen(cmd, cwd=d, env=env, stdin=subprocess.DEVNULL,
                                        stdout=out, stderr=subprocess.STDOUT, start_new_session=True)
            guests.append(proc)
            return proc

        one = start(1)
        wait_for(root / "1/out", b"LOCK_ACQUIRED", one)
        assert one.poll() is None
        two = start(2)
        two.wait(timeout=15)
        result = (root / "2/out").read_bytes()
        assert b"SHARE_DENIED" in result and b"LOCK_DENIED" in result, result[-2000:]
        assert one.poll() is None, "lock owner exited before conflict test finished"

        # Kill node 1 abruptly; its connection closing must free all locks.
        os.killpg(one.pid, signal.SIGKILL)
        one.wait(timeout=10)
        time.sleep(0.1)
        three = start(3)
        three.wait(timeout=15)
        result = (root / "3/out").read_bytes()
        assert b"LOCK_ACQUIRED" in result and b"TEST_FAILED" not in result, result[-2000:]
        assert (shared / "LOCK.DAT").read_bytes().startswith(b"A")
        print("PASS: live shared game data; conflicting DOS share and record locks denied; locks released on killed node")
    finally:
        for proc in guests:
            if proc.poll() is None:
                os.killpg(proc.pid, signal.SIGKILL)
                proc.wait(timeout=10)
        broker.terminate()
        broker.wait(timeout=5)
