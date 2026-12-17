#!/usr/bin/env python3
"""Shared helpers for the scripted protocol smokes.

Every RetroWeb server instance binds the same fixed loopback ports (native
MSN 1863, native Xfire 25999, the AIM PPP gateway 15190 and the Xfire PPP
gateway 15191). Running one smoke right after another can therefore hit a
listener that is still shutting down. `wait_ports_free` gives the previous
server time to release its sockets before the next one starts.
"""
import socket
import time

#: Fixed loopback ports every server instance binds.
FIXED_PORTS = (1863, 25999, 5190, 15190, 15191)


def wait_ports_free(ports=FIXED_PORTS, timeout=30):
    """Block until none of `ports` accepts a connection."""
    deadline = time.time() + timeout
    while time.time() < deadline:
        busy = []
        for p in ports:
            try:
                c = socket.create_connection(('127.0.0.1', p), .2)
                c.close()
                busy.append(p)
            except OSError:
                pass
        if not busy:
            return
        time.sleep(.3)
    raise RuntimeError(('ports still busy', busy))
