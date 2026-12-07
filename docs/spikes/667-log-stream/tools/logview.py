"""#667 throwaway stand-in for the dev log stream renderer (not Blastit code).

    logview.py [--width N] [--ascii] [--root DIR] < events.jsonl

Input: the real binary's JSON event stream (BLASTIT_LOG_FORMAT=json blastit dev).
Output: the proposed dev log stream:
  - app output in a left lane, one bar glyph per line, coloured by class
    (grey out/info, orange stderr/warning, red error);
  - a lane block joins the next event row with a connector: 'printed before this
    row'. Nothing is attributed to a request;
  - a request's error (the design: a structured NOTE; here rebuilt from the trace
    text, the prototype's one cheat) hangs under its request row as a tree: the
    core error, your file:line, the cause or context, the folded library frames.
Stdlib only.
"""

import json
import os
import re
import sys
import textwrap

ARGS = sys.argv[1:]
WIDTH = int(ARGS[ARGS.index("--width") + 1]) if "--width" in ARGS else 120
ASCII = "--ascii" in ARGS
ROOT = ARGS[ARGS.index("--root") + 1] if "--root" in ARGS else ""
COLOR = not os.environ.get("NO_COLOR") and "--no-color" not in ARGS

R, B, DIM, RED, ORG, GRN, CYN = (
    "\x1b[0m",
    "\x1b[1m",
    "\x1b[90m",
    "\x1b[31m",
    "\x1b[33m",
    "\x1b[32m",
    "\x1b[36m",
)
U = {
    "out": "│",
    "warn": "┃",
    "err": "▌",
    "join": "┗▶",
    "tree": "╰─",
    "ok": "✓",
    "bad": "✗",
    "arrow": "→",
    "dot": "·",
    "ell": "…",
    "ready": "●",
    "you": "← your code",
    "branch": "├",
    "times": "×",
}
A = {
    "out": "|",
    "warn": "!",
    "err": "#",
    "join": "`>",
    "tree": "`-",
    "ok": "ok",
    "bad": "!!",
    "arrow": "->",
    "dot": "-",
    "ell": "...",
    "ready": "*",
    "you": "<- your code",
    "branch": "|",
    "times": "x",
}
G = A if ASCII else U
LIB = re.compile(
    r"site-packages|dist-packages|node_modules|/usr/lib/python|<frozen|node:internal|/vendor/|/proc/self/fd/|^node:"
)


def c(code, text):
    return f"{code}{text}{R}" if COLOR else text


def plain(s):
    return re.sub(r"\x1b\[[0-9;]*m", "", s)


def esc(text):
    return "".join(
        ch if ch >= " " else f"\\x{ord(ch):02x}" for ch in text.replace("\t", "    ")
    )


def short(path):
    path = path.removeprefix("file://")
    if ROOT and path.startswith(ROOT.rstrip("/") + "/"):
        return "./" + path[len(ROOT.rstrip("/")) + 1 :]
    m = re.search(r"(?:site-packages|node_modules|vendor)/(.*)$", path)
    return (G["ell"] + "/" + m.group(1)) if m else path


