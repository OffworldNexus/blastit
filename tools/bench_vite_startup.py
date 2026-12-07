#!/usr/bin/env -S uv run --no-project --script
# /// script
# requires-python = ">=3.12"
# dependencies = []
# ///
"""Time to the first answer of `GET /`: `blastit dev` against plain `vite dev` (#554).

    uv run --no-project tools/bench_vite_startup.py --blastit target/release/blastit \
        [--runs 10] [--burners 0,16] [--apps sveltekit-scaffold,vite-vanilla] [--cache cold,warm]

Each fixture is copied from `e2e/apps/node`, installed with `npm ci`, and then started
`--runs` times by each mode, alternating modes so drift hits both. A run is the time from
spawning the process to the first HTTP 200 on `GET /` (and the time to the first TCP
connect, which shows how long the front door alone took). `cold` removes Vite's caches
before every run, `warm` keeps them. `--burners` is a list of `yes` burner counts; the
script starts and stops them itself, so run it on the load rig, never on a workstation.
Results go to `--out` as `bench.jsonl` plus `summary.txt`, with the log of every run.
"""

from __future__ import annotations

import argparse
import json
import os
import shutil
import signal
import socket
import statistics
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
FIXTURES = ROOT / "e2e" / "apps" / "node"
VITE_BLASTFILE = 'view site "/*" {\n    body raw unvalidated\n}\n'
SCAFFOLD_BLASTFILE = 'view site "/*" {\n}\n'
HOST = "127.0.0.1"
DEADLINE = 300.0
VITE_PORT = 5173
BLASTIT_PORT = 8080


def blastfile_for(app: str) -> str:
    return SCAFFOLD_BLASTFILE if app == "sveltekit-scaffold" else VITE_BLASTFILE


def prepare(app: str, work: Path) -> Path:
    project = work / app
    if not project.exists():
        shutil.copytree(FIXTURES / app, project)
        subprocess.run(
            ["npm", "ci", "--no-audit", "--no-fund"],
            cwd=project,
            check=True,
            timeout=900,
        )
    blastfile = project / "Blastfile"
    blastfile.write_text(blastfile_for(app))
    blastfile.chmod(0o644)
    return project


def clear_caches(project: Path) -> None:
    for relative in ("node_modules/.vite", ".svelte-kit"):
        shutil.rmtree(project / relative, ignore_errors=True)


def get_status(port: int) -> int | None:
    """The status of `GET /`, or None when nothing answered."""
    try:
        with socket.create_connection((HOST, port), timeout=2) as conn:
            conn.settimeout(DEADLINE)
            conn.sendall(
                f"GET / HTTP/1.1\r\nHost: {HOST}:{port}\r\nConnection: close\r\n\r\n".encode()
            )
            head = conn.recv(64)
    except OSError:
        return None
    parts = head.split(b" ", 2)
    return int(parts[1]) if len(parts) > 1 and parts[1].isdigit() else None


def can_connect(port: int) -> bool:
    try:
        socket.create_connection((HOST, port), timeout=0.2).close()
    except OSError:
        return False
    return True


def stop(proc: subprocess.Popen[bytes], port: int) -> None:
    try:
        os.killpg(proc.pid, signal.SIGKILL)
    except ProcessLookupError:
        pass
    proc.wait()
    end = time.monotonic() + 30
    while can_connect(port) and time.monotonic() < end:
        time.sleep(0.1)


