"""#616 throwaway prototype: the dev error layers, fed by the REAL binary's event stream.

    BLASTIT_LOG_FORMAT=json blastit dev | uv run --no-project errview.py --mode log|panel|ui --root DIR

It stands in for init's renderer: it reads exactly what init emits today (JSON events),
and shows what the design's `error` event, sticky panel and `--ui` dashboard would print.
The one thing it must GUESS is the grouping of a trace (today one `app.output` per line):
the design replaces that guess with a structured NOTE frame from each view crate.
Redraws are driven only by incoming events (no thread, no timer). Stdlib only.
"""

import argparse
import json
import os
import re
import shutil
import sys

RESET, BOLD, DIM, RED, YEL, GRN, CYN = (
    "\x1b[0m",
    "\x1b[1m",
    "\x1b[2m",
    "\x1b[31m",
    "\x1b[33m",
    "\x1b[32m",
    "\x1b[36m",
)
LIB = re.compile(
    r"site-packages|dist-packages|node_modules|/usr/lib/python|<frozen|node:internal|/vendor/|/proc/self/fd/"
)
SIG = {6: "SIGABRT", 9: "SIGKILL", 11: "SIGSEGV", 15: "SIGTERM", 31: "SIGSYS"}

PY_FRAME = re.compile(r'^  File "(?P<file>[^"]+)", line (?P<line>\d+), in (?P<fn>.+)$')
PY_END = re.compile(r"^(?P<cls>[A-Za-z_][\w.]*)(: (?P<msg>.*))?$")
PHP_HEAD = re.compile(
    r"^PHP (?P<sev>Fatal error|Parse error|Warning|Notice|Deprecated):\s+(?P<rest>.*)$"
)
PHP_UNCAUGHT = re.compile(
    r"^Uncaught (?P<cls>[\w\\]+): (?P<msg>.*) in (?P<file>/\S+):(?P<line>\d+)$"
)
PHP_IN = re.compile(r"^(?P<msg>.*) in (?P<file>/\S+) on line (?P<line>\d+)$")
NODE_AT = re.compile(
    r"^\s+at (?:(?P<fn>.+?) \()?(?P<file>(?:file://)?[^()\s]+?):(?P<line>\d+):(?P<col>\d+)\)?$"
)
NODE_ERR = re.compile(
    r"^(?P<cls>[A-Z]\w*(?:Error|Exception)?)(?: \[\w+\])?: (?P<msg>.*)$"
)
NODE_LOC = re.compile(r"^(?P<file>(?:file://)?/\S+):(?P<line>\d+)$")
STREAM_FAILED = re.compile(
    r"^blastit view: stream \d+ failed: (?P<cls>\w+)(?:: (?P<msg>.*))?$"
)


class Error:
    """The design's `error` event, as far as stderr lets a prototype rebuild it."""

    def __init__(self, ts, route, runtime, kind="exception"):
        self.ts, self.route, self.runtime, self.kind = ts, route, runtime, kind
        self.cls, self.msg, self.frames, self.context = "", "", [], []
        self.severity, self.request, self.serving, self.hint, self.count = (
            "error",
            None,
            "yes",
            "",
            1,
        )

    def fingerprint(self):
        app = tuple((f, l) for f, l, _, lib in self.frames if not lib)
        return (self.route, self.kind, self.cls, app or (self.msg if self.kind != "crash" else ""))


class Grouper:
    """Turns consecutive app.output lines into one Error (the guess the NOTE frame removes)."""

    def __init__(self):
        self.lines, self.route, self.ts = [], None, None

    def feed(self, ev):
        out = []
        if self.lines and (
            ev.get("route") != self.route
            or ev["ts"][:21] > self.ts[:21]
            and not self._cont(ev["line"])
        ):
            out += self.flush()
        if not self.lines:
            self.route, self.ts = ev.get("route"), ev["ts"]
        self.lines.append(ev["line"])
        self.ts = ev["ts"]
        return out

    @staticmethod
    def _cont(line):
        return (
            line.startswith((" ", "\t", "#", "Stack trace", "Traceback", "Node.js"))
            or not line.strip()
        )

    def flush(self):
        lines, self.lines = self.lines, []
        return parse(lines, self.route, self.ts) if lines else []


