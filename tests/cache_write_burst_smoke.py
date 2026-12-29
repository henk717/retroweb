#!/usr/bin/env python3
"""50 live cache misses, with all three write-behind workers stuck in OS I/O.
Linux-only FIFO fault injection; no external upstream is required."""
import concurrent.futures
import errno
import hashlib
import http.client
import http.server
import json
import os
import pathlib
import socket
import stat
import subprocess
import sys
import tempfile
import threading
import time

binary = pathlib.Path(sys.argv[1]).resolve()
with binary.open("rb") as f:
    command = [str(binary)] if f.read(4) == b"\x7fELF" else ["/bin/sh", str(binary)]
host = "assets-cache-test.example"
agent = "RetroWeb burst fixture"
urls = [f"http://{host}/image{i}.gif" for i in range(50)]
body = b"GIF89a" + b"x" * 8192
class Upstream(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_): pass
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Type", "image/gif")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)
    def do_CONNECT(self):
        self.send_response(502)
        self.send_header("Content-Length", "0")
        self.end_headers()

def key(url):
    digest=hashlib.sha256()
    for part in ["live-raw", url, "", "", "", "", "", ""]:
        raw=part.encode()
        digest.update(len(raw).to_bytes(8,"big"))
        digest.update(raw)
    return digest.hexdigest()

class FixtureServer(http.server.ThreadingHTTPServer):
    request_queue_size=128
upstream=FixtureServer(("127.0.0.1",0),Upstream)
threading.Thread(target=upstream.serve_forever,daemon=True).start()
try:
    with tempfile.TemporaryDirectory(prefix="retroweb-cache-write-burst-") as tmp:
        root=pathlib.Path(tmp)
        with socket.socket() as sock:
            sock.bind(("127.0.0.1",0))
            port=sock.getsockname()[1]
        cfg=root/"config.toml"
        cfg.write_text(f'listen="127.0.0.1:{port}"\ndata_dir="{root}/data"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\nmodem_profile="unlimited"\npipeline_order=["raw_live"]\n')
        proxy=f"http://127.0.0.1:{upstream.server_port}"
        env=dict(os.environ,TOKIO_WORKER_THREADS="2",HTTP_PROXY=proxy,HTTPS_PROXY=proxy,http_proxy=proxy,https_proxy=proxy,NO_PROXY="",no_proxy="")
        log=root/"server.log"
        with log.open("wb") as stream:
            process=subprocess.Popen(command+["run","-c",str(cfg)],cwd=root,stdout=stream,stderr=stream,env=env)
            try:
                def request(path,timeout=8):
                    start=time.monotonic()
                    conn=http.client.HTTPConnection("127.0.0.1",port,timeout=timeout)
                    try:
                        conn.request("GET",path,headers={"Connection":"close","User-Agent":agent})
                        response=conn.getresponse()
                        return response.status,response.read(),time.monotonic()-start
                    finally: conn.close()
                for _ in range(300):
                    if process.poll() is not None: raise RuntimeError(log.read_text(errors="replace"))
                    try:
                        assert request("/")[0]==200
                        break
                    except OSError: time.sleep(.1)
                else: raise RuntimeError("startup timeout")
                cachedir=root/"data/cache/raw-live"
                cachedir.mkdir(parents=True,exist_ok=True)
                # The raw writer must read old metadata before storing its new
                # body; these FIFOs have no writer and stall the disk operation.
                fifos=[cachedir/(key(url)+".cache") for url in urls]
                for fifo in fifos: os.mkfifo(fifo)
                with concurrent.futures.ThreadPoolExecutor(max_workers=56) as pool:
                    futures=[pool.submit(request,url,12) for url in urls]
                    time.sleep(.25)
                    shell=pool.submit(request,"/")
                    status=pool.submit(request,"/_api/status")
                    results=[f.result() for f in futures]
                    assert all(code==200 and data==body for code,data,_ in results), results[:3]
                    for future in [shell,status]:
                        code,data,elapsed=future.result()
                        assert code==200 and elapsed<1.5,(code,elapsed)
                assert not list(cachedir.glob("*.body")), "cache writers were not stalled; fixture did not exercise the failure"
                # A policy read failure must never deny the built-in MSN portal.
                policy=root/"data/proxylist.txt"
                policy.unlink(missing_ok=True)
                os.mkfifo(policy)
                with concurrent.futures.ThreadPoolExecutor(max_workers=10) as pool:
                    blocked=[pool.submit(request,"http://127.0.0.1:1/",3) for _ in range(8)]
                    time.sleep(.1)
                    code,data,elapsed=request("/_api/status")
                    assert code==200 and elapsed<1.5
                    msn=request("/_proxy/http://www.msn.com/",15)
                    assert msn[0]==200 and b"Network Access Restricted" not in msn[1],(msn[0],msn[1][:300])
                    for f in blocked: assert f.result()[0]==403
                # Release blocked writers one at a time; each successfully
                # written cache entry replaces its FIFO with normal metadata.
                deadline=time.monotonic()+20
                while time.monotonic()<deadline:
                    remaining=[]
                    for fifo in fifos:
                        if not fifo.exists() or not stat.S_ISFIFO(fifo.stat().st_mode): continue
                        remaining.append(fifo)
                        try:
                            fd=os.open(fifo,os.O_WRONLY|os.O_NONBLOCK)
                            os.close(fd)
                        except OSError as e:
                            if e.errno not in (errno.ENXIO,errno.ENOENT): raise
                    if not remaining: break
                    time.sleep(.02)
                assert all(f.is_file() for f in fifos), "queued cache writes did not complete"
                assert len(list(cachedir.glob("*.body")))==50
                print(f"PASS: 50 live responses with all writers blocked; slowest {max(x[2] for x in results):.3f}s; localhost {shell.result()[2]:.3f}s; status {status.result()[2]:.3f}s; MSN {msn[0]}; all 50 cache writes subsequently completed")
            finally:
                process.kill()
                process.wait(timeout=10)
finally:
    upstream.shutdown()
    upstream.server_close()
