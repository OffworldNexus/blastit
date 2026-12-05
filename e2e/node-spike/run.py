# /// script
# requires-python = ">=3.12"
# dependencies = []
# ///
"""SPIKE (ADR-0018 S0), not shipped: the Node view evidence harness.

Default (about 30 s, builds cached): builds the napi shim (the `node` feature) and the
supervisor driver (the `spike` feature), loads the shim under Node 22, 24 and
26, runs the pass-1 fixtures (SvelteKit under adapter-node, Hono, the `ws`
echo), Vite dev with a real hot-file edit and an HMR `update` to a real `ws`
client (Svelte component included), and the docs' handler recipes (React
Router, Hono with @hono/node-server).

Opt-in (each one is heavy or needs PostgreSQL in a container):
  --census       strace census of the view's process tree, four scenarios
  --propagation  which async primitives keep a stream's flow, real `pg`
  --unowned      U/K for a quiet view (with and without Vite) and a busy one
  --bench        hook ON/OFF/ALS overhead on HTTP echo, GET hello and ws echo
                 (ADR-0018 point 7's 15 % target), interleaved repetitions
  --coalesce     pass 4 experiment (not the point 7 answer): coalesced clock
                 reads, the two-flow attribution test, books closure
  --bench-summary  recomputes the summaries and checks from the saved files

Pass criteria are printed one per line; the exit status is 1 when any fails.

Run: uv run --no-project e2e/node-spike/run.py [--census] [--propagation]
     [--unowned] [--bench] [--bench-nodes 22,24] [--bench-quick]
"""

from __future__ import annotations

import argparse
import json
import os
import re
import secrets
import shutil
import statistics
import subprocess
import sys
import time
from collections import Counter, defaultdict
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
OUT = HERE / "out"
FIXTURES = HERE / "fixtures"
BOOTSTRAP = HERE / "bootstrap" / "view.mjs"
CLIENT = HERE / "client" / "hmr-client.mjs"
NODE_ROOT = Path.home() / ".nvm" / "versions" / "node"
NODE_MAJORS = (22, 24, 26)
MARKER_PREFIX = "SPIKE-PW-"
HELLO = {"sveltekit": "hello from sveltekit", "hono": "hello from hono"}
HOT = "src/lib/Hot.svelte"
# The supervisor's own environment: no credential, no NODE_*.
# A canary in the supervisor's own environment (never the view's: the driver builds the
# view's environment from a fixed list). check_env asserts it is absent from the view's
# process.env and /proc/self/environ. Random per run.
CANARY_NAME = "SPIKE_CANARY"
CANARY = "SPIKE-CANARY-" + secrets.token_hex(8)
SUPERVISOR_ENV = {"PATH": "/usr/bin:/bin", CANARY_NAME: CANARY}
ENTRIES = {
    "attribution": FIXTURES / "attribution" / "server.mjs",
    "sveltekit": FIXTURES / "sveltekit" / "build" / "handler.js",
    "hono": FIXTURES / "hono" / "server.mjs",
    "ws": FIXTURES / "ws" / "server.mjs",
    "react-router": FIXTURES / "react-router" / "server" / "handler.mjs",
    "hono-node": FIXTURES / "hono" / "server-node.mjs",
    "propagation": FIXTURES / "propagation" / "server.mjs",
}
CENSUS = {
    # name: (fixture, scenario)
    "idle": ("hono", "idle"),
    "adapter-node": ("sveltekit", "http"),
    "ws-echo": ("ws", "ws"),
    "vite-hmr": ("sveltekit", "dev"),
}
PG_NAME = "blastit-spike-pg"
PG_SOCKET_DIR = OUT / "pgsock"
BENCH_HTTP_UNITS = 50_000
BENCH_WS_UNITS = 100_000
BENCH_WARMUP = 3_000
BENCH_REPS = 5
TARGET = 0.15

Result = tuple[str, bool, str]


# The spike crate is outside the root workspace (`exclude` in the root Cargo.toml): it has
# its own Cargo.lock and its own target directory.
SHIM_MANIFEST = REPO / "crates" / "blastit-node-shim" / "Cargo.toml"


def shim_target_dir() -> Path:
    return Path(os.environ.get("CARGO_TARGET_DIR", SHIM_MANIFEST.parent / "target"))


def cargo(*args: str) -> None:
    proc = subprocess.run(
        ["cargo", *args], cwd=REPO, capture_output=True, text=True, check=False
    )
    if proc.returncode != 0:
        sys.stderr.write(proc.stdout + proc.stderr)
        raise SystemExit(f"cargo {' '.join(args)} failed")


def version_key(node: Path) -> tuple[int, ...]:
    name = node.parent.parent.name.removeprefix("v")
    return tuple(int(part) for part in name.split("."))


def find_nodes() -> dict[int, Path]:
    found: dict[int, Path] = {}
    for major in NODE_MAJORS:
        candidates = sorted(NODE_ROOT.glob(f"v{major}.*/bin/node"), key=version_key)
        if not candidates:
            raise SystemExit(f"no Node {major} under {NODE_ROOT}: install it with nvm")
        found[major] = candidates[-1]
    return found


def npm_env(node: Path) -> dict[str, str]:
    return {**os.environ, "PATH": f"{node.parent}{os.pathsep}{os.environ['PATH']}"}


def npm_install(folder: Path, env: dict[str, str]) -> None:
    subprocess.run(
        ["npm", "install", "--no-audit", "--no-fund"], cwd=folder, env=env, check=True
    )


def stale(output: Path, sources: list[Path]) -> bool:
    """True when `output` is missing or older than any file under `sources`."""
    if not output.exists():
        return True
    files = [
        path
        for source in sources
        for path in (source.rglob("*") if source.is_dir() else [source])
    ]
    newest = max(
        (path.stat().st_mtime for path in files if path.is_file()), default=0.0
    )
    return newest > output.stat().st_mtime


def ensure_fixtures(node: Path) -> None:
    """Installs, scaffolds and builds the fixtures with the Node 24 toolchain."""
    env = npm_env(node)
    for name in ("hono", "ws", "propagation"):
        if not (FIXTURES / name / "node_modules").is_dir():
            npm_install(FIXTURES / name, env)
    if not (CLIENT.parent / "node_modules").is_dir():
        npm_install(CLIENT.parent, env)
    sveltekit = FIXTURES / "sveltekit"
    if not (sveltekit / "node_modules").is_dir():
        npm_install(sveltekit, env)
    if stale(
        sveltekit / "build" / "handler.js",
        [
            sveltekit / "src",
            sveltekit / "svelte.config.js",
            sveltekit / "vite.config.js",
            sveltekit / "package.json",
        ],
    ):
        subprocess.run(["npm", "run", "build"], cwd=sveltekit, env=env, check=True)
    # The official scaffold, with defaults, exactly as the docs point users at it.
    react = FIXTURES / "react-router"
    if not (react / "package.json").is_file():
        subprocess.run(
            [
                "npx",
                "--yes",
                "create-react-router@8.5.3",
                str(react),
                "--yes",
                "--no-install",
                "--no-git-init",
                "--no-agent-skills",
                "--package-manager",
                "npm",
            ],
            cwd=FIXTURES,
            env=env,
            check=True,
        )
    if not (react / "node_modules").is_dir():
        npm_install(react, env)
    if stale(
        react / "build" / "server" / "index.js",
        [
            react / "app",
            react / "react-router.config.ts",
            react / "vite.config.ts",
            react / "package.json",
        ],
    ):
        subprocess.run(["npm", "run", "build"], cwd=react, env=env, check=True)
    # The docs' snippet, copied verbatim into the scaffolded project.
    (react / "server").mkdir(exist_ok=True)
    shutil.copyfile(
        FIXTURES / "react-router.handler.mjs", react / "server" / "handler.mjs"
    )


def shim_load(node: Path, shim: Path) -> str:
    script = (
        "const m = require(process.argv[1]);"
        "console.log(JSON.stringify({node: process.version, napi: process.versions.napi,"
        " threadCpuNs: m.threadCpuNs().toString()}));"
    )
    proc = subprocess.run(
        [str(node), "-e", script, str(shim)],
        capture_output=True,
        text=True,
        check=False,
    )
    if proc.returncode != 0:
        return f"FAILED: {proc.stderr.strip()}"
    return proc.stdout.strip()