def parse(lines, route, ts):
    """Return a list of Error or plain ('line', text) items."""
    items, i = [], 0
    while i < len(lines):
        line = lines[i]
        m = STREAM_FAILED.match(line)
        if m:
            e = Error(ts, route, "node")
            e.cls, e.msg = m["cls"], m["msg"] or ""
            e.hint = "the view printed only the class name; the design makes it send the stack"
            items.append(e)
            i += 1
            continue
        if line.startswith("Traceback (most recent call last):"):
            e = Error(ts, route, "python")
            if items and isinstance(items[-1], tuple):
                e.context.append(items.pop()[1])
            i += 1
            while i < len(lines):
                f = PY_FRAME.match(lines[i])
                if f:
                    e.frames.append(
                        (
                            f["file"],
                            int(f["line"]),
                            f["fn"],
                            bool(LIB.search(f["file"])),
                        )
                    )
                    i += 1
                    continue
                if lines[i].startswith("    ") or not lines[i].strip():
                    i += 1
                    continue
                end = PY_END.match(lines[i])
                if end:
                    e.cls, e.msg = end["cls"], end["msg"] or ""
                    i += 1
                break
            items.append(e)
            continue
        h = PHP_HEAD.match(line)
        if h:
            e = Error(ts, route, "php")
            e.severity = (
                "warning"
                if h["sev"] in ("Warning", "Notice", "Deprecated")
                else "error"
            )
            u = PHP_UNCAUGHT.match(h["rest"])
            if u:
                e.cls, e.msg = u["cls"], u["msg"]
                e.frames.append((u["file"], int(u["line"]), "{main}", False))
            else:
                p = PHP_IN.match(h["rest"])
                e.cls = "PHP " + h["sev"]
                e.msg = p["msg"] if p else h["rest"]
                if p:
                    e.frames.append((p["file"], int(p["line"]), "", False))
            i += 1
            while i < len(lines) and (
                lines[i].startswith(("Stack trace:", "#", "  thrown in"))
            ):
                i += 1
            items.append(e)
            continue
        loc = NODE_LOC.match(line)
        if (
            loc
            or NODE_ERR.match(line)
            and i + 1 < len(lines)
            and NODE_AT.match(lines[i + 1])
        ):
            e = Error(ts, route, "node")
            while i < len(lines) and not NODE_ERR.match(lines[i]):
                i += 1
            if i < len(lines):
                m = NODE_ERR.match(lines[i])
                e.cls, e.msg = m["cls"], m["msg"]
                i += 1
            while i < len(lines) and (
                NODE_AT.match(lines[i])
                or not lines[i].strip()
                or lines[i].startswith(("Node.js", "  ", "}"))
            ):
                a = NODE_AT.match(lines[i])
                if a:
                    f = a["file"].removeprefix("file://")
                    e.frames.append(
                        (
                            f,
                            int(a["line"]),
                            a["fn"] or "<anonymous>",
                            bool(LIB.search(f)),
                        )
                    )
                i += 1
            items.append(e)
            continue
        items.append(("line", line))
        i += 1
    return items


def short(path, root):
    path = path.removeprefix("file://")
    if root and path.startswith(root.rstrip("/") + "/"):
        return "./" + path[len(root.rstrip("/")) + 1 :]
    m = re.search(r"(?:site-packages|node_modules)/(.*)$", path)
    return ("…/" + m.group(1)) if m else path


