#!/usr/bin/env bash
# Installs one built wheel into a bare CPython image and proves it is the
# artifact the release claims (nodes MB.3.18, MB.42.3.3).
#
#   docker run --rm -v "$PWD/dist:/dist:ro" -v "$PWD:/src:ro" \
#       python:3.13-slim bash /src/scripts/wheel-smoke.sh /dist/blastit-*.whl
#
# Nothing else is installed: no Rust, no PHP, no uvicorn. What is proved:
#
#   1. the wheel installs into *this* interpreter at all — `py3-none-*` is the
#      promise that one artifact serves CPython 3.12, 3.13 and 3.14, so the same
#      file is installed in each of those images and answers from each;
#   1a. `blastit --version` answers, and `--help` prints the usage the binary
#      ships (`blastit` became a `py3-none` wheel in `MB.42.3.3`, so the version
#      line is what proves the console script reaches the repacked binary);
#   1b. the two console scripts design §6.1 names exist and are executable:
#      `blastit` and `blastit-lsp` (which had no entry point at all before the
#      repack) — a `bindings = "bin"` wheel shipped none;
#   1c. the embedded `blastit/_bin/blastit` carries no removed test seam
#      (`MB.3.67`): the wheel is the release artifact a `pip install blastit`
#      gets, so the file `pip` installed is measured for the removed seam names
#      exactly as `scripts/build-standalone.sh` measures the archive's binary;
#   2. `blastit/_bin/` holds exactly one program: `_bin/blastit` is it, it is
#      executable, and no second one travels beside it — the credentials-holding
#      role is that same file as `--role=dbproxy`, so a wheel that also ships a
#      second binary is an image nobody builds (§2.2, §4);
#   3. one static route is served (`200` with `Cache-Control: no-cache`) and an
#      unmatched path is Blastit's own `404` — with no WSGI route and no
#      interpreter in the manifest, so nothing here depends on Python *inside*
#      the app, only on the interpreter that loaded the package;
#   4. the Node view addon `libblastit_node-<arch>-<libc>.node` travels beside
#      `_bin/blastit` (`ADR-0018` §4), which `blastit dev` needs for an
#      `entrypoint node` view. When a `node` >= 22 is on PATH (or `BLASTIT_NODE`),
#      an `entrypoint node` project is served through the installed `blastit dev`
#      and answers `200` with its body. Without one the serve is skipped with a
#      line saying so; `--require-node` (or `WHEEL_SMOKE_REQUIRE_NODE=1`) makes
#      that skip a failure, for the legs that carry Node.
#
# `scripts/wheel-drive.sh` is the companion that drives `blastit check` and
# `blastit-lsp`; this script stops at the serving proof so the CI legs that only
# need "the wheel works here" stay short.
#
# Usage: scripts/wheel-smoke.sh [--python PATH] [--require-node] WHEEL [WHEEL...]
#
# `--python` names the interpreter to install into, for a leg whose CPython is not
# the image's own: the musllinux legs build against a `uv python install` musl
# CPython inside an Alpine container, where there is no image to `docker run`.
set -euo pipefail

python=""
require_node=${WHEEL_SMOKE_REQUIRE_NODE:-}
while [ "$#" -gt 0 ] && [ "${1#--}" != "$1" ]; do
    case "$1" in
        --python)
            python=${2:?--python requires an interpreter}
            shift 2
            ;;
        --require-node)
            require_node=1
            shift
            ;;
        *)
            echo "usage: $0 [--python PATH] [--require-node] WHEEL [WHEEL...]" >&2
            exit 2
            ;;
    esac
done
if [ "$#" -eq 0 ]; then
    echo "usage: $0 [--python PATH] [--require-node] WHEEL [WHEEL...]" >&2
    exit 2
fi
if [ -z "$python" ]; then
    python=$(command -v python3 || command -v python)
fi
version=$("$python" -c 'import sys; print("%d.%d" % sys.version_info[:2])')
echo "wheel-smoke: CPython $version"

# A `py3-none` wheel installs anywhere CPython 3 does; a `cp3NN` wheel (a
# developer build straight out of `maturin`, before the repack) is only valid for
# its own minor. Both are accepted, and nothing else is: `pip` would refuse the
# install, and this script must refuse it first, with a sentence.
for wheel in "$@"; do
    case "$wheel" in
        *-py3-none-*) ;;
        *-cp"${version//./}"-*) ;;
        *)
            echo "error: $wheel is neither a py3-none wheel nor a cp${version//./} wheel for CPython $version" >&2
            exit 1
            ;;
    esac
done

# `uv` when it is there (an interpreter `uv python install` fetched has no pip of
# its own), pip otherwise. Either way the wheel comes from `dist/`, never a
# cache: a rebuilt wheel at the same version must be the one that runs.
if command -v uv >/dev/null 2>&1; then
    # `--break-system-packages`: the interpreter on a bare leg *is* the target
    # (`uv python install` marks its own builds externally managed, and the
    # image's system CPython is the same idea), and this is a throwaway leg.
    uv pip install --no-cache --quiet --break-system-packages --python "$python" "$@" >/dev/null