def new_marker(scratch: Path) -> str:
    """Writes this run's credential marker where the supervisor reads it."""
    scratch.mkdir(parents=True, exist_ok=True)
    marker = MARKER_PREFIX + secrets.token_hex(16)
    secret = scratch / "credential"
    # A new 0600 file each run: O_EXCL refuses to reuse (or follow) a stale one.
    secret.unlink(missing_ok=True)
    fd = os.open(secret, os.O_CREAT | os.O_WRONLY | os.O_EXCL, 0o600)
    with os.fdopen(fd, "w", encoding="utf-8") as sink:
        sink.write(marker + "\n")
    return marker


def driver_argv(
    driver: Path,
    node: Path,
    shim: Path,
    scratch: Path,
    scenario: str,
    *,
    entry: Path | None = None,
    vite_root: Path | None = None,
    target: str | None = None,
    extra: list[str] | None = None,
) -> list[str]:
    argv = [
        str(driver),
        "--node",
        str(node),
        "--bootstrap",
        str(BOOTSTRAP),
        "--shim",
        str(shim),
        "--scenario",
        scenario,
        "--scratch",
        str(scratch),
        "--secret-file",
        str(scratch / "credential"),
    ]
    if entry is not None:
        argv += ["--entry", str(entry)]
    if vite_root is not None:
        argv += ["--vite-root", str(vite_root), "--client", str(CLIENT), "--hot", HOT]
    if target is not None:
        argv += ["--target", target]
    return argv + (extra or [])


def run_driver(
    argv: list[str], scratch: Path, timeout: int = 900
) -> subprocess.CompletedProcess[str]:
    proc = subprocess.run(
        argv,
        cwd=HERE,
        env=SUPERVISOR_ENV,
        capture_output=True,
        text=True,
        timeout=timeout,
        check=False,
    )
    (scratch / "driver.stdout").write_text(proc.stdout, encoding="utf-8")
    (scratch / "driver.stderr").write_text(proc.stderr, encoding="utf-8")
    return proc


def view_stats(scratch: Path) -> dict[str, dict]:
    """The bootstrap's accounting lines: `ready` and `end` (ADR-0018 point 7)."""
    found: dict[str, dict] = {}
    path = scratch / "view.stdout"
    if not path.exists():
        return found
    for line in path.read_text(encoding="utf-8", errors="replace").splitlines():
        if line.startswith('{"phase"'):
            record = json.loads(line)
            found[record["phase"]] = record
    return found


def expect(results: list[Result], label: str, ok: bool, detail: str = "") -> None:
    results.append((label, bool(ok), detail))


# ---- pass 1 and 2 checks ----------------------------------------------------------


def check_pass1_http(
    tag: str,
    fixture: str,
    report: dict,
    marker: str,
    db_url: str,
    results: list[Result],
) -> None:
    by_id = {request["id"]: request for request in report["requests"]}
    hello = by_id[1]
    expect(
        results,
        f"{tag} GET /hello",
        hello["status"] == 200 and hello["body"] == HELLO[fixture],
        f"status {hello['status']}",
    )
    echo = by_id[2]
    expect(
        results,
        f"{tag} POST /echo",
        echo["status"] == 200 and echo["body"] == "echo:spike-body",
        f"status {echo['status']}",
    )
    if fixture == "hono":
        big = by_id[4]
        expect(
            results,
            f"{tag} GET /big (2 MiB, through WINDOW)",
            big["status"] == 200
            and big["body_len"] == 2 * 1024 * 1024
            and big["outcome"] == "Completed",
            f"status {big['status']}, {big['body_len']} bytes, end {big['end']}",
        )
    env_reply = by_id[3]
    expect(
        results,
        f"{tag} GET /env",
        env_reply["status"] == 200,
        f"status {env_reply['status']}",
    )
    if env_reply["status"] != 200:
        return
    check_env(tag, json.loads(env_reply["body"]), marker, db_url, results)


def check_env(
    tag: str, env: dict, marker: str, db_url: str, results: list[Result]
) -> None:
    proc_env = env["processEnv"]
    expect(
        results,
        f"{tag} view runs under a seccomp filter (/proc/self/status Seccomp: 2)",
        env["seccomp"] == "2",
        str(env["seccomp"]),
    )
    expect(
        results, f"{tag} env: __proto__ is undefined", env["protoIsUndefined"] is True
    )
    expect(
        results,
        f"{tag} env: no NODE_* variable",
        not [key for key in proc_env if key.startswith("NODE")],
        str(sorted(proc_env)),
    )
    expect(
        results,
        f"{tag} env: DATABASE_URL is the socket URL, no password",
        proc_env.get("DATABASE_URL") == db_url,
        str(proc_env.get("DATABASE_URL", ""))[:60],
    )
    views = [
        ("process.env", proc_env),
        ("/proc/self/environ", env["selfEnviron"]),
        ("/proc/ppid/environ", env["ppidEnviron"]),
        ("/proc/1/environ", env["pid1Environ"]),
    ]
    # The canary lives in the supervisor's environment only. /proc/ppid/environ is the
    # supervisor's own (same uid, readable by the view's parent), so it legitimately
    # holds the canary and is left out of this assertion.
    canary_views = [
        ("process.env", proc_env),
        ("/proc/self/environ", env["selfEnviron"]),
    ]
    canary_leaked = [
        name for name, value in canary_views if CANARY in json.dumps(value)
    ]
    expect(
        results,
        f"{tag} env: the supervisor's canary absent from the view's own env",
        not canary_leaked,
        ", ".join(canary_leaked),
    )
    leaked = [name for name, value in views if marker in json.dumps(value)]
    expect(
        results,
        f"{tag} env: credential absent from every env view",
        not leaked,
        ", ".join(leaked),
    )


def check_ws(tag: str, report: dict, results: list[Result]) -> None:
    hello = report["hello"]
    expect(
        results,
        f"{tag} GET /hello (plain HTTP)",
        hello["status"] == 200 and hello["body"] == "hello from ws fixture",
        f"status {hello['status']}",
    )
    names = [name.lower() for name, _ in report["accept"]["headers"]]
    expect(
        results,
        f"{tag} upgrade accepted (WS_ACCEPT, RFC 6455 headers)",
        "upgrade" in names and "connection" in names,
        str(names),
    )
    expect(
        results,
        f"{tag} text echo",
        report["echo_text"] == {"kind": 0, "data": "hello-spike"},
        str(report["echo_text"]),
    )
    expect(
        results,
        f"{tag} binary echo",
        report["echo_bytes"] == {"kind": 1, "data": [0, 1, 2, 255]},
        str(report["echo_bytes"]),
    )
    expect(
        results,
        f"{tag} close 1000 echoed",
        report["close"] == {"kind": 2, "code": 1000},
        str(report["close"]),
    )
    expect(results, f"{tag} stream done", report["done"] == "Completed", report["done"])


def check_dev(tag: str, report: dict, marker: str, results: list[Result]) -> None:
    client = report["client"]
    steps = client["steps"]
    hmr = client["hmr"]
    expect(
        results,
        f"{tag} SSR page through the SvelteKit dev plugin",
        steps["page"]["status"] == 200
        and "blastit node spike" in steps["page"]["body"],
        f"status {steps['page']['status']}",
    )
    expect(
        results,
        f"{tag} /@vite/client served",
        steps["viteClient"]["status"] == 200,
        f"status {steps['viteClient']['status']}",
    )
    expect(
        results,
        f"{tag} transformed module {HOT}",
        steps["hotModule"]["status"] == 200,
        f"status {steps['hotModule']['status']}",
    )
    ts = steps["typescriptViaEsbuild"]
    expect(
        results,
        f"{tag} TypeScript through esbuild (child process under View)",
        ts["status"] == 200 and "answer" in ts["body"],
        f"status {ts['status']}",
    )
    expect(
        results,
        f"{tag} /@fs/ outside the allow list refused",
        steps["fsOutsideAllow"]["status"] == 403,
        f"status {steps['fsOutsideAllow']['status']}",
    )
    expect(
        results,
        f"{tag} /.env refused",
        steps["dotEnv"]["status"] in (403, 404)
        and marker not in steps["dotEnv"]["body"],
        f"status {steps['dotEnv']['status']}",
    )
    expect(
        results,
        f"{tag} /@fs/…/.env refused",
        steps["fsDotEnv"]["status"] == 403 and marker not in steps["fsDotEnv"]["body"],
        f"status {steps['fsDotEnv']['status']}",
    )
    expect(
        results,
        f"{tag} /env through Vite's middleware sees seccomp mode 2",
        steps["env"]["status"] == 200 and '"seccomp":"2"' in steps["env"]["body"],
        f"status {steps['env']['status']}",
    )
    expect(
        results,
        f"{tag} HMR socket: vite-hmr connected",
        "connected" in hmr["types"],
        str(hmr["types"]),
    )
    paths = [item.get("path") for item in (hmr["update"] or {}).get("updates", [])]
    expect(
        results,
        f"{tag} HMR update for {HOT} after the supervisor's real edit",
        f"/{HOT}" in paths,
        str(paths),
    )
    ws = report["ws"]
    expect(
        results,
        f"{tag} websocket session completed",
        ws is not None and ws["done"] == "Completed",
        str(ws and ws["done"]),
    )
    expect(
        results,
        f"{tag} no credential in the dev report",
        marker not in json.dumps(report),
        "",
    )