class View:
    def __init__(self, mode, root, colour):
        self.mode, self.root, self.c = mode, root, colour
        self.errors, self.seen, self.log = [], {}, []
        self.pending = []  # errors waiting for their request line
        self.crashes = {}  # route -> list of crash ts (seconds)
        self.routes = {}  # route -> last status
        self.last_ok = {}  # route -> ts of its last 2xx/3xx
        self.url = ""
        cols, rows = shutil.get_terminal_size((100, 30))
        self.cols, self.rows = cols, rows
        if mode == "panel":
            self.out(
                f"\x1b[1;{rows - 5}r\x1b[{rows - 5};1H"
            )  # scroll region above a 5-line panel
        if mode == "ui":
            self.out("\x1b[?1049h\x1b[?25l")

    def s(self, code, text):
        return f"{code}{text}{RESET}" if self.c else text

    def out(self, text):
        sys.stdout.write(text)
        sys.stdout.flush()

    def row(self, ts, level, name, detail):
        lv = {"ERROR": RED, "WARN": YEL, "INFO": ""}[level]
        head = f"{self.s(DIM, ts[11:23])} {self.s(lv, f'{level:<5}')} {name:<10}"
        return f"{head} {detail}"

    def render_error(self, e):
        req = (
            f"{e.request['method']} {e.request['path']} → {e.route}  "
            if e.request
            else (f"{e.route}  " if e.route else "")
        )
        status = f"{self.s(RED, str(e.request['status']))}  " if e.request else ""
        head = self.row(
            e.ts,
            "ERROR" if e.severity == "error" else "WARN",
            "error",
            f"{req}{status}{self.s(BOLD, e.cls)}{': ' + e.msg if e.msg else ''}",
        )
        out = [head]
        if e.count > 1:
            return [
                self.row(
                    e.ts,
                    "ERROR",
                    "error",
                    f"{req}{status}{self.s(BOLD, e.cls)}: {e.msg} {self.s(DIM, f'· same as {e.first[11:23]} ({e.count}×)')}",
                )
            ]
        pad = " " * 30
        folded = 0
        for f, l, fn, lib in e.frames:
            if lib:
                folded += 1
                continue
            if folded:
                out.append(
                    pad
                    + self.s(
                        DIM, f"… {folded} library frame{'s' if folded > 1 else ''}"
                    )
                )
                folded = 0
            out.append(pad + f"at {fn:<12} {self.s(BOLD, short(f, self.root))}:{l}")
        if folded:
            out.append(
                pad
                + self.s(DIM, f"… {folded} library frame{'s' if folded > 1 else ''}")
            )
        if e.hint:
            out.append(pad + self.s(CYN, "hint: ") + e.hint)
        if e.serving != "yes":
            out.append(pad + self.s(YEL, f"serving: {e.serving}"))
        return out

    def add_error(self, e):
        if not e.cls:  # a trace the text grouping could not rebuild: show it as plain lines
            return
        e.last = e.ts
        key = e.fingerprint()
        if key in self.seen:
            first = self.seen[key]
            first.count += 1
            first.last = e.ts
            e.count, e.first = first.count, first.ts
        else:
            self.seen[key] = e
            e.first = e.ts
            self.errors.append(e)
        self.pending.append(e)

    def emit(self, lines):
        self.log.extend(lines)
        self.log = self.log[-500:]
        if self.mode == "ui":
            self.draw_ui()
            return
        self.out("".join(l + "\n" for l in lines))
        if self.mode == "panel":
            self.draw_panel()

    def flush_pending(self):
        lines = []
        for e in self.pending:
            lines += self.render_error(e)
        self.pending = []
        if lines:
            self.emit(lines)

    def on(self, ev):
        name = ev.get("event")
        if name == "request":
            st, route = ev["status"], ev.get("route")
            self.routes[route] = st
            if st < 400:
                self.last_ok[route] = ev["ts"]
            for e in self.pending:
                if (
                    e.route == route
                    and e.request is None
                    and (st >= 500 or ev.get("outcome") == "view_died")
                ):
                    e.request = ev
                    if ev.get("outcome") == "view_died" and st < 500:
                        e.hint = "the response had started; the client got a cut body"
            if any(e.request is ev for e in self.pending):
                self.flush_pending()
                return
            self.flush_pending()
            if st >= 500 or self.mode == "log" or self.mode == "panel":
                lv = "WARN" if st >= 500 else "INFO"
                col = RED if st >= 500 else GRN if st < 300 else YEL
                why = "" if st < 500 else ("  " + self.s(DIM, ev.get("outcome", "")))
                self.emit(
                    [
                        self.row(
                            ev["ts"],
                            lv,
                            "request",
                            f"{ev['method']} {ev['path']} → {route}  {self.s(col, str(st))}{why}  {ev['duration_ms']:.1f}ms",
                        )
                    ]
                )
            return
        if name not in (
            "process.exited",
            "process.spawned",
            "process.cap",
            "process.retired",
        ):
            self.flush_pending()
        if (
            name == "process.exited"
            and ev.get("route")
            and (
                ev.get("signal") not in (None, 15, 9) or ev.get("status", 0) not in (0,)
            )
        ):
            sec = ts_seconds(ev["ts"])
            hist = [t for t in self.crashes.get(ev["route"], []) if sec - t < 60] + [
                sec
            ]
            self.crashes[ev["route"]] = hist
            e = Error(ev["ts"], ev["route"], "process", kind="crash")
            sig = ev.get("signal")
            e.cls = (
                f"view stopped by {SIG.get(sig, f'signal {sig}')}"
                if sig
                else f"view exited with status {ev.get('status')}"
            )
            e.msg = f"pid {ev['pid']}"
            e.serving = (
                f"restarting on the next request ({len(hist)}× in 60 s; backoff after 3)"
                if len(hist) >= 2
                else "restarting on the next request"
            )
            self.add_error(e)
            return
        if name == "ready":
            self.emit(
                [self.row(ev["ts"], "INFO", "ready", f"{ev.get('routes')} views")]
            )
        elif name in ("manifest.warning", "dev.reload"):
            self.emit(
                [
                    self.row(
                        ev["ts"],
                        "WARN" if ev["level"] == "warn" else "INFO",
                        name.split(".")[-1],
                        ev.get("message") or ev.get("reason", ""),
                    )
                ]
            )
        elif self.mode == "log" and name not in (
            "process.cap",
            "process.spawned",
            "boot",
            "runtime",
            "reload",
            "shutdown",
            "process.exited",
            "process.retired",
        ):
            self.emit([self.row(ev["ts"], ev["level"].upper()[:5], name, "")])

    def on_items(self, items):
        lines = []
        for it in items:
            if isinstance(it, Error):
                self.add_error(it)
            else:
                lines.append(
                    self.row(
                        self.ts_last,
                        "INFO",
                        "app",
                        self.s(DIM, "stderr") + "  " + it[1],
                    )
                )
        if lines:
            self.flush_pending()
            self.emit(lines)

    def draw_panel(self):
        top = self.rows - 4
        live = [
            e
            for e in self.errors
            if e.last > self.last_ok.get(e.route, "")
        ]
        bar = "─" * (self.cols - 1)
        lines = [self.s(DIM, bar)]
        if not self.errors:
            lines.append(self.s(GRN, " ✓ no errors"))
        else:
            e = max(self.errors, key=lambda x: x.last)
            n = sum(x.count for x in self.errors)
            state = (
                self.s(RED, f" ● {len(live)} open")
                if live
                else self.s(GRN, " ✓ resolved")
            )
            loc = next(
                (f"{short(f, self.root)}:{l}" for f, l, _, lib in e.frames if not lib),
                "",
            )
            lines.append(
                f"{state} · {n} error{'s' if n > 1 else ''} this session · last {e.last[11:19]}"
            )
            lines.append(f"   {self.s(BOLD, e.cls)}: {e.msg[: self.cols - 30]}")
            lines.append(
                f"   {e.route}  {loc}  {self.s(DIM, e.serving if e.serving != 'yes' else 'still serving')}"
            )
        lines = (lines + [""] * 4)[:4]
        buf = "\x1b7"
        for k, l in enumerate(lines):
            buf += f"\x1b[{top + k};1H\x1b[2K{l}"
        self.out(buf + "\x1b8")

    def draw_ui(self):
        w, h = self.cols, self.rows
        buf = ["\x1b[H\x1b[2J"]
        buf.append(
            self.s(BOLD, " blastit dev ")
            + self.s(DIM, "· single-uid simulation · ")
            + self.s(CYN, self.url)
            + "\n"
        )
        buf.append(self.s(DIM, " views") + "\n")
        for r, st in sorted(self.routes.items(), key=lambda x: str(x[0])):
            crashes = len(self.crashes.get(r, []))
            ok = st < 500 and not crashes
            buf.append(
                f"   {self.s(GRN, '●') if ok else self.s(RED, '●')} {str(r):<12} last {st}  {self.s(DIM, f'{crashes} crash(es) in 60 s') if crashes else ''}\n"
            )
        buf.append(self.s(DIM, " errors") + "\n")
        for e in self.errors[-4:]:
            buf.append(
                f"   {e.last[11:19]}  {e.count:>2}×  {e.route:<8} {self.s(BOLD, e.cls)}: {e.msg[: w - 40]}\n"
            )
        if self.errors:
            e = max(self.errors, key=lambda x: x.last)
            buf.append(self.s(DIM, " latest") + "\n")
            for l in self.render_error_detail(e)[
                : max(3, h - 12 - len(self.routes) - min(4, len(self.errors)) - 6)
            ]:
                buf.append("   " + l + "\n")
        buf.append(self.s(DIM, " log") + "\n")
        for l in self.log[-5:]:
            buf.append("   " + l[: w + 20] + "\n")
        self.out("".join(buf))

    def render_error_detail(self, e):
        out = [f"{self.s(BOLD, e.cls)}: {e.msg}"]
        for f, l, fn, lib in e.frames[-8:]:
            t = f"at {fn} {short(f, self.root)}:{l}"
            out.append(self.s(DIM, t) if lib else t)
        if e.hint:
            out.append(self.s(CYN, "hint: ") + e.hint)
        return out

    def close(self):
        self.flush_pending()
        if self.mode == "panel":
            self.out(f"\x1b[r\x1b[{self.rows};1H")
        if self.mode == "ui":
            self.out("\x1b[?25h\x1b[?1049l")


def ts_seconds(ts):
    h, m, s = ts[11:23].split(":")
    return int(h) * 3600 + int(m) * 60 + float(s)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--mode", choices=["log", "panel", "ui"], default="log")
    ap.add_argument("--root", default=os.getcwd())
    ap.add_argument("--url", default="")
    a = ap.parse_args()
    view = View(a.mode, os.path.realpath(a.root), not os.environ.get("NO_COLOR"))
    view.url = a.url
    view.ts_last = "0000-00-00T00:00:00.000Z"
    g = Grouper()
    try:
        for raw in sys.stdin:
            try:
                ev = json.loads(raw)
            except ValueError:
                view.on_items([("line", raw.rstrip())])
                continue
            view.ts_last = ev.get("ts", view.ts_last)
            if ev.get("event") == "app.output":
                view.on_items(g.feed(ev))
                continue
            view.on_items(g.flush())
            view.on(ev)
        view.on_items(g.flush())
    finally:
        view.close()


if __name__ == "__main__":
    main()