def run_once(
    mode: str, project: Path, blastit: Path, log: Path
) -> dict[str, float | int | None]:
    if mode == "vite":
        port = VITE_PORT
        argv = [
            str(project / "node_modules" / ".bin" / "vite"), "dev",
            "--host", HOST, "--port", str(port), "--strictPort",
        ]  # fmt: skip
    else:
        port = BLASTIT_PORT
        argv = [str(blastit), "dev", "--port", str(port)]
    env = {k: v for k, v in os.environ.items() if k != "NO_COLOR"}
    env["CI"] = "1"
    with log.open("wb") as out:
        started = time.monotonic()
        proc = subprocess.Popen(
            argv, cwd=project, env=env, stdin=subprocess.DEVNULL,
            stdout=out, stderr=out, start_new_session=True,
        )  # fmt: skip
        connect = answer = None
        status = None
        try:
            while time.monotonic() - started < DEADLINE:
                if proc.poll() is not None:
                    break
                if connect is None and can_connect(port):
                    connect = time.monotonic() - started
                if connect is not None:
                    status = get_status(port)
                    if status == 200:
                        answer = time.monotonic() - started
                        break
                    if status is not None and status < 500:
                        break
                time.sleep(0.02)
        finally:
            stop(proc, port)
    if answer is None:
        print(
            f"--- no 200 from {mode} ({log.name}); its log:\n{log.read_text(errors='replace')[-3000:]}---",
            flush=True,
        )
    return {"connect_s": connect, "answer_s": answer, "status": status}


def summarize(rows: list[dict]) -> str:
    cells: dict[tuple, list[float]] = {}
    for row in rows:
        if row["answer_s"] is not None:
            key = (row["app"], row["cache"], row["burners"], row["mode"])
            cells.setdefault(key, []).append(row["answer_s"])
    lines = [
        f"{'app':20} {'cache':5} {'burn':>4} {'mode':8} {'n':>3} {'median':>8} {'min':>8} {'max':>8} {'stdev':>7}"
    ]
    for (app, cache, burners, mode), values in sorted(cells.items()):
        spread = statistics.stdev(values) if len(values) > 1 else 0.0
        lines.append(
            f"{app:20} {cache:5} {burners:>4} {mode:8} {len(values):>3} "
            f"{statistics.median(values):8.2f} {min(values):8.2f} {max(values):8.2f} {spread:7.2f}"
        )
    failed = [r for r in rows if r["answer_s"] is None]
    lines.append(f"runs without a 200: {len(failed)}")
    return "\n".join(lines)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--blastit", type=Path, required=True)
    parser.add_argument("--runs", type=int, default=10)
    parser.add_argument("--burners", default="0,16")
    parser.add_argument("--apps", default="sveltekit-scaffold,vite-vanilla")
    parser.add_argument("--cache", default="cold")
    parser.add_argument(
        "--strict", action="store_true", help="exit 1 when any run got no 200"
    )
    parser.add_argument("--work", type=Path, default=Path("/tmp/bench-vite"))
    parser.add_argument(
        "--out", type=Path, default=ROOT / "target" / "load-rig-results"
    )
    args = parser.parse_args()
    blastit = args.blastit.resolve()
    args.out.mkdir(parents=True, exist_ok=True)
    args.work.mkdir(parents=True, exist_ok=True)
    apps = args.apps.split(",")
    projects = {app: prepare(app, args.work) for app in apps}
    rows: list[dict] = []
    jsonl = (args.out / "bench.jsonl").open("a")
    for burners in (int(n) for n in args.burners.split(",")):
        procs = [
            subprocess.Popen(["yes"], stdout=subprocess.DEVNULL, start_new_session=True)
            for _ in range(burners)
        ]
        try:
            for app in apps:
                for cache in args.cache.split(","):
                    for index in range(args.runs):
                        for mode in ("vite", "blastit"):
                            if cache == "cold":
                                clear_caches(projects[app])
                            log = (
                                args.out
                                / f"{app}-{cache}-b{burners}-{mode}-{index}.log"
                            )
                            row = {
                                "app": app,
                                "cache": cache,
                                "burners": burners,
                                "mode": mode,
                                "run": index,
                            }
                            row |= run_once(mode, projects[app], blastit, log)
                            row["loadavg"] = os.getloadavg()[0]
                            rows.append(row)
                            jsonl.write(json.dumps(row) + "\n")
                            jsonl.flush()
                            print(json.dumps(row), flush=True)
        finally:
            for proc in procs:
                proc.kill()
                proc.wait()
    summary = summarize(rows)
    (args.out / "summary.txt").write_text(summary + "\n")
    print(summary)
    return 1 if args.strict and any(row["answer_s"] is None for row in rows) else 0


if __name__ == "__main__":
    sys.exit(main())