# ---------- line classification: recognised logger formats ----------
PY_LEVEL = re.compile(r"^(DEBUG|INFO|WARNING|ERROR|CRITICAL):([\w.]+):")
UVICORN = re.compile(r"^(DEBUG|INFO|WARNING|ERROR|CRITICAL)(?::\s|\s[\w.]+: )")
FLASKFMT = re.compile(r"^\[[^\]]+\] (DEBUG|INFO|WARNING|ERROR|CRITICAL) in [\w.]+: ")
LOGURU = re.compile(r"^\d{4}-\d\d-\d\d [\d:.]+(?: [+-]\d\d:\d\d)? \| (\w+)\s*\| ")
STRUCTLOG = re.compile(r"^\d{4}-\d\d-\d\d[T ][\d:.]+Z? \[(\w+)\s*\] ")
MONOLOG = re.compile(
    r"^\[[^\]]+\] [\w.-]+\.(DEBUG|INFO|NOTICE|WARNING|ERROR|CRITICAL|ALERT|EMERGENCY): "
)
ACCESS = re.compile(r"^\d{3} (GET|POST|PUT|PATCH|DELETE|HEAD|OPTIONS) /")
PHPLVL = re.compile(r"^PHP (Fatal error|Parse error|Warning|Notice|Deprecated):\s+")
SGR = re.compile(r"\x1b\[[0-9;]*m")
PINO = {10: "trace", 20: "debug", 30: "info", 40: "warn", 50: "error", 60: "fatal"}
PHPMAP = {
    "Fatal error": "error",
    "Parse error": "error",
    "Warning": "warn",
    "Notice": "info",
    "Deprecated": "warn",
}


def level_class(level):
    level = level.lower()
    if level in ("trace", "debug", "info", "notice", "success"):
        return "out"
    if level in ("warn", "warning", "deprecated"):
        return "warn"
    return "err"


def classify(stream, line):
    """-> (class, recognised?, text, json-object-or-None). The text stays the app's words."""
    s = line.strip()
    if s.startswith("{") and s.endswith("}"):
        try:
            obj = json.loads(s)
        except ValueError:
            obj = None
        if isinstance(obj, dict) and ("level" in obj or "severity" in obj):
            lv = obj.get("level", obj.get("severity"))
            lv = PINO.get(lv, str(lv)) if isinstance(lv, int) else str(lv)
            msg = obj.get("msg") or obj.get("message") or obj.get("event") or ""
            skip = {
                "level",
                "severity",
                "msg",
                "message",
                "event",
                "time",
                "timestamp",
                "pid",
                "hostname",
                "v",
                "err",
                "stack",
                "exception",
            }
            rest = " ".join(
                f"{k}={v if isinstance(v, str) else json.dumps(v)}"
                for k, v in obj.items()
                if k not in skip
            )
            text = f"{lv.upper():<5} {msg}" + (c(DIM, "  " + rest) if rest else "")
            return level_class(lv), True, text, obj
    for rx in (PY_LEVEL, FLASKFMT, UVICORN, LOGURU, STRUCTLOG, MONOLOG):
        m = rx.match(line)
        if m:
            return level_class(m.group(1)), True, line, None
    if ACCESS.match(line):
        return "out", True, line, None
    m = PHPLVL.match(line)
    if m:
        line = re.sub(r" in (/\S+) on line (\d+)$", lambda x: f" {G['dot']} {short(x.group(1))}:{x.group(2)}", line)
        return level_class(PHPMAP[m.group(1)]), True, line, None
    return ("out" if stream == "stdout" else "warn"), False, line, None


# ---------- traces: the prototype's cheat (the design receives them as NOTEs) ----------
PY_FRAME = re.compile(r'File "([^"]+)", line (\d+), in (.+)$')
PY_EXC = re.compile(r"^([A-Za-z_][\w.]*)(?:: (.*))?$")
NODE_AT = re.compile(r"^\s+at (?:(.+?) \()?((?:file://)?[^()\s]+?):(\d+):(\d+)\)?$")
NODE_ERR = re.compile(r"^((?:[A-Z]\w*)?(?:Error|Exception))(?: \[\w+\])?: (.*)$")
PHP_ANY = re.compile(r"(?:Uncaught|Next) ([\w\\]+): (.*) in (/\S+?)(?::(\d+))?$")
MONOLOG_EXC = re.compile(r"\(([\w\\]+)\(code: \d+\): (.*?) at (/[^:]+):(\d+)\)")
PHP_UNCAUGHT = re.compile(r"Uncaught ([\w\\]+): (.*) in (/\S+):(\d+)$")