else
    "$python" -m pip install --no-cache-dir --disable-pip-version-check "$@" >/dev/null
fi
echo "wheel-smoke: installed $*"

# 1. The package imports and its binary answers.
"$python" -c 'import blastit; print("wheel-smoke: import blastit ok")'
# The console scripts land beside the interpreter that installed them: a uv-managed
# CPython (the musl legs) does not put its `bin/` on `PATH`, and an image's own
# CPython does. Ask both.
bindir="$(dirname "$python")"
for name in blastit blastit-lsp; do
    if [ ! -x "$bindir/$name" ] && ! command -v "$name" >/dev/null 2>&1; then
        echo "error: the wheel installed no \`$name\` console script beside $python" >&2
        echo "  (design §6.1: blastit, blastit-lsp)" >&2
        exit 1
    fi
done
blastit_bin="$bindir/blastit"
if [ ! -x "$blastit_bin" ]; then
    blastit_bin=$(command -v blastit)
fi
echo "wheel-smoke: console scripts on PATH: blastit, blastit-lsp"

# 1a. `--version` and `--help` come from the binary the repack put in
# `blastit/_bin/`; a wheel whose console script cannot find it dies here.
version_line=$("$blastit_bin" --version)
printf '%s\n' "$version_line" | grep -q '^blastit ' || {
    echo "error: blastit --version printed no version line" >&2
    printf '%s\n' "$version_line" >&2
    exit 1
}
echo "wheel-smoke: $version_line"
usage=$("$blastit_bin" --help)
printf '%s\n' "$usage" | grep -q "stage 0" || {
    echo "error: blastit --help did not print the usage an installed wheel answers with" >&2
    printf '%s\n' "$usage" >&2
    exit 1
}
echo "wheel-smoke: blastit --help ok"

# 1b/1c. The installed binary carries no removed test seam (`MB.3.67`) and is
# executable — `pip` drops the wheel's modes, so the repack's 0755 is what makes
# this true, and a `_bin/blastit` installed 0644 would be a wheel that cannot run.
binary=$("$python" - <<'PY'
import pathlib
import blastit

print(pathlib.Path(blastit.__file__).parent / "_bin" / "blastit")
PY
)
if [ ! -x "$binary" ]; then
    echo "error: $binary is missing or not executable: the wheel's binary did not" >&2
    echo "  travel at blastit/_bin/blastit with mode 0755" >&2
    exit 1
fi
for seam in BLASTIT_TEST_SWAP_POINT BLASTIT_TEST_RELOAD_FAULT BLASTIT_TEST_RELOAD_PAUSE; do
    if grep -a -q -F -- "$seam" "$binary"; then
        echo "error: $binary carries the removed test seam $seam: a wheel that ships a" >&2
        echo "  binary an environment variable can pause or fault is a denial-of-service" >&2
        echo "  surface; the name was deleted from the source and must not come back" >&2
        exit 1
    fi
done
echo "wheel-smoke: $binary carries no removed test seam"

# 2. `_bin/` holds exactly the wheel's payload: the one program `blastit` (every
# role, the credentials-holding one as `--role=dbproxy`), `blastit-lsp` and the
# shims. An exact allow-list, not "no `blastit-dbproxy`": a third program a
# staged `_bin/` carried would otherwise install unnoticed.
bin_dir=$("$python" - <<'PY'
import pathlib
import blastit

print(pathlib.Path(blastit.__file__).parent / "_bin")
PY
)
strays=$("$python" - "$bin_dir" <<'PY'
import pathlib
import sys

allowed = {"blastit", "blastit-lsp"}
strays = [
    path.name
    for path in sorted(pathlib.Path(sys.argv[1]).iterdir())
    if path.name not in allowed
    and not (
        path.name.startswith(("libblastit_py", "libblastit_php"))
        and path.name.endswith(".so")
    )
    and not (path.name.startswith("libblastit_node-") and path.name.endswith(".node"))
]
print(", ".join(strays))
PY
)
if [ -n "$strays" ]; then
    echo "error: $bin_dir holds $strays: one ELF runs every role, so \`_bin/\` is" >&2
    echo "  \`blastit\` (--role=dbproxy included), \`blastit-lsp\`, the shims" >&2
    echo "  (\`libblastit_py*.so\`, \`libblastit_php*.so\`) and the Node addon" >&2
    echo "  (\`libblastit_node-*.node\`) and nothing else" >&2
    exit 1
fi
echo "wheel-smoke: $binary is the wheel's only program"

# The Node view addon (`ADR-0018` §4): `blastit dev` loads it from beside the
# binary, so a wheel without it refuses every `entrypoint node` view.
if ! ls "$bin_dir"/libblastit_node-*.node >/dev/null 2>&1; then
    echo "error: $bin_dir holds no libblastit_node-<arch>-<libc>.node: blastit dev refuses" >&2
    echo "  an entrypoint node view without the Node view addon beside _bin/blastit" >&2
    exit 1
fi
echo "wheel-smoke: the Node view addon travels beside _bin/blastit"

