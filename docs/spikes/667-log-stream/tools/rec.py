"""Record a command in a pty as an asciicast v2, while a scenario of requests runs.

uv run --no-project python rec.py OUT.cast COLS ROWS SCENARIO.json -- CMD...
SCENARIO.json: {"wait_url": "http://127.0.0.1:P/ok", "steps": [[delay_s, "shell command"], ...], "tail": 1.5}
The command is stopped with SIGINT after the last step (+tail). Stdlib only.
"""

import fcntl
import json
import os
import pty
import select
import signal
import struct
import subprocess
import sys
import termios
import time
import urllib.error
import urllib.request


def main():
    out, cols, rows, scen = sys.argv[1], int(sys.argv[2]), int(sys.argv[3]), sys.argv[4]
    cmd = sys.argv[sys.argv.index("--") + 1 :]
    scenario = json.load(open(scen))
    pid, fd = pty.fork()
    if pid == 0:
        os.environ["COLUMNS"], os.environ["LINES"] = str(cols), str(rows)
        os.environ.setdefault("TERM", "xterm-256color")
        os.execvp(cmd[0], cmd)
    fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))
    t0 = time.monotonic()
    events = []

    def pump(deadline):
        while True:
            left = deadline - time.monotonic()
            if left <= 0:
                return True
            r, _, _ = select.select([fd], [], [], min(left, 0.05))
            if r:
                try:
                    data = os.read(fd, 65536)
                except OSError:
                    return False
                if not data:
                    return False
                events.append(
                    [
                        round(time.monotonic() - t0, 6),
                        "o",
                        data.decode("utf-8", "replace"),
                    ]
                )

    # wait until the server answers
    url = scenario.get("wait_url")
    ready_by = time.monotonic() + scenario.get("boot_timeout", 90)
    while url and time.monotonic() < ready_by:
        pump(time.monotonic() + 0.3)
        try:
            urllib.request.urlopen(url, timeout=2).read()
            break
        except urllib.error.HTTPError:
            break
        except Exception:
            pass
    for delay, sh in scenario["steps"]:
        pump(time.monotonic() + delay)
        subprocess.run(
            sh,
            shell=True,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            timeout=60,
        )
    pump(time.monotonic() + scenario.get("tail", 1.5))
    os.kill(pid, signal.SIGINT)
    pump(time.monotonic() + 3)
    try:
        os.kill(pid, signal.SIGKILL)
    except ProcessLookupError:
        pass
    os.waitpid(pid, 0)
    with open(out, "w") as f:
        f.write(
            json.dumps(
                {
                    "version": 2,
                    "width": cols,
                    "height": rows,
                    "env": {"TERM": "xterm-256color"},
                }
            )
            + "\n"
        )
        for e in events:
            f.write(json.dumps(e) + "\n")


if __name__ == "__main__":
    main()