def strip_group(ln):
    """Remove the '  | ' / '+---' decoration of an ExceptionGroup traceback; return (depth, body)."""
    m = re.match(r"^((?:\s*[|+])+)(.*)$", ln)
    if not m:
        return 0, ln
    depth = m.group(1).count("|") + m.group(1).count("+")
    return depth, m.group(2)


def parse_python(lines):
    excs, frames, link = [], [], None
    for ln in lines:
        depth, body = strip_group(ln)
        b = body.strip()
        if (
            not b
            or set(b) <= set("~^-+ ")
            or b.startswith(("Traceback (most recent", "Exception Group Traceback"))
        ):
            continue
        if "above exception was the direct cause" in b:
            link = "cause"
            continue
        if "During handling of the above exception" in b:
            link = "context"
            continue
        if (
            re.match(r"^\+?-*\s*[\d.]+\s*-*$", b)
            or b.startswith("+-")
            or b.startswith("...")
        ):
            continue
        b = b.removeprefix("> ")
        f = PY_FRAME.search(b)
        if f and b.startswith("File "):
            frames.append((f.group(1), int(f.group(2)), f.group(3).strip()))
            continue
        if body.startswith("    ") and not depth:
            continue
        if depth and body.startswith("    "):
            continue
        e = PY_EXC.match(b)
        if e and (frames or ":" in b or depth):
            exc = {
                "cls": e.group(1),
                "msg": e.group(2) or "",
                "frames": frames,
                "link": link,
                "depth": depth,
            }
            if (
                depth
                and excs
                and excs[-1]["cls"].endswith("ExceptionGroup")
                and excs[-1]["depth"] < depth
            ):
                excs[-1].setdefault("members", []).append(exc)
            else:
                excs.append(exc)
            frames, link = [], None
    return excs


def parse_node(lines):
    """Node stacks; a later 'Error: ...' block (Kit's print, or '[cause]:') is the cause of the first."""
    chain, cur = [], None
    for ln in lines:
        t = ln.strip().removeprefix("[cause]: ")
        m = NODE_ERR.match(t)
        if m:
            cur = {"cls": m.group(1), "msg": m.group(2).rstrip(" {"), "frames": [], "link": None, "depth": 0}
            chain.append(cur)
            continue
        a = NODE_AT.match(ln)
        if a and cur is not None:
            cur["frames"].insert(0, (a.group(2).removeprefix("file://"), int(a.group(3)), a.group(1) or "<anonymous>"))
    if not chain:
        return None
    head, causes = chain[0], chain[1:]
    out = []
    for cz in reversed(causes):
        out.append(cz)
    if causes:
        head["link"] = "cause"
    out.append(head)
    return out


def your_frame(frames):
    app = [f for f in frames if not LIB.search(f[0])]
    return app[-1] if app else None


def core_view(excs):
    """The design's decision table, applied to a parsed chain (outermost exception last)."""
    head = excs[-1]
    prev = excs[-2] if len(excs) > 1 else None
    wraps = bool(
        prev
        and head.get("link") == "cause"
        and prev["msg"]
        and prev["msg"] in head["msg"]
    )
    yf = your_frame(head["frames"]) or next(
        (your_frame(e["frames"]) for e in reversed(excs) if your_frame(e["frames"])),
        None,
    )
    nlib = sum(1 for f in head["frames"] if LIB.search(f[0]))
    title = f"{head['cls']}: {head['msg']}" if head["msg"] else head["cls"]
    extra = []
    if wraps:
        extra.append(f"wraps {prev['cls']} (same message)")
    elif prev:
        pf = your_frame(prev["frames"])
        word = "caused by" if head.get("link") == "cause" else "while handling"
        extra.append(
            f"{word} {prev['cls']}: {prev['msg']}"
            + (f" {G['dot']} {short(pf[0])}:{pf[1]}" if pf else "")
        )
    members = head.get("members", [])
    for m in members[:3]:
        mf = your_frame(m["frames"])
        extra.append(
            f"{G['branch']} {m['cls']}: {m['msg']}"
            + (f" {G['dot']} {short(mf[0])}:{mf[1]}" if mf else "")
        )
    if len(members) > 3:
        extra.append(f"{G['ell']} {len(members) - 3} more")
    return {"title": title, "yf": yf, "nlib": nlib, "extra": extra}