# ---- docs probes -----------------------------------------------------------------


def probe(node: Path, script: str) -> str:
    proc = subprocess.run(
        [str(node), "--input-type=module", "-e", script],
        capture_output=True,
        text=True,
        check=False,
    )
    return (
        proc.stdout.strip()
        if proc.returncode == 0
        else f"FAILED: {proc.stderr.strip()[-300:]}"
    )


def docs_probes(node: Path) -> dict:
    """What the real artefacts export, probed by importing them under Node."""
    sk = FIXTURES / "sveltekit" / "build" / "handler.js"
    rr_build = FIXTURES / "react-router" / "build" / "server" / "index.js"
    rr_node = (
        FIXTURES
        / "react-router"
        / "node_modules"
        / "@react-router"
        / "node"
        / "dist"
        / "index.js"
    )
    hono = FIXTURES / "hono" / "server.mjs"
    return {
        "sveltekit build/handler.js": probe(
            node,
            f"const m = await import({json.dumps(sk.as_uri())});"
            "console.log(JSON.stringify({exports: Object.keys(m), handler: typeof m.handler,"
            " handlerArity: m.handler?.length, default: typeof m.default}));",
        ),
        "react-router build/server/index.js": probe(
            node,
            f"const m = await import({json.dumps(rr_build.as_uri())});"
            "console.log(JSON.stringify({exports: Object.keys(m).slice(0, 20), count: Object.keys(m).length,"
            " default: typeof m.default}));",
        ),
        "@react-router/node createRequestListener": probe(
            node,
            f"const m = await import({json.dumps(rr_node.as_uri())});"
            "console.log(JSON.stringify({createRequestListener: typeof m.createRequestListener,"
            " arity: m.createRequestListener?.length}));",
        ),
        "hono fetch object": probe(
            node,
            f"const m = await import({json.dumps(hono.as_uri())});"
            "console.log(JSON.stringify({default: typeof m.default, fetch: typeof m.default?.fetch,"
            " handler: typeof m.handler}));",
        ),
    }


# ---- docker: PostgreSQL 18 on a unix socket (ADR-0018 point 2: no TCP, egress off) --


def ensure_postgres() -> None:
    """Starts a real PostgreSQL 18 whose only listener is a unix socket in out/pgsock."""
    socket_path = PG_SOCKET_DIR / ".s.PGSQL.5432"
    running = subprocess.run(
        ["docker", "ps", "-q", "-f", f"name={PG_NAME}"],
        capture_output=True,
        text=True,
        check=False,
    )
    if running.stdout.strip() and socket_path.exists():
        return
    PG_SOCKET_DIR.mkdir(parents=True, exist_ok=True)
    subprocess.run(["docker", "rm", "-f", PG_NAME], capture_output=True, check=False)
    uid, gid = os.getuid(), os.getgid()
    subprocess.run(
        [
            "docker",
            "run",
            "-d",
            "--rm",
            "--name",
            PG_NAME,
            "--user",
            f"{uid}:{gid}",
            "--tmpfs",
            "/tmp:mode=1777",
            "-e",
            "PGDATA=/tmp/pgdata",
            "-e",
            "POSTGRES_HOST_AUTH_METHOD=trust",
            "-e",
            "POSTGRES_USER=app",
            "-e",
            "POSTGRES_DB=app",
            "-v",
            f"{PG_SOCKET_DIR}:/var/run/postgresql",
            "postgres:18",
            "-c",
            "listen_addresses=",
        ],
        check=True,
        capture_output=True,
    )
    deadline = time.monotonic() + 90
    while time.monotonic() < deadline:
        if socket_path.exists():
            return
        time.sleep(0.5)
    raise SystemExit("PostgreSQL did not open its unix socket within 90 s")


def stop_postgres() -> None:
    subprocess.run(["docker", "rm", "-f", PG_NAME], capture_output=True, check=False)


def pg_version() -> str:
    """The server's version line, asked over the socket; retried while it starts."""
    for _ in range(30):
        version = _pg_version_once()
        if version != "unknown":
            return version
        time.sleep(1)
    return "unknown"


def _pg_version_once() -> str:
    proc = subprocess.run(
        [
            "docker",
            "exec",
            PG_NAME,
            "psql",
            "-h",
            "/var/run/postgresql",
            "-U",
            "app",
            "-d",
            "app",
            "-Atc",
            "select version()",
        ],
        capture_output=True,
        text=True,
        check=False,
    )
    return proc.stdout.strip().split(",")[0] if proc.returncode == 0 else "unknown"


# ---- propagation (ADR-0018 point 7(1)) --------------------------------------------

# What each primitive should do, so a deviation is a finding and not a surprise.
PROPAGATION_EXPECTED = {
    "pool.query (callback), connection made at startup": "none",
    "EventEmitter, listener made in this flow, emitted in another": "other-flow",
}


def propagation_run(
    driver: Path, node: Path, shim: Path, major: int, results: list[Result]
) -> list[dict]:
    scratch = OUT / "propagation" / f"node-{major}"
    new_marker(scratch)
    argv = driver_argv(
        driver,
        node,
        shim,
        scratch,
        "get",
        entry=ENTRIES["propagation"],
        target="/prop",
        extra=["--accounting", "on", "--db-dir", str(PG_SOCKET_DIR)],
    )
    proc = run_driver(argv, scratch)
    tag = f"node {major} propagation"
    if proc.returncode != 0:
        expect(results, f"{tag}: GET /prop", False, proc.stderr.strip()[-400:])
        return []
    body = json.loads(json.loads(proc.stdout)["requests"][0]["body"])
    rows = body["rows"]
    (OUT / "propagation" / f"table-node-{major}.json").write_text(
        json.dumps(body, indent=2) + "\n", encoding="utf-8"
    )
    for row in rows:
        expected = PROPAGATION_EXPECTED.get(row["primitive"], row["created_in"])
        ok = row["observed_in"] == expected
        expect(
            results,
            f"{tag}: {row['primitive']}",
            ok,
            f"observed {row['observed_in']}, expected {expected}",
        )
    return rows


# ---- bench (ADR-0018 point 7(2)) --------------------------------------------------

BENCH_WORKLOADS = {
    # label: (driver bench kind, entry, the knob, values)
    "http-echo": ("http-echo", "hono", "concurrency", (1, 32)),
    "http-hello": ("http-hello", "hono", "concurrency", (32,)),
    "ws-echo": ("ws-echo", "ws", "sockets", (1, 32)),
}


