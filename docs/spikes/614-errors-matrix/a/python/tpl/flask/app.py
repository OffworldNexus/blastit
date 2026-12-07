import ctypes
import logging
import os
import socket
import subprocess
import time

from flask import Flask, Response

app = Flask(__name__)
app.debug = os.environ.get("APP_DEBUG") == "1"  # the debug page on/off is the only knob
log = logging.getLogger("app")
logging.basicConfig(level=logging.INFO)


@app.route("/", defaults={"p": ""})
@app.route("/<path:p>")
def dispatch(p):
    path = "/" + p
    if path == "/ok":
        return "ok\n"
    if path == "/sync-raise":
        raise ValueError("sync boom SECRET-XYZ-123 in /sync-raise")
    if path == "/logged":
        try:
            raise KeyError("handled key missing SECRET-XYZ-123")
        except KeyError:
            app.logger.exception("handled failure logged by the app")
            return Response("handled by app\n", status=500, mimetype="text/plain")
    if path == "/gen-raise-first":

        def gen():
            raise RuntimeError("generator boom before first chunk SECRET-XYZ-123")
            yield b""

        return Response(gen(), mimetype="text/plain")
    if path == "/gen-mid":

        def gen():
            yield b"part1\n"
            time.sleep(0.3)
            raise RuntimeError("mid-stream boom after headers SECRET-XYZ-123")

        return Response(gen(), mimetype="text/plain")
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
        return "slow done\n"
    if path == "/mount":
        libc = ctypes.CDLL(None, use_errno=True)
        rc = libc.mount(b"none", b"/nonexistent-blastit-614", b"tmpfs", 0, None)
        return f"mount rc={rc} errno={ctypes.get_errno()}\n"
    if path == "/spawn":
        out = subprocess.run(["/bin/true"], capture_output=True)
        return f"spawned rc={out.returncode}\n"
    if path == "/net":
        s = socket.socket()
        s.settimeout(3)
        try:
            s.connect(("192.0.2.1", 9))
            return "connected\n"
        except OSError as e:
            return f"refused: {e}\n"
    return Response("no route\n", status=404, mimetype="text/plain")
