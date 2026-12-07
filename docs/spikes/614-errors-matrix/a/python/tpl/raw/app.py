import ctypes
import logging
import os
import socket
import subprocess
import time

log = logging.getLogger("app")
logging.basicConfig(level=logging.INFO)


def _text(start_response, status, body, ctype="text/plain"):
    start_response(status, [("Content-Type", ctype)])
    return [body]


def application(environ, start_response):
    path = environ.get("PATH_INFO", "/")
    if path == "/ok":
        return _text(start_response, "200 OK", b"ok\n")
    if path == "/sync-raise":
        raise ValueError("sync boom SECRET-XYZ-123 in /sync-raise")
    if path == "/logged":
        try:
            raise KeyError("handled key missing SECRET-XYZ-123")
        except KeyError:
            log.exception("handled failure logged by the app")
            return _text(
                start_response, "500 Internal Server Error", b"handled by app\n"
            )
    if path == "/gen-raise-first":
        start_response("200 OK", [("Content-Type", "text/plain")])

        def gen():
            raise RuntimeError("generator boom before first chunk SECRET-XYZ-123")
            yield b""  # noqa: makes this a generator

        return gen()
    if path == "/gen-mid":
        start_response("200 OK", [("Content-Type", "text/plain")])

        def gen():
            yield b"part1\n"
            time.sleep(0.3)
            raise RuntimeError("mid-stream boom after headers SECRET-XYZ-123")

        return gen()
    if path == "/exit1":
        os._exit(1)
    if path == "/exit0":
        os._exit(0)
    if path == "/segv":
        ctypes.string_at(0)
    if path == "/hang":
        time.sleep(10**6)
    if path == "/slow":
        time.sleep(4)
        return _text(start_response, "200 OK", b"slow done\n")
    if path == "/mount":
        # mount(2) on a path that does not exist: harmless, fails unless the sandbox kills it
        libc = ctypes.CDLL(None, use_errno=True)
        rc = libc.mount(b"none", b"/nonexistent-blastit-614", b"tmpfs", 0, None)
        return _text(
            start_response,
            "200 OK",
            f"mount rc={rc} errno={ctypes.get_errno()}\n".encode(),
        )
    if path == "/spawn":
        out = subprocess.run(["/bin/true"], capture_output=True)
        return _text(
            start_response, "200 OK", f"spawned rc={out.returncode}\n".encode()
        )
    if path == "/net":
        s = socket.socket()
        s.settimeout(3)
        try:
            s.connect(("192.0.2.1", 9))
            return _text(start_response, "200 OK", b"connected\n")
        except OSError as e:
            return _text(start_response, "200 OK", f"refused: {e}\n".encode())
    return _text(start_response, "404 Not Found", b"no route\n")
