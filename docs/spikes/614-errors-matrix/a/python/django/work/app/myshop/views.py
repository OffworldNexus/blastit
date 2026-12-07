import ctypes
import logging
import os
import socket
import subprocess
import time

from django.http import HttpResponse, StreamingHttpResponse

log = logging.getLogger("app")


def handler500(request):
    return HttpResponse(
        "custom handler500 page\n", status=500, content_type="text/plain"
    )


def dispatch(request, p=""):
    path = "/" + p
    if path == "/ok":
        return HttpResponse("ok\n", content_type="text/plain")
    if path == "/sync-raise":
        raise ValueError("sync boom SECRET-XYZ-123 in /sync-raise")
    if path == "/logged":
        try:
            raise KeyError("handled key missing SECRET-XYZ-123")
        except KeyError:
            log.exception("handled failure logged by the app")
            return HttpResponse(
                "handled by app\n", status=500, content_type="text/plain"
            )
    if path == "/gen-raise-first":

        def gen():
            raise RuntimeError("generator boom before first chunk SECRET-XYZ-123")
            yield b""

        return StreamingHttpResponse(gen(), content_type="text/plain")
    if path == "/gen-mid":

        def gen():
            yield b"part1\n"
            time.sleep(0.3)
            raise RuntimeError("mid-stream boom after headers SECRET-XYZ-123")

        return StreamingHttpResponse(gen(), content_type="text/plain")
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
        return HttpResponse("slow done\n", content_type="text/plain")
    if path == "/mount":
        libc = ctypes.CDLL(None, use_errno=True)
        rc = libc.mount(b"none", b"/nonexistent-blastit-614", b"tmpfs", 0, None)
        return HttpResponse(
            f"mount rc={rc} errno={ctypes.get_errno()}\n", content_type="text/plain"
        )
    if path == "/spawn":
        out = subprocess.run(["/bin/true"], capture_output=True)
        return HttpResponse(f"spawned rc={out.returncode}\n", content_type="text/plain")
    if path == "/net":
        s = socket.socket()
        s.settimeout(3)
        try:
            s.connect(("192.0.2.1", 9))
            return HttpResponse("connected\n", content_type="text/plain")
        except OSError as e:
            return HttpResponse(f"refused: {e}\n", content_type="text/plain")
    return HttpResponse("no route\n", status=404, content_type="text/plain")
