#!/usr/bin/env python3
"""A 50,000-body completed cache must not be opened or enumerated by maintenance.
Linux inotify observes directory opens, not just how quickly HTTP replies.
The large fixture is disposable and already indexed; a small sibling needs work.
"""
import ctypes
import http.client
import json
import os
import pathlib
import socket
import sqlite3
import struct
import subprocess
import sys
import tempfile
import time
import hashlib

binary = pathlib.Path(sys.argv[1]).resolve()
with binary.open('rb') as f:
    command = [str(binary)] if f.read(4) == b'\x7fELF' else ['/bin/sh', str(binary)]
COUNT = 50000
DATA = b'shared cache body'
IN_OPEN = 0x20
IN_ISDIR = 0x40000000
libc = ctypes.CDLL(None, use_errno=True)

with tempfile.TemporaryDirectory(prefix='rw-cache-smb-checkpoint-') as name:
    root = pathlib.Path(name)
    data = root/'data'
    cache = data/'cache'
    large = cache/'wayback/1998/large.example'
    small = cache/'wayback/1998/small.example'
    large.mkdir(parents=True)
    small.mkdir(parents=True)
    first = large/'0.body'
    first.write_bytes(DATA)
    for i in range(1, COUNT):
        os.link(first, large/f'{i}.body')
    pending = small/'new.body'
    pending.write_bytes(DATA)
    file_stamp = f'{len(DATA)}:{first.stat().st_mtime_ns}'
    dir_stamp = str(large.stat().st_mtime_ns)
    digest = hashlib.sha256(DATA).hexdigest()
    prefix = 'wayback/1998/large.example'
    with sqlite3.connect(cache/'.body-dedup.sqlite3') as db:
        db.executescript('CREATE TABLE body_refs(path TEXT PRIMARY KEY,digest TEXT NOT NULL); CREATE TABLE processed(path TEXT PRIMARY KEY,stamp TEXT NOT NULL); CREATE TABLE scanned_dirs(path TEXT PRIMARY KEY,stamp TEXT NOT NULL);')
        db.executemany('INSERT INTO body_refs VALUES(?,?)', ((f'{prefix}/{i}.body', digest) for i in range(COUNT)))
        db.executemany('INSERT INTO processed VALUES(?,?)', ((f'{prefix}/{i}.body', file_stamp) for i in range(COUNT)))
        db.execute('INSERT INTO scanned_dirs VALUES(?,?)', (prefix, dir_stamp))
    (cache/'search').mkdir()
    with sqlite3.connect(cache/'search/index-v1.sqlite') as db:
        db.execute('CREATE TABLE scanned_cache_dirs(path TEXT PRIMARY KEY,stamp TEXT NOT NULL)')
        db.execute('INSERT INTO scanned_cache_dirs VALUES(?,?)', ('cache/'+prefix,dir_stamp))
    with sqlite3.connect(cache/'.wayback-summary.sqlite3') as db:
        db.execute('CREATE TABLE hosts(era TEXT NOT NULL, host TEXT NOT NULL, stamp TEXT NOT NULL,snapshots INTEGER NOT NULL,bytes INTEGER NOT NULL,PRIMARY KEY(era,host))')
        db.execute('INSERT INTO hosts VALUES(?,?,?,?,?)', ('1998','large.example',dir_stamp,COUNT,COUNT*len(DATA)))
    fd = libc.inotify_init1(os.O_NONBLOCK|os.O_CLOEXEC)
    assert fd >= 0, ctypes.get_errno()
    wd = libc.inotify_add_watch(fd, os.fsencode(large), IN_OPEN)
    assert wd >= 0, ctypes.get_errno()
    with socket.socket() as sock:
        sock.bind(('127.0.0.1',0));port=sock.getsockname()[1]
    cfg=root/'config.toml'
    cfg.write_text(f'listen="127.0.0.1:{port}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\n')
    log=root/'server.log'
    def request(refresh=False):
        conn=http.client.HTTPConnection('127.0.0.1',port,timeout=3)
        try:
            conn.request('GET','/_api/status?refresh=1' if refresh else '/_api/status',headers={'Connection':'close'})
            response=conn.getresponse();assert response.status==200
            return json.loads(response.read())
        finally:conn.close()
    def wait(predicate,seconds=25):
        end=time.monotonic()+seconds
        while time.monotonic()<end:
            try:
                value=request()
                if predicate(value):return value
            except OSError:pass
            time.sleep(.1)
        raise AssertionError(log.read_text(errors='replace')[-6000:])
    def assert_no_large_open():
        try: events=os.read(fd,65536)
        except BlockingIOError:return
        offset=0
        while offset<len(events):
            watch,mask,cookie,length=struct.unpack_from('iIII',events,offset)
            offset+=16+length
            assert not (watch==wd and mask&IN_OPEN and mask&IN_ISDIR), 'completed 50k-body directory was opened for a maintenance walk'
    def start():
        with log.open('ab') as stream:
            return subprocess.Popen(command+['run','-c',str(cfg)],cwd=root,stdout=stream,stderr=stream,env=dict(os.environ,NO_COLOR='1'))
    def stop(proc):
        proc.terminate();proc.wait(timeout=10)
    try:
        proc=start()
        try:
            doc=wait(lambda d:d.get('cache') and d['cache']['total_files']==COUNT+1 and d['stats']['cache_search']['running'] and not d['stats']['cache_search']['scanning'] and pending.stat().st_ino==first.stat().st_ino)
            assert doc['cache']['total_bytes']==(COUNT+1)*len(DATA)
            assert_no_large_open()
            later=small/'later.body';later.write_bytes(DATA)
            request(True)
            wait(lambda d:d.get('cache') and d['cache']['total_files']==COUNT+2 and not d['status_details_pending'])
            assert_no_large_open()
        finally:stop(proc)
        proc=start()
        try:
            wait(lambda d:d.get('cache') and d['cache']['total_files']==COUNT+2 and d['stats']['cache_search']['running'] and not d['stats']['cache_search']['scanning'] and later.stat().st_ino==first.stat().st_ino)
            assert_no_large_open()
        finally:stop(proc)
        print('PASS: 50,000 completed cache bodies never had their directory opened by dedup, search or status; changed sibling deduplicated and recounted across restart')
    finally:os.close(fd)