def bench_once(
    driver: Path,
    node: Path,
    shim: Path,
    major: int,
    label: str,
    knob: str,
    value: int,
    accounting: str,
    rep: int,
    quick: bool,
    root: Path = OUT / "bench",
) -> dict:
    kind, entry_name, _, _ = BENCH_WORKLOADS[label]
    units = (
        2_000 if quick else BENCH_WS_UNITS if kind == "ws-echo" else BENCH_HTTP_UNITS
    )
    warmup = 200 if quick else BENCH_WARMUP
    scratch = root / f"node-{major}" / f"{label}-{accounting}-{knob}{value}-rep{rep}"
    new_marker(scratch)
    extra = [
        "--bench",
        kind,
        f"--{knob}",
        str(value),
        "--units",
        str(units),
        "--warmup",
        str(warmup),
        "--runs",
        "1",
        "--accounting",
        accounting,
        "--db-dir",
        str(PG_SOCKET_DIR),
    ]
    proc = run_driver(
        driver_argv(
            driver, node, shim, scratch, "bench", entry=ENTRIES[entry_name], extra=extra
        ),
        scratch,
        timeout=7200,
    )
    if proc.returncode != 0:
        raise SystemExit(
            f"bench {label} {accounting} {knob}={value} rep {rep} failed: {proc.stderr.strip()[-400:]}"
        )
    run = json.loads(proc.stdout)["runs"][0]
    stats = view_stats(scratch)
    end = stats.get("end", {})
    return {
        "node": major,
        "workload": label,
        "knob": knob,
        "value": value,
        "accounting": accounting,
        "rep": rep,
        "warmup": warmup,
        "units": run["units"],
        "wall_ns": run["wall_ns"],
        "tree_cpu_ns": run["tree_cpu_ns"],
        # The supervisor's CPU over the timed loop (COST decoding included); absent
        # from results written before the driver recorded it.
        "driver_cpu_ns": run.get("driver_cpu_ns"),
        "charged_ns": run["charged_ns"],
        "cost_frames": run["cost_frames"],
        "bad_status": run["bad_status"],
        "end": end,
        "ready": stats.get("ready", {}),
    }


def bench_matrix(
    driver: Path, nodes: dict[int, Path], shim: Path, majors: list[int], quick: bool
) -> list[dict]:
    """Repetitions are interleaved: each round runs every mode once, so drift on a
    shared host lands on every mode alike. Each measurement is a fresh view."""
    records: list[dict] = []
    results_path = OUT / "bench" / "results.jsonl"
    results_path.parent.mkdir(parents=True, exist_ok=True)
    results_path.unlink(missing_ok=True)
    reps = 2 if quick else BENCH_REPS
    for major in majors:
        node = nodes[major]
        for label, (_, _, knob, values) in BENCH_WORKLOADS.items():
            modes = (
                ["off", "on", "als", "noclock"]
                if label == "http-echo"
                else ["off", "on"]
            )
            for value in values:
                for rep in range(reps):
                    for accounting in modes:
                        print(
                            f"  node {major} {label} {knob}={value} {accounting} rep {rep + 1}/{reps}",
                            flush=True,
                        )
                        record = bench_once(
                            driver,
                            node,
                            shim,
                            major,
                            label,
                            knob,
                            value,
                            accounting,
                            rep,
                            quick,
                        )
                        records.append(record)
                        with results_path.open("a", encoding="utf-8") as sink:
                            sink.write(json.dumps(record) + "\n")
    return records


def _median(values: list[float]) -> float:
    return statistics.median(values) if values else float("nan")


def summarize_bench(
    records: list[dict], load: tuple[float, float, float]
) -> tuple[str, dict]:
    """Medians per (node, workload, knob, mode) and the overheads against OFF."""
    groups: dict[tuple, list[dict]] = defaultdict(list)
    for record in records:
        groups[
            (record["node"], record["workload"], record["value"], record["accounting"])
        ].append(record)
    lines = [
        "# Hook overhead (ADR-0018 point 7(2)), medians of the interleaved repetitions",
        "",
        f"host load average (1, 5, 15 min) at the start of the run: {load[0]:.2f} {load[1]:.2f} {load[2]:.2f} (shared host)",
        "",
        "| node | workload | knob | mode | units/s | CPU per unit (µs) | thr overhead vs off | CPU overhead vs off | init/unit | before/unit | after/unit | clock reads/unit | COST frames/unit |",
        "|---|---|---|---|---|---|---|---|---|---|---|---|---|",
    ]
    verdict: dict[str, dict] = {}
    for key in sorted(
        groups,
        key=lambda k: (k[0], k[1], k[2], MODE_ORDER.index(k[3])),
    ):
        node, workload, value, mode = key
        members = groups[key]
        rps = _median([m["units"] / (m["wall_ns"] / 1e9) for m in members])
        cpu_unit = _median([m["tree_cpu_ns"] / m["units"] / 1e3 for m in members])
        per_unit = lambda field: _median(
            [m["end"].get(field, 0) / (m["warmup"] + m["units"]) for m in members]
        )  # noqa: E731
        off = groups.get((node, workload, value, "off"))
        if off:
            off_rps = _median([m["units"] / (m["wall_ns"] / 1e9) for m in off])
            off_cpu = _median([m["tree_cpu_ns"] / m["units"] / 1e3 for m in off])
            thr = (off_rps - rps) / off_rps
            cpu = (cpu_unit - off_cpu) / off_cpu
        else:
            thr = cpu = float("nan")
        if mode == "off":
            thr_text = cpu_text = "-"
        else:
            thr_text, cpu_text = f"{thr * 100:+.1f} %", f"{cpu * 100:+.1f} %"
            verdict.setdefault((node, workload, mode), {})[value] = (thr, cpu)
        lines.append(
            f"| {node} | {workload} | {value} | {mode} | {rps:,.0f} | {cpu_unit:,.1f} | {thr_text} | {cpu_text} | "
            f"{per_unit('init_calls'):.1f} | {per_unit('before_calls'):.1f} | {per_unit('after_calls'):.1f} | "
            f"{per_unit('clock_reads'):.1f} | {per_unit('cost_frames'):.1f} |"
        )
    return "\n".join(lines) + "\n", verdict


def bench_checks(verdict: dict, results: list[Result], mode: str = "on") -> None:
    """The four combinations of ADR-0018 point 7(2) for one mode: (HTTP, ws) x
    (throughput, CPU per unit). Each passes only when its overhead is within the
    target at every concurrency. `on` is the point 7 hook; the others are pass 4's."""
    tag = "" if mode == "on" else f"[{mode}] "
    for node in sorted({key[0] for key in verdict}):
        for workload, label in (
            ("http-echo", "HTTP echo"),
            ("ws-echo", "websocket echo"),
        ):
            per_value = verdict.get((node, workload, mode), {})
            if not per_value:
                continue
            thr = max(values[0] for values in per_value.values())
            cpu = max(values[1] for values in per_value.values())
            expect(
                results,
                f"node {node} {tag}{label} throughput: overhead {thr * 100:+.1f} % within 15 %",
                thr <= TARGET,
                f"worst {thr * 100:+.1f} %",
            )
            expect(
                results,
                f"node {node} {tag}{label} CPU per unit: overhead {cpu * 100:+.1f} % within 15 %",
                cpu <= TARGET,
                f"worst {cpu * 100:+.1f} %",
            )


# ---- pass 4: coalesced clock reads (an experiment) and two-flow attribution -------
# `coalesce` and `coalesce-f64` are experiments, not the ADR-0018 point 7 answer: the
# thread clock is read only at owner changes, sends and closes. Idle time between
# callbacks is charged to the last owner (the accuracy cost). See the bootstrap.

MODE_ORDER = ["off", "on", "als", "noclock", "wallclock", "coalesce", "coalesce-f64"]
COALESCE_DIR = OUT / "coalesce"
COALESCE_MODES = ["off", "on", "coalesce", "coalesce-f64"]
COALESCE_WORKLOADS = ("http-echo", "ws-echo")  # concurrency or sockets 1 and 32
COALESCE_REPS = 5
ATTRIBUTION_MODES = ["on", "coalesce", "coalesce-f64"]
ATTRIBUTION_REPS = 3
ATTRIBUTION_ECHOES = 8
ATTRIBUTION_TOLERANCE = 0.10  # the spinning flow's charge against its own handler delta
BOOKS_TOLERANCE = 0.01
MICRO_SCRIPT = """
const shim = require(process.argv[1]);
const N = 500000;
function perCall(fn) {
  for (let i = 0; i < 20000; i += 1) fn();
  const start = process.hrtime.bigint();
  let sink = 0;
  for (let i = 0; i < N; i += 1) sink += fn();
  return Number(process.hrtime.bigint() - start) / N + (sink < 0 ? 1 : 0);
}
const bigint = perCall(() => Number(shim.threadCpuNs()));
const f64 = perCall(() => shim.threadCpuNsF64());
console.log(JSON.stringify({ bigint, f64 }));
"""


