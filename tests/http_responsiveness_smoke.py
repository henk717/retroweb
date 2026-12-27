#!/usr/bin/env python3
"""A blocked configuration read must not stall the local HTTP control plane.

Linux-only fault injection: a FIFO replaces proxylist.txt after startup.
The FIFO has no writer, so OS reads remain stuck for the duration of the test.
Use just two Tokio workers to catch accidental synchronous request-path I/O.
"""
import concurrent.futures
import http.client
import json
import os
import pathlib
import socket
import subprocess
import sys
import tempfile
import time

binary = pathlib.Path(sys.argv[1]).resolve()
with binary.open("rb") as f:
    command = [str(binary)] if f.read(4) == b"\x7fELF" else ["/bin/sh", str(binary)]
with tempfile.TemporaryDirectory(prefix="retroweb-blocked-drive-") as root:
    root = pathlib.Path(root)
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    cfg = root / "config.toml"
    cfg.write_text(f'listen="127.0.0.1:{port}"\ndata_dir="{root}/data"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\nmodem_profile="unlimited"\n')
    log = root / "server.log"
    with log.open("wb") as stream:
        process = subprocess.Popen(command + ["run", "-c", str(cfg)], cwd=root, stdout=stream, stderr=stream,
                                   env=dict(os.environ, TOKIO_WORKER_THREADS="2"))
        try:
            def request(path, timeout=4):
                start = time.monotonic()
                conn = http.client.HTTPConnection("localhost", port, timeout=timeout)
                try:
                    conn.request("GET", path, headers={"Connection": "close"})
                    response = conn.getresponse()
                    return response.status, response.read(), time.monotonic() - start
                finally:
                    conn.close()

            for _ in range(300):
                if process.poll() is not None:
                    raise RuntimeError(log.read_text(errors="replace"))
                try:
                    assert request("/")[0] == 200
                    break
                except OSError:
                    time.sleep(.1)
            else:
                raise RuntimeError("RetroWeb startup timeout")

            proxylist = root / "data/proxylist.txt"
            proxylist.unlink(missing_ok=True)
            os.mkfifo(proxylist)
            with concurrent.futures.ThreadPoolExecutor(max_workers=28) as pool:
                # The policy read stalls in the OS. More requests than the policy
                # pool has permits must not starve the executor or admin UI.
                blocked = [pool.submit(request, "/_proxy/http://127.0.0.1:1/", 12) for _ in range(20)]
                time.sleep(.15)
                results = list(pool.map(request, ["/", "/_api/status"] * 4))
                for status, body, elapsed in results:
                    assert status == 200, (status, body[:300])
                    assert elapsed < 2.5, (elapsed, body[:100])
                assert json.loads(results[1][1])["ok"]
                print("Local shell and status while 20 proxy requests stall:",
                      ", ".join(f"{r[2]:.3f}s" for r in results))
                for future in blocked:
                    future.result()
        finally:
            process.kill()  # A blocked OS read cannot be cancelled by async shutdown.
            process.wait(timeout=10)