# ---------- the stream ----------
class Stream:
    def __init__(self):
        self.pending_lane = False
        self.trace, self.kind, self.header = [], None, None
        self.errors = {}  # route -> view of the error that a 5xx row will show
        self.seen = {}
        self.php_chain, self.php_route = [], None

    def out(self, s):
        sys.stdout.write(s + "\n")

    def tree(self, s, pad=16):
        """A tree line under a request row: wraps with a hanging indent, never to column 0."""
        body = plain(s)
        lead = len(body) - len(body.lstrip(" "))
        width = max(20, WIDTH - lead)
        if len(body) <= WIDTH:
            self.out(s)
            return
        parts = textwrap.wrap(body.lstrip(" "), width, break_on_hyphens=False)
        self.out(" " * lead + parts[0])
        for more in textwrap.wrap(" ".join(parts[1:]), WIDTH - pad - 2, break_on_hyphens=False):
            self.out(" " * (pad + 2) + more)

    def lane(self, cls, text):
        bar = {
            "out": c(DIM, G["out"]),
            "warn": c(ORG, G["warn"]),
            "err": c(RED, G["err"]),
        }[cls]
        body = plain(text)
        width = max(20, WIDTH - 2)
        chunks = textwrap.wrap(body, width, break_on_hyphens=False, drop_whitespace=False) or [""]
        for k, chunk in enumerate(chunks):
            shown = chunk if k or len(chunks) > 1 or plain(text) != text else text
            if k == 0 and len(chunks) == 1:
                shown = text
            self.out(f"{bar} {c(RED, shown) if cls == 'err' else shown}")
        self.pending_lane = True

    def row(self, ts, glyph, text):
        lead = c(DIM, G["join"]) if self.pending_lane else "  "
        self.pending_lane = False
        self.out(f"{lead}{c(DIM, ts[11:23])} {glyph} {text}")

    def flush(self, route):
        if not self.trace:
            return
        lines, kind = self.trace, self.kind
        self.trace, self.kind = [], None
        excs = parse_python(lines) if kind == "py" else parse_node(lines)
        if excs:
            self.errors[route] = core_view(excs)
            if self.header:  # the app logged it: one lane line, the trace is folded into the request's error
                self.lane(
                    "err", f"{esc(self.header)}  {c(DIM, G['arrow'] + ' trace below')}"
                )
        else:
            for ln in lines:
                self.lane("warn", esc(ln))
        self.header = None

    def app_output(self, ev):
        line, stream, route = ev.get("line", ""), ev.get("stream"), ev.get("route")
        line = SGR.sub("", line)  # the app's own colour codes are dropped; other controls stay escaped
        starts_trace = line.startswith(("Traceback (most recent call last)", "  + Exception Group Traceback", "Exception Group Traceback"))
        if self.header and not self.trace and not starts_trace:
            self.lane("err", esc(self.header))
            self.header = None
        if self.trace:
            cont = self.kind == "py" and (
                line.startswith((" ", "|", "+", "Traceback", "Exception Group", "> File"))
                or not line.strip()
                or "above exception" in line
                or PY_EXC.match(line.strip())
            )
            cont = cont or (self.kind == "node" and (NODE_AT.match(line) or not line.strip() or line.startswith(("Node.js", " ", "}")) or NODE_ERR.match(line.strip())))
            if cont:
                self.trace.append(line)
                return
            self.flush(route)
        if line.startswith(
            (
                "Traceback (most recent call last)",
                "  + Exception Group Traceback",
                "Exception Group Traceback",
            )
        ):
            self.trace, self.kind = [line], "py"
            return
        if stream == "stderr" and NODE_ERR.match(line.strip()):
            self.trace, self.kind = [line], "node"
            return
        if not line.strip():
            return
        php = PHP_ANY.search(line)
        if php and (line.startswith("PHP Fatal error:") or line.startswith("Next ")):
            exc = {"cls": php.group(1).split("\\")[-1], "msg": php.group(2), "frames": [(php.group(3), int(php.group(4)), "")], "link": None, "depth": 0}
            if line.startswith("Next ") and self.php_chain:
                exc["link"] = "cause"
            self.php_chain.append(exc)
            self.php_route = route
            return
        if line.startswith(("Stack trace:", "#", "  thrown in")) or (not line.strip() and self.php_chain):
            return
        if self.php_chain:
            self.close_php()
        mono = MONOLOG_EXC.findall(line)
        if mono and MONOLOG.match(line):
            chain = [{"cls": m[0].split("\\")[-1], "msg": m[1], "frames": [(m[2], int(m[3]), "")], "link": None, "depth": 0} for m in mono]
            head, causes = chain[0], chain[1:]
            if causes:
                head["link"] = "cause"
            pre = line.split(' {"exception"')[0]
            self.lane("err", esc(pre))
            self.lane_tree(core_view(list(reversed(causes)) + [head]))
            return
        cls, known, text, obj = classify(stream, line)
        if cls == "err" and obj is None and not line.startswith("PHP "):
            self.header = line
            return
        stack = (
            (obj or {}).get("err", {}).get("stack")
            if isinstance((obj or {}).get("err"), dict)
            else (obj or {}).get("stack")
        )
        self.lane(cls, esc(text) if obj is None else text)
        if stack:
            excs = parse_node(str(stack).splitlines())
            if excs:
                self.lane_tree(core_view(excs))

    def lane_tree(self, view):
        """A logged error that came through a pipe has no request: its tree stays in the lane."""
        bar = c(RED, G["err"])
        key = ("lane", view["title"], view["yf"])
        n = self.seen.get(key, 0) + 1
        self.seen[key] = n
        if n > 1:
            self.out(f"{bar} {c(RED, G['tree'])} {c(RED, view['title'])} {c(DIM, G['dot'] + ' same as before (' + str(n) + G['times'] + ')')}")
            self.pending_lane = True
            return
        self.out(f"{bar} {c(RED, G['tree'])} {c(B + RED, view['title'])}")
        if view["yf"]:
            f = view["yf"]
            self.out(f"{bar}    {c(DIM, 'at')} " + (f"{f[2]}  " if f[2] else "") + f"{c(B, short(f[0]))}:{f[1]}  {c(CYN, G['you'])}")
        for e in view["extra"]:
            self.out(f"{bar}    {c(DIM, e)}")
        self.pending_lane = True

    def close_php(self):
        if self.php_chain:
            self.errors[self.php_route] = core_view(self.php_chain)
            self.php_chain = []

    def request(self, ev):
        self.close_php()
        self.flush(ev.get("route"))
        if self.header:
            self.lane("err", esc(self.header))
            self.header = None
        st = ev["status"]
        glyph = (
            c(GRN, G["ok"])
            if st < 400
            else c(ORG, G["bad"])
            if st < 500
            else c(RED, G["bad"])
        )
        code = (
            c(GRN, str(st))
            if st < 400
            else c(ORG, str(st))
            if st < 500
            else c(B + RED, str(st))
        )
        view = self.errors.pop(ev.get("route"), None)
        dur = f"{ev['duration_ms']:.1f}ms"
        self.row(
            ev["ts"],
            glyph,
            f"{code} {c(B, ev['method'] + ' ' + esc(ev['path']))} {c(DIM, G['arrow'])} {ev.get('route') or '-'}  {c(DIM, dur)}",
        )
        if not view:
            return
        pad = " " * 15
        key = (ev.get("route"), view["title"], view["yf"])
        n = self.seen.get(key, 0) + 1
        self.seen[key] = n
        if n > 1:
            self.out(
                f"{pad}{c(RED, G['tree'])} {c(RED, view['title'])} {c(DIM, G['dot'] + ' same as before (' + str(n) + G['times'] + ')')}"
            )
            return
        self.tree(f"{pad}{c(RED, G['tree'])} {c(B + RED, view['title'])}")
        if view["yf"]:
            f = view["yf"]
            self.tree(f"{pad}   {c(DIM, 'at')} " + (f"{f[2]}  " if f[2] else "") + f"{c(B, short(f[0]))}:{f[1]}  {c(CYN, G['you'])}"
            )
        for e in view["extra"]:
            self.tree(f"{pad}   {c(DIM, e)}")
        if view["nlib"]:
            self.out(
                f"{pad}   {c(DIM, G['ell'] + ' ' + str(view['nlib']) + ' library frame' + ('s' if view['nlib'] > 1 else ''))}"
            )

    def exited(self, ev):
        self.flush(ev.get("route"))
        sig, status = ev.get("signal"), ev.get("status", 0)
        if sig in (9, 15) or (sig is None and status == 0):
            return
        what = f"signal {sig}" if sig else f"exit status {status}"
        self.row(
            ev["ts"],
            c(RED, G["bad"]),
            f"{c(B + RED, 'view ' + str(ev.get('route')) + ' stopped')} ({what}) {G['dot']} the next request starts it again",
        )

    def ready(self, ev):
        self.row(
            ev["ts"], c(GRN, G["ready"]), f"{c(B, 'ready')}  {ev.get('routes')} view(s)"
        )