def coalesce_matrix(
    driver: Path, nodes: dict[int, Path], shim: Path, majors: list[int]
) -> list[dict]:
    """The pass 3 engine on the pass 4 subset: HTTP echo and ws echo at 1 and 32,
    the modes OFF, ON, COALESCE and COALESCE-F64, interleaved, fresh view each time."""
    records: list[dict] = []
    COALESCE_DIR.mkdir(parents=True, exist_ok=True)
    results_path = COALESCE_DIR / "results.jsonl"
    results_path.unlink(missing_ok=True)
    for major in majors:
        node = nodes[major]
        for label in COALESCE_WORKLOADS:
            _, _, knob, values = BENCH_WORKLOADS[label]
            for value in values:
                for rep in range(COALESCE_REPS):
                    for accounting in COALESCE_MODES:
                        print(
                            f"  node {major} {label} {knob}={value} {accounting} rep {rep + 1}/{COALESCE_REPS}",
                            flush=True,
                        )
                        record = bench_once(
                            driver,
                            node,
                            shim,
                            major,
                            label,
                            knob,
                            value,
                            accounting,
                            rep,
                            False,
                            root=COALESCE_DIR,
                        )
                        records.append(record)
                        with results_path.open("a", encoding="utf-8") as sink:
                            sink.write(json.dumps(record) + "\n")
    return records


def attribution_run(
    driver: Path, node: Path, shim: Path, major: int, accounting: str, rep: int
) -> dict:
    """One spinning flow (50 ms of CPU in its handler) and quiet echo flows, all
    requested before any response is read. The handlers' own thread-CPU deltas are
    the truth; the COST the view charged each flow is the claim."""
    scratch = COALESCE_DIR / "attribution" / f"node-{major}" / f"{accounting}-rep{rep}"
    new_marker(scratch)
    proc = run_driver(
        driver_argv(
            driver,
            node,
            shim,
            scratch,
            "attribution",
            entry=ENTRIES["attribution"],
            extra=[
                "--units",
                str(ATTRIBUTION_ECHOES),
                "--accounting",
                accounting,
            ],
        ),
        scratch,
        timeout=300,
    )
    if proc.returncode != 0:
        raise SystemExit(
            f"attribution {accounting} node {major} rep {rep} failed: {proc.stderr.strip()[-400:]}"
        )
    return {
        "node": major,
        "accounting": accounting,
        "rep": rep,
        "flows": json.loads(proc.stdout)["flows"],
        "end": view_stats(scratch).get("end", {}),
    }


def clock_micro(node: Path, shim: Path) -> dict:
    """ns per call of threadCpuNs() (BigInt, then Number) and threadCpuNsF64()."""
    proc = subprocess.run(
        [str(node), "-e", MICRO_SCRIPT, str(shim)],
        capture_output=True,
        text=True,
        env=SUPERVISOR_ENV,
        timeout=600,
        check=False,
    )
    if proc.returncode != 0:
        raise SystemExit(f"clock micro-benchmark failed: {proc.stderr.strip()[-400:]}")
    return json.loads(proc.stdout)


def _booked(stats: dict) -> int:
    return stats["charged_ns"] + stats["unowned_ns"] + stats["open_pending_ns"]


def books_gaps(records: list[dict]) -> dict[tuple, tuple[float, float]]:
    """Per (node, workload, value, mode): the worst relative gap
    |main - (charged + unowned + pending)| over the measured window (`ready` to `end`),
    and the median startup CPU before `ready` (the bootstrap's books start at its own
    import, so Node's startup is outside them). Off has no hook and is left out."""
    worst: dict[tuple, float] = {}
    startup: dict[tuple, list[float]] = defaultdict(list)
    for record in records:
        ready, end = record.get("ready") or {}, record.get("end") or {}
        if not ready or not end or record["accounting"] == "off":
            continue
        key = (
            record["node"],
            record["workload"],
            record["value"],
            record["accounting"],
        )
        main = end["main_thread_ns"] - ready["main_thread_ns"]
        gap = abs(main - (_booked(end) - _booked(ready))) / main
        worst[key] = max(worst.get(key, 0.0), gap)
        startup[key].append((ready["main_thread_ns"] - _booked(ready)) / 1e6)
    return {key: (worst[key], _median(startup[key])) for key in worst}


def attribution_with_ready(attribution: list[dict]) -> list[dict]:
    """The attribution runs as books records: their `ready` stats are in their scratch."""
    shaped = []
    for record in attribution:
        scratch = (
            COALESCE_DIR
            / "attribution"
            / f"node-{record['node']}"
            / f"{record['accounting']}-rep{record['rep']}"
        )
        shaped.append(
            {
                "node": record["node"],
                "workload": "attribution",
                "value": ATTRIBUTION_ECHOES,
                "accounting": record["accounting"],
                "ready": view_stats(scratch).get("ready", {}),
                "end": record["end"],
            }
        )
    return shaped


def attribution_summary(records: list[dict]) -> tuple[list[str], dict[tuple, float]]:
    """Medians over the repetitions: the spinning flow's charge against its truth, and
    the quiet flows' mean charge against their mean truth (the error per quiet flow)."""
    groups: dict[tuple, list[dict]] = defaultdict(list)
    for record in records:
        groups[(record["node"], record["accounting"])].append(record)
    lines = [
        "| node | mode | spinning flow: truth (ms) | charged (ms) | error | quiet flows: truth, mean (µs) | charged, mean (µs) | error per quiet flow (µs) |",
        "|---|---|---|---|---|---|---|---|",
    ]
    spin_error: dict[tuple, float] = {}
    for key in sorted(groups, key=lambda k: (k[0], ATTRIBUTION_MODES.index(k[1]))):
        spin_truth, spin_charged, quiet_truth, quiet_charged = [], [], [], []
        for record in groups[key]:
            spin = next(f for f in record["flows"] if f["route"] == "/spin")
            quiet = [f for f in record["flows"] if f["route"] == "/echo"]
            spin_truth.append(spin["truth_ns"] or 0)
            spin_charged.append(spin["charged_ns"])
            quiet_truth.append(_median([f["truth_ns"] or 0 for f in quiet]))
            quiet_charged.append(_median([f["charged_ns"] for f in quiet]))
        truth = _median(spin_truth)
        charged = _median(spin_charged)
        error = (charged - truth) / truth if truth else float("nan")
        spin_error[key] = error
        q_truth = _median(quiet_truth)
        q_charged = _median(quiet_charged)
        lines.append(
            f"| {key[0]} | {key[1]} | {truth / 1e6:.3f} | {charged / 1e6:.3f} | "
            f"{error * 100:+.2f} % | {q_truth / 1e3:.1f} | {q_charged / 1e3:.1f} | "
            f"{(q_charged - q_truth) / 1e3:+.1f} |"
        )
    return lines, spin_error


