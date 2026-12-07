"""#667 throwaway stand-in for the dev log stream renderer (not Blastit code). v3.

    logview.py [--width N] [--ascii] [--root DIR] < events.jsonl

Input: the real binary's JSON event stream (BLASTIT_LOG_FORMAT=json blastit dev).
Output: the proposed dev log stream, in ARRIVAL ORDER only (no reordering of any kind):
  - app output in a left lane, one class glyph per line (grey │ out/info, orange ┃
    stderr/warning, red ▌ error); a lane block joins the next event row with ┗▶
    (chronology only: "printed before this row");
  - Blastit's own lines (`blastit view: ...`) are event rows, never lane lines;
  - a request's error hangs under its row as a ╰─ tree.

One simulation, labelled in the casts' names and the README:
  - a traceback the app printed and a 5xx row that follows on the same route are joined:
    this SIMULATES the adapter's request-tagged NOTE (Blastit itself never joins by route);
Single-line structured payloads (pino `err.stack`, Monolog `{"exception": ...}`) become a
lane tree in place. Multi-line text tracebacks that only a pipe carries stay plain lines.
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
ROOT = os.path.realpath(ARGS[ARGS.index("--root") + 1]) if "--root" in ARGS else ""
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
U = dict(
    out="│",
    warn="┃",
    err="▌",
    join="┗▶",
    tree="╰─",
    ok="✓",
    bad="✗",
    arrow="→",
    dot="·",
    ell="…",
    ready="●",
    you="← your code",
    branch="├",
    times="×",
    info="·",
)
A = dict(
    out="|",
    warn="!",
    err="#",
    join="`>",
    tree="`-",
    ok="ok",
    bad="!!",
    arrow="->",
    dot="-",
    ell="...",
    ready="*",
    you="<- your code",
    branch="|",
    times="x",
    info="-",
)
G = A if ASCII else U
LIB = re.compile(
    r"site-packages|dist-packages|node_modules|/usr/lib/python|<frozen|node:|/vendor/|/proc/self/fd/"
)
SGR = re.compile(r"\x1b\[[0-9;]*m")


def c(code, text):
    return f"{code}{text}{R}" if COLOR else text


def plain(s):
    return SGR.sub("", s)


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


# ---------------- classification ----------------
LEVEL_FORMATS = [
    re.compile(r"^(DEBUG|INFO|WARNING|ERROR|CRITICAL):[\w.]+:"),  # Python default
    re.compile(r"^\[[^\]]+\] (DEBUG|INFO|WARNING|ERROR|CRITICAL) in [\w.]+: "),  # Flask
    re.compile(
        r"^(DEBUG|INFO|WARNING|ERROR|CRITICAL)(?::\s|\s[\w.]+: )"
    ),  # uvicorn, 'LEVEL name:'
    re.compile(r"^\d{4}-\d\d-\d\d [\d:.]+(?: [+-]\d\d:\d\d)? \| (\w+)\s*\| "),  # loguru
    re.compile(r"^\d{4}-\d\d-\d\d[T ][\d:.]+Z? \[(\w+)\s*\] "),  # structlog console
    re.compile(
        r"^\[[^\]]+\] [\w.-]+\.(DEBUG|INFO|NOTICE|WARNING|ERROR|CRITICAL|ALERT|EMERGENCY): "
    ),  # Monolog
]
ACCESS = re.compile(r"^\d{3} (GET|POST|PUT|PATCH|DELETE|HEAD|OPTIONS) /")
PHPLVL = re.compile(r"^PHP (Fatal error|Parse error|Warning|Notice|Deprecated):\s+")
PHPMAP = {
    "Fatal error": "error",
    "Parse error": "error",
    "Warning": "warn",
    "Notice": "info",
    "Deprecated": "warn",
}
PINO = {10: "trace", 20: "debug", 30: "info", 40: "warn", 50: "error", 60: "fatal"}


def level_class(level):
    level = level.lower()
    if level in ("trace", "debug", "info", "notice", "success"):
        return "out"
    if level in ("warn", "warning", "deprecated"):
        return "warn"
    return "err"


def classify(stream, line):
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
            return (
                level_class(lv),
                f"{lv.upper():<5} {msg}" + (c(DIM, "  " + rest) if rest else ""),
                obj,
            )
    for rx in LEVEL_FORMATS:
        m = rx.match(line)
        if m:
            return level_class(m.group(1)), line, None
    if ACCESS.match(line):
        return "out", line, None
    m = PHPLVL.match(line)
    if m:
        line = re.sub(
            r" in (/\S+) on line (\d+)$",
            lambda x: f" {G['dot']} {short(x.group(1))}:{x.group(2)}",
            line,
        )
        return level_class(PHPMAP[m.group(1)]), line, None
    return ("out" if stream == "stdout" else "warn"), line, None


# ---------------- traces (parsed only to SIMULATE the adapter's NOTE) ----------------
PY_FRAME = re.compile(r'File "([^"]+)", line (\d+), in (.+)$')
PY_EXC = re.compile(r"^([A-Za-z_][\w.]*)(?:: (.*))?$")
NODE_AT = re.compile(r"^\s+at (?:(.+?) \()?((?:file://)?[^()\s]+?):(\d+):(\d+)\)?$")
NODE_ERR = re.compile(r"^((?:[A-Z]\w*)?(?:Error|Exception))(?: \[\w+\])?: (.*)$")
PHP_ANY = re.compile(r"(?:Uncaught|Next) ([\w\\]+): (.*) in (/\S+?)(?::(\d+))?$")
MONOLOG_EXC = re.compile(r"\(([\w\\]+)\(code: \d+\): (.*?) at (/[^:]+):(\d+)\)")


def parse_python(lines):
    excs, frames, link = [], [], None
    for ln in lines:
        m = re.match(r"^((?:\s*[|+])+)(.*)$", ln)
        depth = (m.group(1).count("|") + m.group(1).count("+")) if m else 0
        body = m.group(2) if m else ln
        b = body.strip().removeprefix("> ")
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
        f = PY_FRAME.search(b)
        if f and b.startswith("File "):
            frames.append((f.group(1), int(f.group(2)), f.group(3).strip()))
            continue
        if body.startswith("    "):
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
    chain, cur = [], None
    for ln in lines:
        t = ln.strip().removeprefix("[cause]: ")
        m = NODE_ERR.match(t)
        if m:
            cur = {
                "cls": m.group(1),
                "msg": m.group(2).rstrip(" {"),
                "frames": [],
                "link": None,
                "depth": 0,
            }
            chain.append(cur)
            continue
        a = NODE_AT.match(ln)
        if a and cur is not None:
            cur["frames"].insert(
                0,
                (
                    a.group(2).removeprefix("file://"),
                    int(a.group(3)),
                    a.group(1) or "<anonymous>",
                ),
            )
    if not chain:
        return None
    head, causes = chain[0], chain[1:]
    if causes:
        head["link"] = "cause"
    return list(reversed(causes)) + [head]


def your_frame(frames):
    app = [f for f in frames if not LIB.search(f[0])]
    return app[-1] if app else None


def core_view(excs):
    head = excs[-1]
    prev = excs[-2] if len(excs) > 1 else None
    drivers = ("sqlite3.", "psycopg", "psycopg2.", "MySQLdb.", "pymysql.")
    wraps = bool(prev and head.get("link") == "cause" and prev["msg"] == head["msg"] and prev["cls"].startswith(drivers))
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
    for m in head.get("members", [])[:3]:
        mf = your_frame(m["frames"])
        extra.append(
            f"{G['branch']} {m['cls']}: {m['msg']}"
            + (f" {G['dot']} {short(mf[0])}:{mf[1]}" if mf else "")
        )
    if len(head.get("members", [])) > 3:
        extra.append(f"{G['ell']} {len(head['members']) - 3} more")
    inside = None
    if not yf and head["frames"]:
        inside = (
            head["frames"][-1][0]
            if head["frames"][-1][0].startswith("node:")
            else short(head["frames"][-1][0])
        )
    return {"title": title, "yf": yf, "nlib": nlib, "extra": extra, "inside": inside}


# ---------------- the stream ----------------
HOOKED_HEADERS = (
    LEVEL_FORMATS[0],
    LEVEL_FORMATS[1],
    LEVEL_FORMATS[2],
    LEVEL_FORMATS[3],
)  # stdlib logging, Flask, 'LEVEL name:', loguru (sink)
RANK = {"out": 0, "warn": 1, "err": 2}


class Stream:
    """v4. A simulated NOTE (tree under a row) is made only where the design has a hook:
    an uncaught exception, a stdlib-logging record, loguru's sink, PHP's error callback,
    Node's console.error / catch. structlog's own printer has no hook: its traceback stays
    plain lane lines. A pending simulated NOTE is used only by the very next row of its
    route, and only if that row is a 5xx; otherwise it is discarded (never re-attached)."""

    def __init__(self):
        self.pending_lane = False
        self.trace, self.kind, self.header = [], None, None
        self.errors = {}
        self.seen = {}
        self.php_chain, self.php_route = [], None
        self.block, self.last_block, self.block_repeat = [], None, 0
        self.hidden = 0

    def out(self, s):
        sys.stdout.write(s + "\n")

    def wrap(self, first_prefix, cont_prefix, text, width):
        body = plain(text)
        if len(body) <= width:
            self.out(first_prefix + text)
            return
        parts = textwrap.wrap(body, width, break_on_hyphens=False) or [""]
        self.out(first_prefix + parts[0])
        for p in parts[1:]:
            self.out(cont_prefix + p)

    def bar(self, cls):
        if "--tag" in ARGS:
            return {
                "out": c(DIM, "out"),
                "warn": c(ORG, "err"),
                "err": c(B + RED, "ERR"),
            }[cls]
        if "--one-glyph" in ARGS:
            return {"out": c(DIM, "┃"), "warn": c(ORG, "┃"), "err": c(RED, "┃")}[cls]
        return {
            "out": c(DIM, G["out"]),
            "warn": c(ORG, G["warn"]),
            "err": c(RED, G["err"]),
        }[cls]

    def lane(self, cls, text):
        if "--quiet-stdout" in ARGS and cls == "out":  # owner option 5B
            self.hidden += 1
            return
        self.block.append((cls, text))
        self.pending_lane = True

    def flush_block(self):
        if self.hidden and "--quiet-stdout" in ARGS:
            self.block.append(
                (
                    "out",
                    c(
                        DIM,
                        f"{self.hidden} output line{'s' if self.hidden > 1 else ''} hidden (-v shows them)",
                    ),
                )
            )
            self.hidden = 0
            self.pending_lane = True
        if not self.block:
            return
        sig = [(k, plain(t)) for k, t in self.block]
        if sig == self.last_block:
            self.block_repeat += 1
            top = max((k for k, _ in self.block), key=RANK.get)
            first = next(t for k, t in self.block if k == top)  # the strongest line stays visible
            note = c(DIM, G["dot"] + " same lines as before (" + str(self.block_repeat + 1) + G["times"] + ")")
            shown = c(RED, first) if top == "err" else first
            self.wrap(f"{self.bar(top)} ", f"{self.bar(top)} ", f"{shown} {note}", WIDTH - 2)
        else:
            self.block_repeat = 0
            i = 0
            while i < len(self.block):  # identical consecutive single lines collapse
                cls, text = self.block[i]
                j = i
                while j + 1 < len(self.block) and plain(self.block[j + 1][1]) == plain(
                    text
                ):
                    j += 1
                shown = c(RED, text) if cls == "err" else text
                if j > i:
                    shown += c(DIM, f"  ({j - i + 1}{G['times']})")
                self.wrap(f"{self.bar(cls)} ", f"{self.bar(cls)} ", shown, WIDTH - 2)
                i = j + 1
        self.last_block = sig
        self.block = []

    def row(self, ts, glyph, text, wrap=False):
        self.flush_block()
        lead = c(DIM, G["join"]) + " " if self.pending_lane else "   "
        self.pending_lane = False
        first = f"{lead}{c(DIM, ts[11:19])} {glyph} "
        if wrap:
            self.wrap(first, " " * 14, text, WIDTH - 14)
        else:
            self.out(first + text)

    def tree(self, view, route, under_row=True):
        if under_row:
            pad, head_glyph, cont = " " * 12, c(RED, G["tree"]) + " ", " " * 15
        else:
            bar = c(RED, G["err"])
            pad, head_glyph, cont = f"{bar}   ", "", f"{bar}   "
        key = (route, under_row, view["title"], view["yf"])
        n = self.seen.get(key, 0) + 1
        self.seen[key] = n
        width = WIDTH - len(plain(cont))
        if n > 1:
            self.wrap(
                pad + head_glyph,
                cont,
                f"{c(RED, view['title'])} {c(DIM, G['dot'] + ' same as before (' + str(n) + G['times'] + ')')}",
                width,
            )
            return
        self.wrap(pad + head_glyph, cont, c(B + RED, view["title"]), width)
        f = view["yf"]
        if f:
            fn = f"{f[2]}  " if f[2] else ""
            self.wrap(
                cont,
                cont + "  ",
                f"{c(DIM, 'at')} {fn}{c(B, short(f[0]))}:{f[1]}  {c(CYN, G['you'])}",
                width,
            )
        elif view.get("inside"):
            self.wrap(
                cont,
                cont + "  ",
                c(DIM, f"at (none in your code, inside {view['inside']})"),
                width,
            )
        for e in view["extra"]:
            self.wrap(cont, cont + "  ", c(DIM, e), width)
        if view["nlib"] and under_row:
            self.out(
                cont
                + c(
                    DIM,
                    f"{G['ell']} {view['nlib']} library frame"
                    + ("s" if view["nlib"] > 1 else ""),
                )
            )

    def flush_trace(self, route):
        if not self.trace:
            return
        lines, kind, header = self.trace, self.kind, self.header
        self.trace, self.kind, self.header = [], None, None
        hooked = header is None or any(rx.match(header) for rx in HOOKED_HEADERS)
        excs = (
            (parse_python(lines) if kind == "py" else parse_node(lines))
            if hooked
            else None
        )
        if header:
            self.lane("err", esc(header))
        record_cls = "err" if header else None  # one write call = one record = one class
        if excs:
            self.errors[route] = core_view(excs)  # SIMULATED adapter NOTE
        else:
            for ln in lines:
                if ln.strip():
                    self.lane(record_cls or ("out" if kind == "py-out" else "warn"), esc(ln))

    def close_php(self):
        if self.php_chain:
            self.errors[self.php_route] = core_view(self.php_chain)
            self.php_chain = []

    def app_output(self, ev):
        line, stream, route = (
            SGR.sub("", ev.get("line", "")),
            ev.get("stream"),
            ev.get("route"),
        )
        if line.startswith("blastit view: "):
            msg = line.removeprefix("blastit view: ")
            m = re.match(r"stream \d+ failed: (\w+)$", msg)
            if m:
                self.errors[route] = {
                    "title": m.group(1) + " (no message: the view sends none today)",
                    "yf": None,
                    "nlib": 0,
                    "extra": [],
                    "inside": None,
                }
                return
            self.flush_trace(route)
            self.row(
                ev["ts"], c(DIM, G["info"]), c(DIM, f"view {route}: {msg}"), wrap=True
            )
            return
        if line.lstrip().startswith("vite ") and "starting" in line:
            self.row(
                ev["ts"],
                c(DIM, G["info"]),
                c(DIM, f"view {route}: vite starting"),
                wrap=True,
            )
            return
        starts = line.startswith(
            (
                "Traceback (most recent call last)",
                "  + Exception Group Traceback",
                "Exception Group Traceback",
            )
        )
        if self.header and not self.trace and not starts:
            self.lane("err", esc(self.header))
            self.header = None
        if self.trace:
            cont = self.kind == "py" and (
                line.startswith(
                    (" ", "|", "+", "Traceback", "Exception Group", "> File")
                )
                or not line.strip()
                or "above exception" in line
                or PY_EXC.match(line.strip())
            )
            cont = cont or (
                self.kind == "node"
                and (
                    NODE_AT.match(line)
                    or not line.strip()
                    or line.startswith(("Node.js", " ", "}"))
                    or NODE_ERR.match(line.strip())
                )
            )
            if cont:
                self.trace.append(line)
                return
            self.flush_trace(route)
        if starts:
            self.trace, self.kind = [line], "py"
            return
        if stream == "stderr" and NODE_ERR.match(line.strip()):
            self.trace, self.kind = [line], "node"
            return
        if not line.strip():
            return
        php = PHP_ANY.search(line)
        if php and line.startswith(("PHP Fatal error:", "Next ")):
            exc = {
                "cls": php.group(1).split("\\")[-1],
                "msg": php.group(2),
                "frames": [(php.group(3), int(php.group(4) or 0), "")],
                "link": None,
                "depth": 0,
            }
            if line.startswith("Next ") and self.php_chain:
                exc["link"] = "cause"
            self.php_chain.append(exc)
            self.php_route = route
            return
        if line.startswith(("Stack trace:", "#", "  thrown in")) or (
            not line.strip() and self.php_chain
        ):
            return
        self.close_php()
        mono = MONOLOG_EXC.findall(line)
        if mono and LEVEL_FORMATS[5].match(line):
            chain = [
                {
                    "cls": m[0].split("\\")[-1],
                    "msg": m[1],
                    "frames": [(m[2], int(m[3]), "")],
                    "link": None,
                    "depth": 0,
                }
                for m in mono
            ]
            head, causes = chain[0], chain[1:]
            if causes:
                head["link"] = "cause"
            self.lane("err", esc(line.split(' {"exception"')[0]))
            self.flush_block()
            self.tree(
                core_view(list(reversed(causes)) + [head]), route, under_row=False
            )
            return
        cls, text, obj = classify(stream, line)
        if ev.get("log_level"):  # the adapter's structured level (design rule 2)
            cls = level_class(ev["log_level"])
        if cls == "err" and obj is None and not line.startswith("PHP "):
            self.header = line
            return
        self.lane(cls, esc(text) if obj is None else text)
        stack = None
        if obj:
            err = obj.get("err")
            stack = err.get("stack") if isinstance(err, dict) else obj.get("stack")
        if stack:
            excs = parse_node(str(stack).splitlines())
            if excs:
                self.flush_block()
                self.tree(core_view(excs), route, under_row=False)

    def request(self, ev):
        self.flush_trace(ev.get("route"))
        self.close_php()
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
        view = self.errors.pop(
            ev.get("route"), None
        )  # used by THIS row only, or discarded
        self.row(
            ev["ts"],
            glyph,
            f"{code} {c(B, ev['method'] + ' ' + esc(ev['path']))} {c(DIM, G['arrow'])} {ev.get('route') or '-'}  {c(DIM, '%.1fms' % ev['duration_ms'])}",
        )
        if view and st >= 500:
            self.tree(view, ev["method"] + " " + ev["path"])  # repeats counted per request path

    def exited(self, ev):
        self.flush_trace(ev.get("route"))
        sig, status = ev.get("signal"), ev.get("status", 0)
        if sig in (9, 15) or (sig is None and status == 0):
            return
        what = f"signal {sig}" if sig else f"exit {status}"
        self.row(
            ev["ts"],
            c(RED, G["bad"]),
            f"{c(B + RED, 'view ' + str(ev.get('route')) + ' stopped')} ({what}) {G['dot']} restarts on next request",
        )

    def ready(self, ev):
        self.row(
            ev["ts"], c(GRN, G["ready"]), f"{c(B, 'ready')}  {ev.get('routes')} view(s)"
        )
def join_parts(events):
    out, buf = [], {}
    for ev in events:
        if ev.get("event") == "app.output" and ev.get("parts", 1) > 1:
            key = (ev.get("route"), ev.get("stream"))
            buf.setdefault(key, []).append(ev.get("line", ""))
            if ev.get("part") == ev.get("parts"):
                out.append(
                    dict(ev, line="".join(buf.pop(key))[:65536], part=1, parts=1)
                )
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
    for ev in events:
        name = ev.get("event")
        if name == "app.output":
            st.app_output(ev)
        elif name == "request" and ev.get("path") != "/ok":
            st.request(ev)
        elif name == "process.exited" and ev.get("route"):
            st.exited(ev)
        elif name == "ready":
            st.ready(ev)
    st.flush_trace(None)
    st.close_php()
    st.flush_block()


if __name__ == "__main__":
    main()