def settle(events):
    """Simulate the design's ordering: in dev the adapters ship the app's output on the
    request's own channel, so it can never arrive after the request row. Today's binary
    sends it through a pipe, which can lose that race by a few ms; this replay moves such
    lines (same route, at most 15 ms after the row) before it. Prototype only."""
    out = []
    i = 0
    while i < len(events):
        ev = events[i]
        if ev.get("event") == "request":
            t = ev["ts"]
            j = i + 1
            late = []
            while j < len(events) and events[j].get("event") == "app.output" and events[j].get("route") == ev.get("route") and events[j]["ts"] <= bump(t, 15):
                late.append(events[j])
                j += 1
            out.extend(late)
            out.append(ev)
            i = j
            continue
        out.append(ev)
        i += 1
    return out


def bump(ts, ms):
    h, m, sec = ts[11:23].split(":")
    total = int(h) * 3600000 + int(m) * 60000 + round(float(sec) * 1000) + ms
    return f"{ts[:11]}{total // 3600000:02}:{total // 60000 % 60:02}:{total // 1000 % 60:02}.{total % 1000:03}{ts[23:]}"


def join_parts(events):
    """Long lines arrive as app.output parts (MAX_EVENT_BYTES); join them before classifying."""
    out, buf = [], {}
    for ev in events:
        if ev.get("event") == "app.output" and ev.get("parts", 1) > 1:
            key = (ev.get("route"), ev.get("stream"))
            buf.setdefault(key, []).append(ev.get("line", ""))
            if ev.get("part") == ev.get("parts"):
                ev = dict(ev, line="".join(buf.pop(key)), part=1, parts=1)
                out.append(ev)
            continue
        out.append(ev)
    return out


def main():
    st = Stream()
    events = []
    for raw in sys.stdin:
        try:
            events.append(json.loads(raw))
        except ValueError:
            continue
    events = join_parts(events)
    for ev in (settle(events) if "--raw-order" not in ARGS else events):
        name = ev.get("event")
        if name == "app.output":
            st.app_output(ev)
        elif name == "request" and ev.get("path") != "/ok":
            st.request(ev)
        elif name == "process.exited" and ev.get("route"):
            st.exited(ev)
        elif name == "ready":
            st.ready(ev)
    st.flush(None)


if __name__ == "__main__":
    main()