def coalesce_report(
    records: list[dict], attribution: list[dict], meta: dict, results: list[Result]
) -> str:
    """Writes out/coalesce/summary.md and adds the books and attribution checks."""
    load = tuple(meta["load"])
    summary, verdict = summarize_bench(records, load)
    gaps = books_gaps(records + attribution_with_ready(attribution))
    worst_gap = max((gap for gap, _ in gaps.values()), default=0.0)
    books = [
        "| node | workload | conc / sockets / flows | mode | startup CPU before ready (ms, not hooked) | worst window gap |",
        "|---|---|---|---|---|---|",
    ]
    for key in sorted(
        gaps, key=lambda k: (k[0], k[1], str(k[2]), MODE_ORDER.index(k[3]))
    ):
        gap, startup_ms = gaps[key]
        books.append(
            f"| {key[0]} | {key[1]} | {key[2]} | {key[3]} | {startup_ms:.1f} | {gap * 100:.3f} % |"
        )
    attribution_lines, spin_error = attribution_summary(attribution)
    micro = [
        "| node | threadCpuNs() as Number (BigInt) ns/call | threadCpuNsF64() ns/call |",
        "|---|---|---|",
    ]
    for major, row in sorted(meta["micro"].items()):
        micro.append(f"| {major} | {row['bigint']:.0f} | {row['f64']:.0f} |")
    text = "\n".join(
        [
            "# Pass 4 experiment: coalesced clock reads (not ADR-0018 point 7)",
            "",
            "`on` is the point 7 hook (the reference). `coalesce` reads the thread clock only",
            "when the owner of the running slice changes, and at each send and close.",
            "`coalesce-f64` is the same with `threadCpuNsF64()` (a number, not a BigInt).",
            "Medians of 5 interleaved repetitions, a fresh view each time.",
            "",
            summary,
            "## Clock micro-benchmark: ns per call in a JS loop (500k calls, the loop included)",
            "",
            *micro,
            "",
            "## Books closure: main thread = charged + unowned + pending",
            "",
            *books,
            "",
            "## Two-flow attribution: one flow spins 50 ms, quiet echo flows concurrently",
            "",
            "The truth is each handler's own thread-CPU delta (the spinning handler's is",
            "around 50 ms; a quiet handler's covers its work, not its send). The charge is",
            "the COST the driver summed for that flow. The send and the hook are in the charge.",
            "",
            *attribution_lines,
            "",
        ]
    )
    (COALESCE_DIR / "summary.md").write_text(text, encoding="utf-8")
    expect(
        results,
        f"books close on every hook run within {BOOKS_TOLERANCE * 100:.0f} % over the measured window, ready to end (main = charged + unowned + pending)",
        worst_gap <= BOOKS_TOLERANCE,
        f"worst gap {worst_gap * 100:.3f} %",
    )
    for mode in ("on", "coalesce", "coalesce-f64"):
        bench_checks(verdict, results, mode)
    for (node, mode), error in sorted(spin_error.items()):
        expect(
            results,
            f"attribution node {node} [{mode}]: the spinning flow is charged its own CPU within {ATTRIBUTION_TOLERANCE * 100:.0f} %",
            abs(error) <= ATTRIBUTION_TOLERANCE,
            f"{error * 100:+.2f} %",
        )
    return text


def coalesce_run(
    driver: Path,
    nodes: dict[int, Path],
    shim: Path,
    majors: list[int],
    results: list[Result],
) -> None:
    """`--coalesce`: attribution, the clock micro-benchmark, then the bench subset."""
    COALESCE_DIR.mkdir(parents=True, exist_ok=True)
    load = os.getloadavg()
    print(f"attribution (load average {load[0]:.2f} {load[1]:.2f} {load[2]:.2f}):")
    attribution: list[dict] = []
    for major in majors:
        for accounting in ATTRIBUTION_MODES:
            for rep in range(ATTRIBUTION_REPS):
                attribution.append(
                    attribution_run(driver, nodes[major], shim, major, accounting, rep)
                )
    (COALESCE_DIR / "attribution.jsonl").write_text(
        "".join(json.dumps(record) + "\n" for record in attribution), encoding="utf-8"
    )
    micro = {str(major): clock_micro(nodes[major], shim) for major in majors}
    meta = {"load": list(load), "micro": micro}
    (COALESCE_DIR / "meta.json").write_text(
        json.dumps(meta, indent=2) + "\n", encoding="utf-8"
    )
    print(f"clock micro-benchmark: {json.dumps(micro)}")
    records = coalesce_matrix(driver, nodes, shim, majors)
    print(coalesce_report(records, attribution, meta, results))


def coalesce_summary_only(results: list[Result]) -> str | None:
    """`--bench-summary` for pass 4: recomputed from the saved files, no measurement."""
    path = COALESCE_DIR / "results.jsonl"
    if not path.exists():
        return None
    records = [
        json.loads(line) for line in path.read_text(encoding="utf-8").splitlines()
    ]
    attribution = [
        json.loads(line)
        for line in (COALESCE_DIR / "attribution.jsonl")
        .read_text(encoding="utf-8")
        .splitlines()
    ]
    meta = json.loads((COALESCE_DIR / "meta.json").read_text(encoding="utf-8"))
    return coalesce_report(records, attribution, meta, results)


# ---- unowned fraction (ADR-0018 point 7(4)) ---------------------------------------


def unowned_run(
    driver: Path,
    node: Path,
    shim: Path,
    name: str,
    scenario: str,
    results: list[Result],
) -> dict | None:
    scratch = OUT / "unowned" / name
    new_marker(scratch)
    if scenario == "idle-vite":
        argv = driver_argv(
            driver,
            node,
            shim,
            scratch,
            "idle",
            vite_root=FIXTURES / "sveltekit",
            extra=[
                "--seconds",
                "30",
                "--accounting",
                "on",
                "--db-dir",
                str(PG_SOCKET_DIR),
            ],
        )
    elif scenario == "idle-entry":
        argv = driver_argv(
            driver,
            node,
            shim,
            scratch,
            "idle",
            entry=ENTRIES["hono"],
            extra=[
                "--seconds",
                "30",
                "--accounting",
                "on",
                "--db-dir",
                str(PG_SOCKET_DIR),
            ],
        )
    else:
        argv = driver_argv(
            driver,
            node,
            shim,
            scratch,
            "load",
            vite_root=FIXTURES / "sveltekit",
            target="/db",
            extra=[
                "--concurrency",
                "8",
                "--sockets",
                "4",
                "--seconds",
                "30",
                "--hmr-after",
                "15",
                "--accounting",
                "on",
                "--db-dir",
                str(PG_SOCKET_DIR),
            ],
        )
    proc = run_driver(argv, scratch, timeout=900)
    if proc.returncode != 0:
        expect(results, f"{name}: driver", False, proc.stderr.strip()[-400:])
        return None
    report = json.loads(proc.stdout)
    stats = view_stats(scratch)
    ready, end = stats.get("ready", {}), stats.get("end", {})
    k_ns = report["tree_cpu_ns"] if scenario != "load" else report["run"]["tree_cpu_ns"]
    main_ns = end["main_thread_ns"] - ready["main_thread_ns"]
    unowned_ns = end["unowned_ns"] - ready["unowned_ns"]
    charged_ns = (end["charged_ns"] - ready["charged_ns"]) + end["open_pending_ns"]
    u_ns = k_ns - charged_ns
    book_gap = (
        (main_ns - (charged_ns + unowned_ns)) / main_ns if main_ns else float("nan")
    )
    record = {
        "name": name,
        "node": node.parent.parent.name,
        "scenario": scenario,
        "K_tree_cpu_ns": k_ns,
        "main_thread_ns": main_ns,
        "charged_ns": charged_ns,
        "unowned_ns": unowned_ns,
        "U_ns": u_ns,
        "U_over_K": u_ns / k_ns if k_ns else float("nan"),
        "unowned_over_main": unowned_ns / main_ns if main_ns else float("nan"),
        "books_gap": book_gap,
        "view_exit": report.get("view_exit"),
    }
    expect(
        results,
        f"{name}: the hook's books close (main thread = charged + unowned, within 2 %)",
        abs(book_gap) <= 0.02,
        f"gap {book_gap * 100:+.2f} %",
    )
    return record


def write_unowned(records: list[dict]) -> str:
    lines = [
        "# Unowned fraction (ADR-0018 point 7(4)), 30 s windows",
        "",
        "K is the view's kernel CPU (its process and live children, /proc). Charged is the sum of COST.",
        "U = K - charged. unowned is the hook's CPU with no flow (main thread).",
        "",
        "| run | K (ms) | main thread (ms) | charged (ms) | unowned (ms) | U (ms) | U/K | unowned/main | books gap |",
        "|---|---|---|---|---|---|---|---|---|",
    ]
    for r in records:
        lines.append(
            f"| {r['name']} | {r['K_tree_cpu_ns'] / 1e6:,.0f} | {r['main_thread_ns'] / 1e6:,.0f} | "
            f"{r['charged_ns'] / 1e6:,.0f} | {r['unowned_ns'] / 1e6:,.0f} | {r['U_ns'] / 1e6:,.0f} | "
            f"{r['U_over_K'] * 100:.1f} % | {r['unowned_over_main'] * 100:.1f} % | {r['books_gap'] * 100:+.2f} % |"
        )
    return "\n".join(lines) + "\n"


# ---- census (opt-in) ---------------------------------------------------------------