# 3. One static route, and a 404 that is Blastit's own.
work=$(mktemp -d "${TMPDIR:-/tmp}/blastit-wheel-smoke.XXXXXX")
pid=""
cleanup() {
    local rc=$?
    set +e
    if [ -n "$pid" ]; then kill -TERM "$pid" 2>/dev/null; wait "$pid" 2>/dev/null; fi
    rm -rf "$work"
    exit "$rc"
}
trap cleanup EXIT

mkdir -p "$work/site"
printf 'hello from the %s wheel\n' "$version" > "$work/site/index.html"
cat > "$work/Blastfile" <<'BLASTFILE'
static "/" {
    root "site"
}
BLASTFILE

BLASTIT_MANIFEST="$work/Blastfile" "$blastit_bin" dev --port 18700 \
    > "$work/dev.log" 2>&1 &
pid=$!
for _ in $(seq 1 100); do
    if "$python" -c '
import socket, sys
s = socket.socket()
s.settimeout(0.25)
try:
    s.connect(("127.0.0.1", 18700))
except OSError:
    sys.exit(1)
finally:
    s.close()
'; then
        break
    fi
    if ! kill -0 "$pid" 2>/dev/null; then
        echo "error: blastit dev exited before it answered on 18700" >&2
        cat "$work/dev.log" >&2
        exit 1
    fi
    sleep 0.2
done

"$python" - "$work" <<'PY'
import sys
import urllib.error
import urllib.request

base = "http://127.0.0.1:18700"
problems = []

with urllib.request.urlopen(base + "/", timeout=5) as response:
    body = response.read().decode()
    cache = response.headers.get("Cache-Control", "")
    if response.status != 200:
        problems.append(f"/ wanted 200, got {response.status}")
    if "no-cache" not in cache:
        problems.append(f"/ wanted Cache-Control: no-cache, got {cache!r}")
    if "hello from the" not in body:
        problems.append(f"/ body is {body!r}")

# Blastit's own 404 (no route matches), not the server's.
try:
    urllib.request.urlopen(base + "/no-such-path", timeout=5)
    problems.append("/no-such-path answered 200")
except urllib.error.HTTPError as error:
    if error.code != 404:
        problems.append(f"/no-such-path wanted 404, got {error.code}")

if problems:
    for problem in problems:
        print(f"FAIL {problem}", file=sys.stderr)
    sys.exit(1)
print("wheel-smoke: 200 /, 404 /no-such-path")
PY

# 4. An `entrypoint node` view, served by the installed `blastit dev`. The addon is
# the wheel's own (checked above); the `node` that loads it is the host's, so an
# image without Node 22 skips this, unless `--require-node` makes the skip fail.
node_bin=${BLASTIT_NODE:-$(command -v node || true)}
node_major=0
if [ -n "$node_bin" ] && [ -x "$node_bin" ]; then
    node_major=$("$node_bin" -p 'Number(process.versions.node.split(".")[0])' 2>/dev/null || echo 0)
fi
if [ "$node_major" -lt 22 ]; then
    if [ -n "$require_node" ]; then
        echo "error: node >= 22 is not on PATH or in BLASTIT_NODE, and --require-node was given" >&2
        exit 1
    fi
    echo "wheel-smoke: skipped: node >= 22 not on PATH (or BLASTIT_NODE); the Node view was not served"
else
    # The static proof above is done: stop its `blastit dev`, then serve the Node
    # view on a free port of its own.
    kill -TERM "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
    node_port=$("$python" -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')
    mkdir -p "$work/node"
    cat > "$work/node/Blastfile" <<'BLASTFILE'
app "site"

entrypoint node "handler.mjs"

view site GET "/*" {
}
BLASTFILE
    cat > "$work/node/handler.mjs" <<'HANDLER'
export function handler(req, res) {
    res.writeHead(200, { "content-type": "text/plain" });
    res.end("hello from the wheel\n");
}
HANDLER
    BLASTIT_MANIFEST="$work/node/Blastfile" "$blastit_bin" dev --port "$node_port" --no-reload \
        > "$work/node-dev.log" 2>&1 &
    pid=$!
    "$python" - "$node_port" <<'PY' || { cat "$work/node-dev.log" >&2; exit 1; }
import sys
import time
import urllib.error
import urllib.request

url = f"http://127.0.0.1:{sys.argv[1]}/"
deadline = time.monotonic() + 60
while True:
    try:
        with urllib.request.urlopen(url, timeout=5) as response:
            status, body = response.status, response.read().decode()
        break
    except urllib.error.HTTPError as error:
        print(f"FAIL / answered {error.code}, wanted 200", file=sys.stderr)
        sys.exit(1)
    except OSError:
        if time.monotonic() > deadline:
            print("FAIL / never answered on the Node view's port", file=sys.stderr)
            sys.exit(1)
        time.sleep(0.25)
if status != 200 or "hello from the wheel" not in body:
    print(f"FAIL / wanted 200 with the hello body, got {status} {body!r}", file=sys.stderr)
    sys.exit(1)
print(f"wheel-smoke: entrypoint node served {status} / from the installed wheel")
PY
fi

echo "wheel-smoke: $version wheel ok"
