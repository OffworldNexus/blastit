"""#667 lab: the Python chained/grouped exception decision table, applied to REAL exception
objects raised through real frameworks (Flask, Django, FastAPI/Starlette test clients).

For each case it prints what Python prints (the traceback text, abridged) and what the
decision function picks: the head line, 'your code' frame, the secondary line(s), and how
many frames are folded. The decision function is the one the design's Python adapter
applies before it sends the NOTE. Run with the lab venv's python.
"""

import os
import sys
import traceback

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = HERE  # the "project": app code lives here; site-packages is outside it
sys.path.insert(0, HERE)


# ---------------- the decision function (what the adapter does) ----------------
def is_app(filename):
    f = os.path.abspath(filename)
    return (
        f.startswith(ROOT + os.sep)
        and "site-packages" not in f
        and "dist-packages" not in f
    )


def frames_of(exc):
    return traceback.extract_tb(exc.__traceback__) if exc.__traceback__ else []


def your_frame(exc):
    app = [f for f in frames_of(exc) if is_app(f.filename)]
    return app[-1] if app else None


def link_of(exc):
    if exc.__cause__ is not None:
        return "cause", exc.__cause__
    if exc.__context__ is not None and not exc.__suppress_context__:
        return "context", exc.__context__
    return None, None


def where(f):
    return f"{os.path.relpath(f.filename, ROOT)}:{f.lineno} in {f.name}" if f else "-"


def title(exc):
    return f"{type(exc).__qualname__}: {exc}" if str(exc) else type(exc).__qualname__


def decide(exc):
    """head, your-code frame, secondary lines, folded count (design §'Python chains')."""
    out = {"head": title(exc), "your_code": None, "secondary": [], "folded": 0}
    yf = your_frame(exc)
    kind, prev = link_of(exc)
    # wrapper rule: an explicit cause with the same message is a wrapper (Django's DB errors)
    # a wrapper only when the message is the SAME and the cause is a database driver's error
    # (Django's DatabaseErrorWrapper); anything else keeps its 'caused by' line
    drivers = ("sqlite3", "psycopg", "psycopg2", "MySQLdb", "pymysql", "cx_Oracle", "oracledb")
    wraps = kind == "cause" and str(prev) == str(exc) and type(prev).__module__.split(".")[0] in drivers
    if wraps:
        out["head"] += f"   (wraps {type(prev).__module__}.{type(prev).__qualname__})"
    if yf is None:
        # raised inside a library: the innermost app frame anywhere down the chain
        e = prev
        while e is not None and yf is None:
            yf = your_frame(e)
            e = link_of(e)[1]
    out["your_code"] = where(yf)
    if prev is not None and not wraps:
        word = "caused by" if kind == "cause" else "while handling"
        out["secondary"].append(f"{word} {title(prev)} at {where(your_frame(prev))}")
    if isinstance(exc, BaseExceptionGroup):
        flat = []

        def walk(g, path):
            for i, m in enumerate(g.exceptions):
                if isinstance(m, BaseExceptionGroup):
                    walk(m, path + [i])
                else:
                    flat.append((path + [i], m))

        walk(exc, [])
        for p, m in flat[:3]:
            out["secondary"].append(
                f"[{'.'.join(map(str, p))}] {title(m)} at {where(your_frame(m))}"
            )
        if len(flat) > 3:
            out["secondary"].append(f"... {len(flat) - 3} more")
    out["folded"] = sum(1 for f in frames_of(exc) if not is_app(f.filename))
    return out


# ---------------- the cases ----------------
def run_flask():
    from flask import Flask

    import shop_flask  # noqa: F401  (registers routes on shop_flask.app)

    app = shop_flask.app
    app.config["PROPAGATE_EXCEPTIONS"] = True
    client = app.test_client()
    for path in (
        "/explicit-cause",
        "/implicit-context",
        "/from-none",
        "/group",
        "/library-raise",
        "/config-cause",
    ):
        try:
            client.get(path)
        except BaseException as exc:  # noqa: BLE001
            yield f"Flask {path}", exc
    # user middleware that logs and re-raises
    mw_app = shop_flask.LoggingMiddleware(app.wsgi_app)
    environ = {
        "REQUEST_METHOD": "GET",
        "PATH_INFO": "/explicit-cause",
        "SERVER_NAME": "x",
        "SERVER_PORT": "80",
        "wsgi.url_scheme": "http",
        "wsgi.input": None,
        "wsgi.errors": sys.stderr,
    }
    try:
        mw_app(environ, lambda *a: None)
    except BaseException as exc:  # noqa: BLE001
        yield "Flask + user middleware re-raise", exc


def run_django():
    os.environ.setdefault("DJANGO_SETTINGS_MODULE", "shop_django.settings")
    import django

    django.setup()
    from django.test import Client

    client = Client(raise_request_exception=True)
    for path in ("/orders", "/template"):
        try:
            client.get(path)
        except BaseException as exc:  # noqa: BLE001
            yield f"Django {path}", exc


def run_fastapi():
    from fastapi.testclient import TestClient

    import shop_fastapi

    client = TestClient(shop_fastapi.app, raise_server_exceptions=True)
    try:
        client.get("/checkout")
    except BaseException as exc:  # noqa: BLE001
        yield "FastAPI (Starlette ServerErrorMiddleware re-raise)", exc


def main():
    for runner in (run_flask, run_django, run_fastapi):
        for name, exc in runner():
            text = "".join(traceback.format_exception(exc))
            lines = text.rstrip().splitlines()
            print("=" * 100)
            print(f"CASE  {name}")
            print(
                f"--- what Python prints ({len(lines)} lines; first 3 and last 3) ---"
            )
            for ln in lines[:3] + ["   ..."] + lines[-3:]:
                print("   " + ln.replace(ROOT, "<project>")[:150])
            d = decide(exc)
            print("--- decision ---")
            print(f"   head       {d['head']}")
            print(f"   your code  {d['your_code']}")
            for s in d["secondary"]:
                print(f"   secondary  {s.replace(ROOT, '<project>')}")
            print(f"   folded     {d['folded']} library frame(s)")


if __name__ == "__main__":
    main()