def census(
    driver: Path, node: Path, shim: Path, name: str, fixture: str, scenario: str
) -> str:
    """Per-syscall census of the view's process tree (driver and client excluded)."""
    if shutil.which("strace") is None:
        return "strace is not installed: census skipped"
    scratch = OUT / f"census-{name}"
    marker = new_marker(scratch)
    raw = OUT / f"census-raw-{name}.log"
    vite_root = FIXTURES / "sveltekit" if scenario == "dev" else None
    if vite_root is not None:
        (FIXTURES / "sveltekit" / ".env").write_text(
            f"DEV_SECRET={marker}\n", encoding="utf-8"
        )
        (FIXTURES / "sveltekit" / ".env").chmod(0o600)
    argv = driver_argv(
        driver,
        node,
        shim,
        scratch,
        scenario,
        entry=None if vite_root else ENTRIES[fixture],
        vite_root=vite_root,
    )
    # `-s 512`: strace cuts strings at 32 bytes by default.
    subprocess.run(
        ["strace", "-f", "-qq", "-s", "512", "-o", str(raw), *argv],
        cwd=HERE,
        env=SUPERVISOR_ENV,
        capture_output=True,
        text=True,
        timeout=900,
        check=False,
    )
    summary = OUT / f"census-{name}-strace-c.txt"
    subprocess.run(
        ["strace", "-f", "-c", "-s", "512", "-o", str(summary), *argv],
        cwd=HERE,
        env=SUPERVISOR_ENV,
        capture_output=True,
        text=True,
        timeout=900,
        check=False,
    )
    return write_census(OUT / f"census-{name}.txt", raw, node, name, scenario, summary)


LINE = re.compile(r"^(\d+)\s+(.*)$")
RESUMED = re.compile(r"^<\.\.\. (\w+) resumed>(.*)$")
CALL = re.compile(r"^(\w+)\((.*)$")
TAIL = re.compile(r"\) += (.*)$")
SPAWN = {"clone", "clone3", "fork", "vfork"}
EXEC = {"execve", "execveat"}


def parse_census(raw: Path) -> dict:
    """Pairs each strace call with its return and returns the view's tree."""
    calls = []
    pending: dict[tuple[int, str], str] = {}
    for line in raw.read_text(encoding="utf-8", errors="replace").splitlines():
        match = LINE.match(line)
        if not match:
            continue
        pid, rest = int(match.group(1)), match.group(2)
        resumed = RESUMED.match(rest)
        if resumed:
            name, tail = resumed.group(1), resumed.group(2)
            rest = pending.pop((pid, name), "") + rest
        else:
            call = CALL.match(rest)
            if not call:
                continue
            if "<unfinished" in rest:
                pending[(pid, call.group(1))] = rest.split("<unfinished")[0]
                continue
            name, tail = call.group(1), rest
        ret = TAIL.search(tail)
        if ret is None:
            continue
        parts = ret.group(1).split()
        value = parts[0] if parts else "?"
        errno = parts[1] if len(parts) > 1 and parts[1].startswith("E") else None
        calls.append(
            {"pid": pid, "name": name, "ret": value, "errno": errno, "text": rest}
        )
    # strace prints execveat's argv as a pointer, so the view is the process that
    # runs AT_EMPTY_PATH: the driver never execs by descriptor.
    view = next(
        (c["pid"] for c in calls if c["name"] in EXEC and "AT_EMPTY_PATH" in c["text"]),
        None,
    )
    tree = {view} if view is not None else set()
    for c in calls:
        if (
            c["name"] in SPAWN
            and c["pid"] in tree
            and c["ret"].isdigit()
            and int(c["ret"]) > 0
        ):
            tree.add(int(c["ret"]))
    return {
        "calls": [c for c in calls if c["pid"] in tree],
        "view": view,
        "tree": tree,
        "all": len(calls),
    }


def write_census(
    out: Path, raw: Path, node: Path, name: str, scenario: str, summary: Path
) -> str:
    tree = parse_census(raw)
    counts: Counter[str] = Counter()
    errors: dict[str, Counter[str]] = defaultdict(Counter)
    execs: list[str] = []
    for call in tree["calls"]:
        counts[call["name"]] += 1
        if call["errno"]:
            errors[call["name"]][call["errno"]] += 1
        if call["name"] in EXEC and call["pid"] != tree["view"]:
            execs.append(call["text"][:160])
    lines = [
        f"census: {name} (scenario {scenario}, node {node.parent.parent.name})",
        f"view pid {tree['view']}: {len(tree['tree'])} processes or threads in the view tree",
        f"{len(tree['calls'])} calls from the view tree (of {tree['all']} in the whole strace log)",
        "",
        f"{'syscall':<24}{'calls':>8}  failed (errno: count)",
    ]
    for syscall, count in counts.most_common():
        failed = (
            ", ".join(f"{errno}: {n}" for errno, n in errors[syscall].most_common())
            or "-"
        )
        flag = "  <- refused or failed" if errors[syscall] else ""
        lines.append(f"{syscall:<24}{count:>8}  {failed}{flag}")
    lines += ["", "exec calls by a child of the view (esbuild, helpers):"]
    lines += [f"  {text}" for text in execs] or ["  none"]
    lines += ["", "whole strace -f -c log, driver and client included:"]
    lines += (
        summary.read_text(encoding="utf-8", errors="replace").splitlines()[:40]
        if summary.exists()
        else ["  missing"]
    )
    out.write_text("\n".join(lines) + "\n", encoding="utf-8")
    return out.name


# ---- main --------------------------------------------------------------------------


def bench_summary_only() -> int:
    """`--bench-summary`: the bench's summary and checks, recomputed from the saved
    repetitions in out/bench/results.jsonl (no measurement). The host load is the
    one the full run recorded in its log."""
    records = [
        json.loads(line)
        for line in (OUT / "bench" / "results.jsonl")
        .read_text(encoding="utf-8")
        .splitlines()
    ]
    # The console log of the full bench is optional: without it the load line is the
    # current load average (a note says so), and the summary is still recomputed.
    log_path = OUT / "run-bench-full.txt"
    log = (
        log_path.read_text(encoding="utf-8", errors="replace")
        if log_path.exists()
        else ""
    )
    if not log:
        print(
            "note: out/run-bench-full.txt is missing; the load line is the current load"
        )
    found = re.search(r"bench \(load average ([\d.]+) ([\d.]+) ([\d.]+)\)", log)
    load = (
        (float(found.group(1)), float(found.group(2)), float(found.group(3)))
        if found
        else os.getloadavg()
    )
    summary, verdict = summarize_bench(records, load)
    (OUT / "bench" / "summary.md").write_text(summary, encoding="utf-8")
    results: list[Result] = []
    bench_checks(verdict, results)
    print(summary)
    coalesce_text = coalesce_summary_only(results)
    if coalesce_text is not None:
        print(coalesce_text)
    for label, ok, detail in results:
        print(f"  {'PASS' if ok else 'FAIL'}  {label}  [{detail}]")
    failed = sum(1 for _, ok, _ in results if not ok)
    print(f"\n{len(results) - failed} passed, {failed} failed")
    return 1 if failed else 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument(
        "--census",
        action="store_true",
        help="strace census of the view tree (four scenarios, Node 24)",
    )
    parser.add_argument(
        "--propagation",
        action="store_true",
        help="async-context propagation with real pg (Node 22 and 24)",
    )
    parser.add_argument(
        "--unowned",
        action="store_true",
        help="unowned fraction U/K: quiet with and without Vite, busy (real pg, ws, Vite)",
    )
    parser.add_argument(
        "--bench",
        action="store_true",
        help="hook overhead vs the 15 %% target (ON, OFF, ALS; Node 22 and 24)",
    )
    parser.add_argument(
        "--bench-nodes",
        default="22,24",
        help="Node majors for --bench and --propagation (default 22,24)",
    )
    parser.add_argument(
        "--bench-quick",
        action="store_true",
        help="--bench with 2 repetitions and 2000 units (a smoke run)",
    )
    parser.add_argument(
        "--bench-summary",
        action="store_true",
        help="recompute the bench summary and checks from out/bench/results.jsonl (no measurement)",
    )
    parser.add_argument(
        "--coalesce",
        action="store_true",
        help="pass 4 experiment: coalesced clock reads (on, coalesce, coalesce-f64) on HTTP and ws echo at 1 and 32, "
        "the two-flow attribution test, books closure, and a clock micro-benchmark (about 45 min)",
    )
    args = parser.parse_args()
    if args.bench_summary:
        return bench_summary_only()
    bench_majors = [int(part) for part in args.bench_nodes.split(",")]

    nodes = find_nodes()
    ensure_fixtures(nodes[24])
    OUT.mkdir(exist_ok=True)
    cargo("build", "--manifest-path", str(SHIM_MANIFEST), "--features", "node")
    shim = OUT / "blastit_node_shim.node"
    shutil.copyfile(shim_target_dir() / "debug" / "libblastit_node_shim.so", shim)
    cargo(
        "build",
        "--manifest-path",
        str(SHIM_MANIFEST),
        "--features",
        "spike",
        "--example",
        "spike_driver",
    )
    # A private copy: a long run must not depend on the build tree staying put.
    (OUT / "bin").mkdir(exist_ok=True)
    driver = OUT / "bin" / "spike_driver"
    shutil.copyfile(shim_target_dir() / "debug" / "examples" / "spike_driver", driver)
    driver.chmod(0o755)

    results: list[Result] = []
    print("shim load (threadCpuNs):")
    versions: dict[int, str] = {}
    for major, node in nodes.items():
        reading = shim_load(node, shim)
        print(f"  {reading}")
        loaded = reading.startswith("{") and '"threadCpuNs"' in reading
        expect(
            results,
            f"node {major}: shim loads and threadCpuNs() reads",
            loaded,
            reading,
        )
        versions[major] = json.loads(reading)["node"] if loaded else f"v{major}"

    print("docs probes (what the real artefacts export, Node 24):")
    probes = docs_probes(nodes[24])
    (OUT / "docs-probes.json").write_text(
        json.dumps(probes, indent=2) + "\n", encoding="utf-8"
    )
    for label, text in probes.items():
        print(f"  {label}: {text}")

    for major, node in nodes.items():
        tag_version = versions[major]
        # pass 1: sveltekit, hono and ws, unchanged
        for fixture, scenario in (
            ("sveltekit", "http"),
            ("hono", "http"),
            ("ws", "ws"),
        ):
            scratch = OUT / f"node-{major}" / fixture
            marker = new_marker(scratch)
            proc = run_driver(
                driver_argv(
                    driver, node, shim, scratch, scenario, entry=ENTRIES[fixture]
                ),
                scratch,
            )
            tag = f"{tag_version} {fixture}"
            if proc.returncode != 0:
                expect(
                    results,
                    f"{tag}: driver {scenario} scenario",
                    False,
                    proc.stderr.strip()[-400:],
                )
                continue
            expect(results, f"{tag}: driver {scenario} scenario", True)
            report = json.loads(proc.stdout)
            expect(
                results,
                f"{tag}: no credential in the driver's output",
                marker not in proc.stdout,
            )
            if scenario == "http":
                bodies = " ".join(
                    str(request.get("body", "")) for request in report["requests"]
                )
                expect(
                    results,
                    f"{tag}: no credential in any response body",
                    marker not in bodies,
                )
                check_pass1_http(
                    tag,
                    fixture,
                    report,
                    marker,
                    report["database_url_in_view_env"],
                    results,
                )
            else:
                check_ws(tag, report, results)

        # pass 2 and 3: Vite dev, a real edit of Hot.svelte, and an HMR update to a real ws client
        scratch = OUT / f"node-{major}" / "sveltekit-dev"
        marker = new_marker(scratch)
        (FIXTURES / "sveltekit" / ".env").write_text(
            f"DEV_SECRET={marker}\n", encoding="utf-8"
        )
        (FIXTURES / "sveltekit" / ".env").chmod(0o600)
        proc = run_driver(
            driver_argv(
                driver, node, shim, scratch, "dev", vite_root=FIXTURES / "sveltekit"
            ),
            scratch,
        )
        tag = f"{tag_version} vite-dev"
        if proc.returncode != 0:
            expect(
                results,
                f"{tag}: driver dev scenario",
                False,
                proc.stderr.strip()[-600:],
            )
        else:
            expect(results, f"{tag}: driver dev scenario", True)
            check_dev(tag, json.loads(proc.stdout), marker, results)

        # the docs' handler recipes, through the facades
        for fixture, target, label in (
            ("react-router", "/", "react-router (docs recipe)"),
            ("hono-node", "/hello", "hono via @hono/node-server"),
        ):
            scratch = OUT / f"node-{major}" / fixture
            new_marker(scratch)
            proc = run_driver(
                driver_argv(
                    driver,
                    node,
                    shim,
                    scratch,
                    "get",
                    entry=ENTRIES[fixture],
                    target=target,
                ),
                scratch,
            )
            tag = f"{tag_version} {label}"
            if proc.returncode != 0:
                expect(
                    results, f"{tag}: GET {target}", False, proc.stderr.strip()[-600:]
                )
                continue
            reply = json.loads(proc.stdout)["requests"][0]
            if fixture == "react-router":
                ok = reply["status"] == 200 and "<html" in reply["body"].lower()
            else:
                ok = (
                    reply["status"] == 200
                    and reply["body"] == "hello from hono via node-server"
                )
            expect(
                results,
                f"{tag}: GET {target}",
                ok,
                f"status {reply['status']}, {reply['body_len']} bytes",
            )

    if args.census:
        print("census (Node 24, view tree only):")
        for name, (fixture, scenario) in CENSUS.items():
            print(f"  {census(driver, nodes[24], shim, name, fixture, scenario)}")

    needs_postgres = args.propagation or args.unowned or args.bench or args.coalesce
    if needs_postgres:
        ensure_postgres()
        print(f"postgres: {pg_version()} on {PG_SOCKET_DIR}/.s.PGSQL.5432")
    try:
        if args.propagation:
            for major in bench_majors:
                print(f"propagation, node {major}:")
                rows = propagation_run(driver, nodes[major], shim, major, results)
                for row in rows:
                    print(
                        f"  {row['primitive']:<62} created {row['created_in']:<12} observed {row['observed_in']}"
                    )

        if args.unowned:
            print("unowned fraction (30 s windows, Node 24):")
            unowned_records = []
            for name, scenario in (
                ("quiet-entry", "idle-entry"),
                ("quiet-vite", "idle-vite"),
                ("busy-vite-pg-ws", "load"),
            ):
                record = unowned_run(driver, nodes[24], shim, name, scenario, results)
                if record is not None:
                    unowned_records.append(record)
                    print(
                        f"  {name}: K {record['K_tree_cpu_ns'] / 1e9:.2f} s, U/K {record['U_over_K'] * 100:.1f} %, "
                        f"unowned/main {record['unowned_over_main'] * 100:.1f} %"
                    )
            (OUT / "unowned").mkdir(parents=True, exist_ok=True)
            (OUT / "unowned" / "summary.md").write_text(
                write_unowned(unowned_records), encoding="utf-8"
            )
            (OUT / "unowned" / "records.json").write_text(
                json.dumps(unowned_records, indent=2) + "\n", encoding="utf-8"
            )

        if args.bench:
            load = os.getloadavg()
            print(f"bench (load average {load[0]:.2f} {load[1]:.2f} {load[2]:.2f}):")
            records = bench_matrix(driver, nodes, shim, bench_majors, quick=False)
            summary, verdict = summarize_bench(records, load)
            (OUT / "bench" / "summary.md").write_text(summary, encoding="utf-8")
            print(summary)
            bench_checks(verdict, results)
        elif args.bench_quick:
            load = os.getloadavg()
            records = bench_matrix(driver, nodes, shim, bench_majors, quick=True)
            summary, verdict = summarize_bench(records, load)
            (OUT / "bench" / "summary-quick.md").write_text(summary, encoding="utf-8")
            print(summary)
            bench_checks(verdict, results)
        if args.coalesce:
            coalesce_run(driver, nodes, shim, bench_majors, results)
    finally:
        if needs_postgres:
            stop_postgres()

    print("\nchecks:")
    failed = 0
    for label, ok, detail in results:
        failed += 0 if ok else 1
        suffix = f"  [{detail}]" if detail and not ok else ""
        print(f"  {'PASS' if ok else 'FAIL'}  {label}{suffix}")
    print(f"\n{len(results) - failed} passed, {failed} failed")
    return 1 if failed else 0


if __name__ == "__main__":
    raise SystemExit(main())
