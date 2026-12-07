#!/usr/bin/env bash
# Builds the wheel a project installs with `pip install blastit` / `uv add blastit`.
#
# Two artifacts, in this order:
#
#   1. the universal `blastit` binary (`bindings = "bin"`), which is the program
#      the wheel's console script `exec`s — and the one image every role is: the
#      credentials-holding role is that same binary as `--role=dbproxy` (§2.2,
#      §4). It links no `libpython` and no `libphp`: stage 1 `dlopen`s a
#      per-minor shim and a host `libphp`.
#   2. `python/blastit/*.py`, the pure-stdlib package that ships with it.
#
# `MB.42.3` repacks this into the published `py3-none-*` layout, moving the
# binary and the shims under `blastit/_bin/`.
#
# Stage two (`MB.42.3.3`, design §6.1): `maturin build --bindings bin` writes
# `blastit-<ver>-cp3NN-cp3NN-<platform>.whl`, and
# `scripts/repack_universal_wheel.py` turns it into
# `blastit-<ver>-py3-none-<platform>.whl` — the binary out of `.data/scripts/`
# into `blastit/_bin/blastit`, `blastit-lsp` and the shims added beside it,
# `Root-Is-Purelib: false`, the `py3-none` tag, the three console scripts, and a
# fresh `RECORD`. One artifact then serves every minor the selected channel
# declares (`--channel stable|nightly`).
#
# The shims the wheel carries are staged in `$BLOB_DIR` (`--blobs`, default
# `target/wheel-blobs`):
#
#   * the four PHP shims come from `target/php-sapi` (a distro build — only a
#     distro has `php_config.h`), and they are the *only* embedded ELFs whose
#     floor is not this image's: `check-portable-elf.sh --max-glibc` measures
#     each one against the wheel's floor before it travels;
#   * `blastit-lsp` and the per-minor CPython shims are compiled **inside** the
#     manylinux image, because they must meet the `2_28` floor the wheel claims
#     (built on a developer host they need `GLIBC_2.34`).
#   * the Node view addon `libblastit_node-<arch>-<libc>.node` (`make
#     node-shim-release`, `ADR-0018` §4) is staged for the wheel's own `(arch,
#     libc)` on both paths, in the same image as `blastit-lsp` on the manylinux
#     path. `blastit dev` loads it from beside `_bin/blastit`, so a wheel without
#     it refuses every `entrypoint node` view; it is required, not optional.
#
# Which CPython minors those are is `packaging/languages.tsv`'s answer, read
# through its one loader (`packaging/languages.sh --py-minors --channel
# stable|nightly`, newest first) here and inside the builder image alike. A minor
# added to the table is a shim in every wheel of that channel, so a wheel cannot
# stage a subset and leave a declared host to `Connection reset by peer` when a
# WSGI view boots.
#
# `--require-shims py|all` fails closed when the staged set is incomplete (the
# release legs pass `all`: six shims, design §6.1), and every `make py-sapi` below
# also passes `PY_SAPI_REQUIRE_ALL=1`: a declared minor whose interpreter the image
# or host does not carry stops the build, naming that minor, instead of staging a
# subset — the silent subset that once shipped a wheel with no shim for a host the
# table declares. A caller that boots the wheel's WSGI path from a bundle passes
# `py` — it needs the CPython shims — and the plain host path passes nothing: that
# wheel is a developer artifact.
#
# Platform tag & glibc floor:
#
#   * `--manylinux 2_28` (or `BLASTIT_MANYLINUX=2_28`, used by `make e2e`) builds
#     the wheel inside `quay.io/pypa/manylinux_2_28_<arch>` and passes
#     `--compatibility manylinux_2_28` to maturin; the finished archive's
#     `*.dist-info/WHEEL` `Tag:` is read back below, so a wheel built on a glibc
#     2.41 developer host still installs on glibc >= 2.28.
#   * Without `--manylinux` (the developer path: offline, no Docker, and inside
#     container builds), both binaries link against the ambient libc and the wheel
#     is the unversioned `linux_<arch>` developer artifact.
#   * The glibc floor is **parsed** from the tag, never prefix-stripped
#     (`MB.42.13`). maturin 1.16 tags a `bindings = "bin"` wheel
#     `manylinux_2_39_x86_64`, so `${tag#manylinux_}` is `2_39_x86_64` — not a
#     `<major>_<minor>` — and the floor parser refused the build, blaming the
#     shim it had just measured. `manylinux_floor` keeps the first two numeric
#     components and ignores a trailing `_<arch>` / `_<arch>_<libc>` suffix;
#     `--manylinux` and `BLASTIT_WHEEL_MAX_GLIBC` win over it, and a platform it
#     cannot read stops the build naming that platform.
#
# **One platform tag, from one place (`MB.3.58`).** A tag reaches maturin through
# exactly one route: `--compatibility` here (this script enters
# `quay.io/pypa/manylinux_<tag>_<arch>` itself and invokes maturin directly), or
# `maturin-action`'s `manylinux:` input, which names the container maturin runs
# in. Supplying both — as `.github/actions/build-wheel` did — makes maturin see
# two platform tags and it refuses the build (`Expected only one platform tag but
# found 2`). So this script refuses `--compatibility` from its caller when
# `--manylinux` already chose one.
#
# Usage: scripts/build-wheel.sh [--manylinux 2_28] [--channel stable|nightly]
#                               [extra arguments for `maturin build`]
#
# The README is rewritten to absolute links for the duration of the build and
# restored afterwards (see the `trap` below), so the tree is unchanged when this
# exits, successfully or not.
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
cd "$root"

manylinux_ver="${BLASTIT_MANYLINUX:-}"
out_dir="dist"
extra_args=()
requested_interp=""
blob_dir="${BLASTIT_WHEEL_BLOBS:-}"
require_shims="${BLASTIT_WHEEL_REQUIRE_SHIMS:-}"
shims_from="${BLASTIT_WHEEL_SHIMS_FROM:-}"
# The release channel whose declared CPython minors get a shim (`MB.75`): the
# same selector every other builder takes, from the same variable.
channel="${BLASTIT_LANGUAGES_CHANNEL:-stable}"
# The glibc floor a wheel claims, derived from its platform (`MB.42.13`).
#
# A maturin `bindings = "bin"` wheel is tagged `manylinux_2_39_x86_64`, so the
# floor is the tag's first two numeric components; a trailing `_<arch>` (or a
# newer pip's `_<arch>_<libc>`) is not part of it. Stripping the `manylinux_`
# prefix instead handed `2_39_x86_64` to `--max-glibc`, which refused it and made
# the message blame the shim that had just been measured.
#
# `--manylinux` wins (it chose the tag), then `BLASTIT_WHEEL_MAX_GLIBC`. A
# platform this cannot read is an error naming that platform: a wheel whose glibc
# floor nothing can state must not be built.
manylinux_floor() {
    local platform=$1
    if [[ -n $manylinux_ver ]]; then
        printf '%s\n' "$manylinux_ver"
        return 0
    fi
    if [[ -n ${BLASTIT_WHEEL_MAX_GLIBC:-} ]]; then
        printf '%s\n' "$BLASTIT_WHEEL_MAX_GLIBC"
        return 0
    fi
    if [[ $platform =~ ^manylinux_([0-9]+)_([0-9]+)(_[A-Za-z0-9_]+)?$ ]]; then
        printf '%s\n' "${BASH_REMATCH[1]}_${BASH_REMATCH[2]}"
        return 0
    fi
    case "$platform" in
        musllinux_*)
            echo "error: platform '$platform' is musllinux: it names a musl version, not a glibc floor" >&2
            ;;
        *)
            echo "error: cannot derive a glibc floor from platform '$platform' (want manylinux_<major>_<minor>_<arch>); pass --manylinux 2_28" >&2
            ;;
    esac
    return 1
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        --manylinux)
            manylinux_ver=${2:?--manylinux requires a version such as 2_28}
            shift 2
            ;;
        --manylinux=*)
            manylinux_ver=${1#--manylinux=}
            shift
            ;;
        --blobs)
            blob_dir=${2:?--blobs requires a directory}
            shift 2
            ;;
        --blobs=*)
            blob_dir=${1#--blobs=}
            shift
            ;;
        --require-shims)
            require_shims=${2:?--require-shims requires py or all}
            shift 2
            ;;
        --require-shims=*)
            require_shims=${1#--require-shims=}
            shift
            ;;
        --shims-from)
            shims_from=${2:?--shims-from requires a directory}
            shift 2
            ;;
        --shims-from=*)
            shims_from=${1#--shims-from=}
            shift
            ;;
        --channel)
            channel=${2:?--channel requires stable or nightly}
            shift 2
            ;;
        --channel=*)
            channel=${1#--channel=}
            shift
            ;;
        -o|--out)
            out_dir=${2:?$1 requires an output directory}
            shift 2
            ;;
        --out=*)
            out_dir=${1#--out=}
            shift
            ;;
        -i|--interpreter)
            requested_interp=${2:?$1 requires an interpreter}
            extra_args+=("$1" "$2")
            shift 2
            ;;
        --interpreter=*)
            requested_interp=${1#--interpreter=}
            extra_args+=("$1")
            shift
            ;;
        *)
            extra_args+=("$1")
            shift
            ;;
    esac
done

# The channels `packaging/languages.sh` declares (`BLASTIT_LANGUAGES_CHANNELS`): a
# channel decides which minors this wheel serves, so an unknown one is a usage
# error here, never a silently stable build.
# shellcheck source=../packaging/languages.sh
source "$root/packaging/languages.sh"
if ! blastit_channel_is_valid "$channel"; then
    echo "error: --channel '$channel' is not one of: ${BLASTIT_LANGUAGES_CHANNELS// /, }" >&2
    exit 2
fi
# The minors this wheel stages shims for: the table's, newest first, from its one
# loader. Derived once, joined to one space-separated line (`make` expands a
# multi-line `PY_MINORS` into extra recipe lines); neither the container block nor
# the musl host path spells a version.
py_minors=$(bash "$root/packaging/languages.sh" --py-minors --channel "$channel" | tr '\n' ' ')
py_minors=${py_minors% }
if [ -z "$py_minors" ]; then
    echo "error: packaging/languages.sh --py-minors --channel $channel named no CPython minor" >&2
    exit 1
fi
# The oldest declared minor (the list is newest first): the `>=` spec the host
# probe asks uv for, and the minor this build assumes when nothing on the host can
# be probed.
py_floor=${py_minors##* }

# The minors a `make py-sapi` builds: the selected channel's list, or a caller's
# `PY_MINORS` when it restates that same set. The set must match — order does not
# matter, because `scripts/build-musl-wheel.sh` passes `packaging/languages.tsv`'s
# order — since a narrower list would override `--channel nightly` and stage the
# subset this build exists to stop; a differing set is a usage error. The result is
# one space-separated line either way: a raw multi-line value makes `make` expand
# it into extra recipe lines (`/bin/sh: -c: syntax error`).
requested_py_minors() {
    local channel_name=$1 declared=$2 normalised minor dropped="" added=""
    if [ -z "${PY_MINORS:-}" ]; then
        printf '%s\n' "$declared"
        return 0
    fi
    normalised=$(printf '%s\n' "$PY_MINORS" | tr '\n' ' ')
    normalised=${normalised% }
    for minor in $declared; do
        case " $normalised " in
            *" $minor "*) ;;
            *) dropped="$dropped $minor" ;;
        esac
    done
    for minor in $normalised; do
        case " $declared " in
            *" $minor "*) ;;
            *) added="$added $minor" ;;
        esac
    done
    if [ -n "$dropped$added" ]; then
        echo "error: PY_MINORS='$normalised' would drop:${dropped:- none} and add:${added:- none}" >&2
        echo "  a $channel_name build stages $declared; forward --channel $channel_name instead of narrowing PY_MINORS" >&2
        return 2
    fi
    printf '%s\n' "$normalised"
}

# The staged `blastit/_bin/` payload for the repack: `blastit-lsp` and the shims.
blob_dir=${blob_dir:-target/wheel-blobs}
install -d -m 0755 "$blob_dir"
blob_abs=$(cd "$blob_dir" && pwd)
rm -f "$blob_abs"/blastit-lsp "$blob_abs"/libblastit_*.so "$blob_abs"/libblastit_node-*.node

case "$require_shims" in
    ""|none|py|all) ;;
    *)
        echo "error: --require-shims takes py or all, not '$require_shims'" >&2
        exit 2
        ;;
esac

# A wheel carries the shims of **its own** `(arch, libc)`: stage 1 `dlopen`s
# them, so another target's library is a foreign ABI, not a spare.
stage_shims() {
    local want_arch=$1 want_libc=$2 dir shim staged=0
    for dir in target/py-sapi target/php-sapi; do
        [ -d "$dir" ] || continue
        for shim in "$dir"/libblastit_*"-$want_arch-$want_libc".so; do
            [ -f "$shim" ] || continue
            install -m 0755 "$shim" "$blob_abs/"
            staged=$((staged + 1))
        done
    done
    echo "build-wheel: staged $staged shim(s) from this host for $want_arch-$want_libc"
}

# Every embedded ELF meets the wheel's floor, or this wheel is not shippable: a
# `manylinux_2_28` tag on a file that needs 2.34 is a lie `pip` cannot detect. The
# Node addon is measured with the shims: it is an ELF `pip` installs too.
check_blob_floors() {
    local floor=$1 shim
    [ -n "$floor" ] || return 0
    for shim in "$blob_abs"/*.so "$blob_abs"/*.node; do
        [ -f "$shim" ] || continue
        scripts/check-portable-elf.sh --max-glibc "$floor" "$shim" >/dev/null || {
            echo "error: $(basename "$shim") outgrew the wheel's glibc floor ($floor)" >&2
            echo "  build it inside the builder image (\`make py-sapi\` / \`make node-shim-release\` there, whose glibc is the floor this wheel claims)" >&2
            exit 1
        }
    done
}

# `ADR-0018` §4: a wheel carries the Node view addon of its own `(arch, libc)`, and
# `blastit dev` refuses an `entrypoint node` view without it beside `_bin/blastit`.
# Both paths build it with `make node-shim-release` and install it at 0644 — it is
# `dlopen`ed by the host's node, never executed.
assert_node_shim() {
    local want_arch=$1 want_libc=$2 addon="libblastit_node-$1-$2.node"
    if [ ! -f "$blob_abs/$addon" ]; then
        echo "error: $addon is not staged in $blob_abs: a wheel must carry the Node view addon for its own target" >&2
        echo "  build it: make node-shim-release NODE_SHIM_ARCH=$want_arch NODE_SHIM_LIBC=$want_libc" >&2
        exit 1
    fi
}

assert_shims() {
    # `py` counts the *CPython* shims and `all` the design's six: a count over
    # every `libblastit_*.so` let two PHP shims satisfy `--require-shims py`
    # (review of `MB.42.3.3`), so a wheel that shipped no CPython shim at all
    # still passed.
    local py php
    py=$(find "$blob_abs" -maxdepth 1 -name 'libblastit_py3*.so' | wc -l)
    php=$(find "$blob_abs" -maxdepth 1 -name 'libblastit_php8*.so' | wc -l)
    case "$require_shims" in
        ""|none) return 0 ;;
        py)
            if [ "$py" -lt 2 ]; then
                echo "error: --require-shims py needs 2 CPython shims, $blob_abs holds $py" >&2
                echo "  build them first (\`make py-sapi\`, or let the builder image compile them)" >&2
                exit 1
            fi
            ;;
        all)
            if [ "$py" -lt 2 ] || [ "$php" -lt 4 ]; then
                echo "error: --require-shims all needs 2 CPython + 4 PHP shims, $blob_abs holds $py + $php" >&2
                echo "  PHP shims come from a distro leg (\`make php-sapi\`, or --shims-from a php-sapi artifact); a manylinux/CI build cannot compile them" >&2
                exit 1
            fi
            ;;
    esac
}

# `--shims-from DIR` stages shims a previous job built (the `shim-*` artifacts
# of `php-sapi.yml`, a release leg's `target/php-sapi`): the only way a wheel
# gets its four PHP shims, because no PHP headers exist in the wheel builder.
read_shims() {
    local dir=$1 shim staged=0
    [ -n "$dir" ] || return 0
    [ -d "$dir" ] || { echo "error: --shims-from $dir is not a directory" >&2; exit 2; }
    for shim in "$dir"/*.so; do
        [ -f "$shim" ] || continue
        install -m 0755 "$shim" "$blob_abs/"
        staged=$((staged + 1))
    done
    echo "build-wheel: staged $staged shim(s) from $dir"
}

# `--manylinux` already chose the platform, and the path below passes it to
# maturin as `--compatibility manylinux_<tag>`. A caller that also passed
# `--compatibility` would hand maturin two tags and it refuses the build
# (`MB.3.58`: `Expected only one platform tag but found 2`), after a full compile.
if [[ -n $manylinux_ver ]]; then
    for arg in ${extra_args[@]+"${extra_args[@]}"}; do
        case "$arg" in
            --compatibility|--compatibility=*)
                echo "error: --manylinux $manylinux_ver already sets the platform tag;" >&2
                echo "  do not also pass $arg — maturin refuses two platform tags" >&2
                exit 2
                ;;
        esac
    done
fi

# `MATURIN` overrides how maturin is found: `uvx maturin` by default (nothing to
# install), `maturin` in a build image that already has it on PATH.
maturin=(uvx maturin)
if [[ -n ${MATURIN:-} ]]; then
    read -r -a maturin <<<"$MATURIN"
fi

if command -v uv >/dev/null; then
    link_python=(uv run --no-project python)
elif [[ -n ${PYO3_PYTHON:-} ]]; then
    link_python=("$PYO3_PYTHON")
else
    echo "the README rewrite needs uv or PYO3_PYTHON: install uv, or point PYO3_PYTHON at an interpreter" >&2
    exit 1
fi

# Disk-backed default scratch, like the mutants scratch: /tmp is tmpfs (RAM) on this
# host, and this rewrite copies README.md aside for the duration of the build.
readme=$(mktemp "${TMPDIR:-/var/tmp}/blastit-README.XXXXXX")
cp README.md "$readme"
scratch=$(mktemp -d "${TMPDIR:-/var/tmp}/blastit-wheel.XXXXXX")
restore_readme() {
    cp "$readme" README.md
    rm -f "$readme"
    rm -rf "$scratch"
}
trap restore_readme EXIT
"${link_python[@]}" scripts/readme-absolute-links.py

if [[ -n $manylinux_ver ]]; then
    raw_arch=$(uname -m)
    case "$raw_arch" in
        x86_64|amd64) arch=x86_64 ;;
        aarch64|arm64) arch=aarch64 ;;
        *)
            echo "error: unsupported host architecture '$raw_arch' for --manylinux $manylinux_ver" >&2
            exit 1
            ;;
    esac

    # Match the CPython minor the caller asked for (`--interpreter`, `PYO3_PYTHON`,
    # or uv's default >= the oldest declared minor) so
    # `/opt/python/cp<digits>-cp<digits>/bin/python` inside the manylinux container
    # produces the wheel `e2e/` expects.
    probe_py=${requested_interp:-${PYO3_PYTHON:-}}
    if [[ -n $probe_py ]] && command -v "$probe_py" >/dev/null 2>&1; then
        py_minor=$("$probe_py" -c 'import sys; print(f"{sys.version_info[0]}.{sys.version_info[1]}")')
    elif command -v uv >/dev/null 2>&1; then
        # The host probe is a *preference*, not a requirement: the wheel is
        # compiled inside the manylinux image, which carries one
        # `/opt/python/cp<digits>-cp<digits>` per declared minor whatever the host
        # runs. `uv python find ">=$py_floor"` exits 2 on a runner whose only
        # CPython is older than the floor (`ubuntu-24.04`), and under `set -e`
        # that killed the build before the container started (`MB.49`).
        py_bin=$(uv python find --no-project ">=$py_floor" 2>/dev/null || true)
        if [[ -n $py_bin ]]; then
            py_minor=$("$py_bin" -c 'import sys; print(f"{sys.version_info[0]}.{sys.version_info[1]}")')
        else
            # Named, not silent: the caller asked for a minor (or left it to uv)
            # and is getting the oldest declared one, so a build log says which
            # ran.
            py_minor=$py_floor
            echo "build-wheel: no host CPython >=$py_floor to probe; maturin builds against /opt/python/cp${py_floor//./}-cp${py_floor//./} in the image" >&2
        fi
    else
        py_minor=$py_floor
        echo "build-wheel: no uv and no --interpreter/PYO3_PYTHON; maturin builds against /opt/python/cp${py_floor//./}-cp${py_floor//./} in the image" >&2
    fi
    py_digits=${py_minor//./}
    container_py="/opt/python/cp${py_digits}-cp${py_digits}/bin/python"

    base_image="quay.io/pypa/manylinux_${manylinux_ver}_${arch}"
    builder_image="blastit-manylinux-${manylinux_ver}:${arch}"
    # The PHP shims only a distro can compile (`php_config.h`) travel into the
    # build from this host; `blastit-lsp` and the CPython shims are compiled
    # inside the image below, so their floor is the floor the wheel claims.
    stage_shims "$arch" gnu
    wheel_platform="manylinux_${manylinux_ver}_${arch}"
    if ! docker image inspect "$builder_image" >/dev/null 2>&1; then
        echo "build-wheel: provisioning $builder_image from $base_image (+ clang for bindgen)"
        # The retry is `scripts/dnf-retry.sh` and nowhere else (`MB.74`): the
        # manylinux mirror can serve an index its own metadata does not match
        # while it publishes. `docker build -f -` reads the Dockerfile on stdin,
        # so the helper arrives through a throwaway context inside the already
        # trapped `$scratch` (removed by `restore_readme` on exit).
        builder_ctx=$scratch/builder-context
        mkdir -p "$builder_ctx"
        cp "$root/scripts/dnf-retry.sh" "$builder_ctx/dnf-retry.sh"
        docker build -t "$builder_image" -f - "$builder_ctx" <<DOCKER
FROM ${base_image}
COPY dnf-retry.sh /usr/local/lib/blastit/dnf-retry.sh
RUN bash -euo pipefail -c '. /usr/local/lib/blastit/dnf-retry.sh && dnf_install_retry clang && command -v clang >/dev/null && { dnf clean all || true; }'
DOCKER
    fi

    rustup_home=${RUSTUP_HOME:-$HOME/.rustup}
    cargo_home=${CARGO_HOME:-$HOME/.cargo}
    # Resolve the maturin executable on the host first (it is itself a
    # manylinux_2_17 binary), so the container needs neither network nor a
    # writable uv cache lock.
    "${maturin[@]}" --version >/dev/null
    if [[ ${maturin[0]} != "uvx" ]] && command -v "${maturin[0]}" >/dev/null 2>&1; then
        maturin_bin=$(readlink -f "$(command -v "${maturin[0]}")")
    else
        maturin_bin=$(find "$(uv cache dir)" -name maturin -type f -executable | head -1)
    fi
    if [[ -z $maturin_bin || ! -x $maturin_bin ]]; then
        echo "error: could not locate standalone maturin executable for --manylinux build" >&2
        exit 1
    fi
    mkdir -p "$out_dir" "target/manylinux_${manylinux_ver}"
    install -d -m 0755 python/blastit/_bin
    out_abs=$(cd "$out_dir" && pwd)
    # Clean older wheels from `$out_dir` so an e2e consumer (`e2e/run_packaging.py --wheel`)
    # never sees both an old host `2_39` wheel and the new `manylinux_2_28` wheel.
    rm -f "$out_abs"/blastit-*.whl

    offline_env=(-e CARGO_NET_OFFLINE=false )
    if [[ ${CARGO_NET_OFFLINE:-} == "true" ]]; then
        offline_env=(-e CARGO_NET_OFFLINE=true )
    fi

    docker run --rm \
        -e HOST_UID="$(id -u)" \
        -e HOST_GID="$(id -g)" \
        -e BLOB_DIR=/blobs \
        -e RUSTUP_HOME=/host-rustup \
        -e CARGO_HOME=/tmp/cargo-home \
        -e CARGO_TARGET_DIR="/src/target/manylinux_${manylinux_ver}" \
        "${offline_env[@]}" \
        -v "$root:/src" \
        -v "$out_abs:/wheel-out" \
        -v "$blob_abs:/blobs" \
        -v "$rustup_home:/host-rustup:ro" \
        -v "$cargo_home:/host-cargo:ro" \
        -v "$maturin_bin:/usr/local/bin/maturin:ro" \
        -w /src \
        "$builder_image" \
        bash -euo pipefail -c '
            # `MB.3.63`: cargo extracts `registry/src/<crate>` and
            # `git/checkouts/<dep>` into CARGO_HOME, so CARGO_HOME has to be a
            # writable *copy* of the read-only host cache. Symlinking those two
            # at the mount made the first cold-cache extraction die with
            # `failed to create directory ... Read-only file system (os error 30)`
            # on a runner whose cache held the tarballs but not the extraction.
            mkdir -p /tmp/cargo-home/registry /tmp/cargo-home/git
            if [ -d /host-cargo/registry ]; then
                cp -a /host-cargo/registry/. /tmp/cargo-home/registry/
            fi
            if [ -d /host-cargo/git ]; then
                cp -a /host-cargo/git/. /tmp/cargo-home/git/
            fi
            [ -f /host-cargo/config.toml ] && cp /host-cargo/config.toml /tmp/cargo-home/config.toml || true
            export PATH="/host-rustup/toolchains/stable-'"${arch}"'-unknown-linux-gnu/bin:$PATH"
            if ! command -v cargo >/dev/null 2>&1; then
                toolchain_bin=$(find /host-rustup/toolchains -maxdepth 2 -type d -name bin | head -1)
                export PATH="${toolchain_bin}:$PATH"
            fi
            cleanup_owner() {
                chown -R "$HOST_UID:$HOST_GID" /wheel-out "/src/target/manylinux_'"${manylinux_ver}"'" /src/python/blastit/_bin 2>/dev/null || true
            }
            trap cleanup_owner EXIT
            # The editor binary and the per-minor CPython shims are compiled
            # **here**, inside the image whose glibc is the floor the wheel names
            # (`MB.42.3.3`, design §6.1): built on the host they need 2.34, and a
            # `manylinux_2_28` tag over a 2.34 binary is a promise `pip` cannot
            # check. `make py-sapi` asserts the artifact contract of each shim
            # (`DT_SONAME`, undefined `Py_Initialize*`, the three exports), which
            # needs no shared libpython.
            cargo build --release --locked -p blastit-lsp
            install -D -m 0755 "/src/target/manylinux_'"${manylinux_ver}"'/release/blastit-lsp" "$BLOB_DIR/blastit-lsp"
            # One shim per declared minor, read from the mounted table: the image
            # carries `/opt/python/cp<digits>-cp<digits>` for each of them, and
            # `PY_SAPI_PYTHON_<digits>` names it explicitly so the build log says
            # which interpreter compiled each shim. `PY_MINORS` is one
            # space-separated line, because `make` expands a multi-line value into
            # extra recipe lines, and `PY_SAPI_REQUIRE_ALL=1` makes the image the
            # final word: a declared minor it cannot build (no `cp<digits>`) stops
            # this build by name rather than staging a subset.
            shim_minors=$(bash /src/packaging/languages.sh --py-minors --channel '"${channel}"')
            shim_env=()
            shim_words=""
            for minor in $shim_minors; do
                digits=${minor//./}
                shim_env+=("PY_SAPI_PYTHON_${digits}=/opt/python/cp${digits}-cp${digits}/bin/python3")
                shim_words="$shim_words $minor"
            done
            ( cd /src && make py-sapi PY_MINORS="${shim_words# }" PY_SAPI_OUT="$BLOB_DIR" \
                PY_SAPI_ARCH='"${arch}"' PY_SAPI_LIBC=gnu PY_SAPI_REQUIRE_ALL=1 \
                ${shim_env[@]+"${shim_env[@]}"} )
            # The Node view addon (`ADR-0018` §4) is compiled for this image'"'"'s glibc
            # floor into a per-floor directory under the target, and only its file
            # goes into the staged set: `$BLOB_DIR` receives the `.node` and nothing
            # else. It is a `dlopen`ed library, so it travels at 0644.
            ( cd /src && make node-shim-release \
                NODE_SHIM_OUT="/src/target/manylinux_'"${manylinux_ver}"'/node-shim" \
                NODE_SHIM_ARCH='"${arch}"' NODE_SHIM_LIBC=gnu )
            install -m 0644 "/src/target/manylinux_'"${manylinux_ver}"'/node-shim/libblastit_node-'"${arch}"'-gnu.node" "$BLOB_DIR/"
            maturin build --release --out /wheel-out \
                --interpreter "'"$container_py"'" \
                --compatibility "manylinux_'"${manylinux_ver}"'" \
                --features blastit/python
        '
    assert_node_shim "$arch" gnu
else
    mkdir -p "$out_dir"
    rm -f "$out_dir"/blastit-*.whl

    # `blastit`'s default features carry `python`, `php` and `static`; naming the
    # capability here is what keeps the wheel and `cargo build -p blastit`
    # identical artifacts (`MB.42.2.2.2` deleted the per-minor extension, so
    # there is no crate feature left to add).
    "${maturin[@]}" build --release --out "$out_dir" \
        --features blastit/python ${extra_args[@]+"${extra_args[@]}"}
fi

# --- stage two: `py3-none` (design §6.1, `MB.42.3.3`) ------------------------

# A release wheel is `py3-none-<platform>`: the repack below relocates the binary
# out of `.data/scripts/` into `blastit/_bin/`, adds `blastit-lsp` and the staged
# shims beside it, writes the three console scripts, sets `Root-Is-Purelib:
# false` and retags the file. The host path (no `--manylinux`) keeps the
# unversioned `linux_<arch>` tag: it is a developer wheel, and the tag- checker
# refuses it as a release artifact unless `--allow-host-tag` says so out loud.
if [[ -z ${wheel_platform:-} ]]; then
    raw_arch=$(uname -m)
    case "$raw_arch" in
        x86_64|amd64) host_arch=x86_64 ;;
        aarch64|arm64) host_arch=aarch64 ;;
        *)
            echo "error: unsupported host architecture '$raw_arch'" >&2
            exit 1
            ;;
    esac
    if [ -e "/lib/ld-musl-${host_arch}.so.1" ]; then host_libc=musl; else host_libc=gnu; fi
    cargo build --release --locked -p blastit-lsp
    install -m 0755 target/release/blastit-lsp "$blob_abs/blastit-lsp"
    stage_shims "$host_arch" "$host_libc"
    # The Node view addon for this host's `(arch, libc)` (`ADR-0018` §4), built by
    # `make node-shim-release` (no Node needed to compile it) under `target/`, and
    # staged at 0644 beside the binary. `make` sets the musl link flags itself.
    make node-shim-release NODE_SHIM_OUT="$root/target/wheel-node-shim" \
        NODE_SHIM_ARCH="$host_arch" NODE_SHIM_LIBC="$host_libc"
    install -m 0644 "$root/target/wheel-node-shim/libblastit_node-$host_arch-$host_libc.node" "$blob_abs/"
    assert_node_shim "$host_arch" "$host_libc"
    # A musl host can compile its own CPython shims (no `--target`: the default
    # triple *is* musl, so `NEEDED` names `libc.musl-<arch>.so.1`), and
    # `make py-sapi` asserts the artifact contract on each one and fails closed
    # (`PY_SAPI_REQUIRE_ALL=1`) on a declared minor it cannot find. The list is the
    # channel's: a caller's `PY_MINORS` may restate it, never narrow it
    # (`requested_py_minors`), and a `PY_SAPI_PYTHON_<digits>` the caller exported
    # is kept as the pin — a path/uv cache lookup would discard a pre-release pin
    # (`scripts/build-musl-wheel.sh`).
    if [ "$host_libc" = musl ] && [ "${BLASTIT_WHEEL_BUILD_PY_SHIMS:-}" = 1 ]; then
        musl_minors=$(requested_py_minors "$channel" "$py_minors") || exit 2
        py_env=()
        for minor in $musl_minors; do
            digits=${minor//./}
            pin="PY_SAPI_PYTHON_${digits}"
            interp=${!pin:-}
            if [ -z "$interp" ]; then
                interp=$(uv python find --no-project "$minor" 2>/dev/null || true)
            fi
            [ -n "$interp" ] || continue
            py_env+=("PY_SAPI_PYTHON_${digits}=${interp}")
        done
        make py-sapi PY_MINORS="$musl_minors" PY_SAPI_OUT="$blob_abs" \
            PY_SAPI_ARCH="$host_arch" PY_SAPI_LIBC=musl PY_SAPI_REQUIRE_ALL=1 \
            ${py_env[@]+"${py_env[@]}"}
    fi
fi

# A tree with no `scripts/repack_universal_wheel.py` (a stub checkout) has no
# second build stage: say which path ran instead of failing obscurely.
if [ ! -f scripts/repack_universal_wheel.py ]; then
    echo "note: scripts/repack_universal_wheel.py is not in this tree; the maturin wheel stays as it is"
    exit 0
fi

built=$(ls -t "$out_dir"/blastit-*.whl | head -1)

# The repack platform is the **wheel's own** `Tag:` (`MB.42.3.3` review). A host
# build that maturin tagged `musllinux_1_2` — what `scripts/build-musl-wheel.sh`
# asks for with `--compatibility musllinux_1_2` — was repacked as the host's
# `linux_<arch>`, so `build-musl-wheel.sh` refused it and the workflows globbed
# for a name that never existed. The tag is also what a caller's promise is
# checked against: disagreeing is a build that lies about its libc, and it stops
# here instead of at `build-musl-wheel.sh` or `pip install`.
tag_platform=$("${link_python[@]}" - "$built" <<'PY'
import sys
import zipfile

with zipfile.ZipFile(sys.argv[1]) as archive:
    for name in archive.namelist():
        if name.endswith(".dist-info/WHEEL"):
            for line in archive.read(name).decode("utf-8").splitlines():
                if line.startswith("Tag:"):
                    # `<python>-<abi>-<platform...>`; the platform is the rest.
                    print(line.split(":", 1)[1].strip().split("-")[-1])
                    raise SystemExit(0)
raise SystemExit(f"{sys.argv[1]} carries no Tag: line")
PY
) || {
    echo "error: $built carries no readable Tag: line, so the repack cannot name its platform" >&2
    exit 1
}
if [[ -n ${wheel_platform:-} && $wheel_platform != "$tag_platform" ]]; then
    echo "error: this build promised $wheel_platform and $built is tagged $tag_platform" >&2
    echo "  a wheel tagged for one libc and named for the other installs and then dies at execve" >&2
    exit 1
fi
wheel_platform=$tag_platform
if [[ $wheel_platform == manylinux_* ]]; then
    # The floor this tag claims, parsed once (`manylinux_floor`, `MB.42.13`): the
    # tag carries the architecture too, and passing `2_39_x86_64` to the floor
    # parser made the build refuse with a message about the shim, not the parse.
    wheel_floor=$(manylinux_floor "$wheel_platform") || exit 1
    # Before the repack: an embedded ELF that outgrew the floor must never reach
    # a wheel whose tag claims that floor.
    check_blob_floors "$wheel_floor"
fi
read_shims "$shims_from"
assert_shims
repack_log=$("${link_python[@]}" scripts/repack_universal_wheel.py \
    --wheel "$built" \
    --out "$out_dir" \
    --platform "$wheel_platform" \
    --blobs "$blob_abs")
printf '%s\n' "$repack_log"
wheel=$(printf '%s\n' "$repack_log" | sed -n 's/^repack: \(.*\.whl\)$/\1/p' | tail -1)
if [ -z "$wheel" ] || [ ! -f "$wheel" ]; then
    echo "error: the repack produced no wheel (it printed: $repack_log)" >&2
    exit 1
fi
if [ "$built" != "$wheel" ]; then
    rm -f "$built"
fi

# The wheel is useless without the program — a blastit started from it refuses to
# boot — and the payloads the repack promises are named *in* the zip (file names
# are stored uncompressed, so this needs no zip tool).
for required in blastit/_bin/blastit blastit/_bin/blastit-lsp \
    blastit/__main__.py .dist-info/entry_points.txt; do
    if ! grep -qa "$required" "$wheel"; then
        echo "error: $wheel carries no $required" >&2
        exit 1
    fi
done
# The Node view addon of this wheel's own target (`ADR-0018` §4) is required too:
# `blastit dev` refuses an `entrypoint node` view without it. The two branches name
# their `(arch, libc)` in different variables (`arch` on the manylinux path,
# `host_arch`/`host_libc` on the host path), so the needle is the stored name's
# shape rather than a value; the staging above already asserted the exact file.
if ! grep -qaE 'blastit/_bin/libblastit_node-[a-z0-9_]+-(gnu|musl)\.node' "$wheel"; then
    echo "error: $wheel carries no blastit/_bin/libblastit_node-<arch>-<libc>.node" >&2
    exit 1
fi
# One ELF per install (`MB.56.1.2.2`): the credentials-holding role is
# `_bin/blastit --role=dbproxy`, so `_bin/` is an exact allow-list — `blastit`,
# `blastit-lsp`, the per-ABI shims and the Node view addon — and any other member
# is refused below,
# by name, once the archive's own member list is read. Every ELF the repacked
# wheel carries is measured on the *file in the wheel* (`MB.17`, `MB.42.3.3`):
# zero `libpython`/`libphp` `DT_NEEDED`, no `RUNPATH` into this machine's uv
# cache, and (for a `manylinux` wheel) nothing above the floor the tag claims.
#
# The same read proves the rest of the promise, which used to be a second script
# over the finished zip — every staged shim is *in* the archive, each payload
# member is mode 0755, and `*.dist-info/WHEEL` says `py3-none-<platform>` and
# `Root-Is-Purelib: false`. The staging directory `assert_shims` counted is not
# the artifact a user installs; this is.
#
# A wheel is a zip by definition, and maturin always writes one. A tree with no
# staged payload produces a wheel with no `_bin/`, and the note below says so
# rather than reading an empty archive as a pass.
"${link_python[@]}" - "$wheel" "$scratch" "$wheel_platform" "$blob_abs" <<'PY'
import sys
import zipfile
from pathlib import Path

wheel, scratch = Path(sys.argv[1]), Path(sys.argv[2])
platform, staged = sys.argv[3], Path(sys.argv[4])
if not zipfile.is_zipfile(wheel):
    print(f"note: {wheel} is not a zip archive (a stub build); no extension to inspect")
    sys.exit(0)
problems: list[str] = []
with zipfile.ZipFile(wheel) as archive:
    infos = {info.filename: info for info in archive.infolist()}
    # Everything the repack relocated into `blastit/_bin/`: the single `blastit`
    # binary, the editor binary and each shim. One directory, one loop. The
    # allow-list reads the archive rather than grepping its bytes, so a third
    # program a caller staged by hand is refused by name — an image nobody
    # builds and nobody proves.
    prefix = "blastit/_bin/"
    allowed = {"blastit", "blastit-lsp"}
    members = []
    for name in infos:
        if not name.startswith(prefix) or name.endswith("/"):
            continue
        member = name[len(prefix) :]
        if member in allowed:
            members.append(name)
            continue
        if member.startswith(("libblastit_py", "libblastit_php")) and member.endswith(
            ".so"
        ):
            members.append(name)
            continue
        if member.startswith("libblastit_node-") and member.endswith(".node"):
            members.append(name)
            continue
        problems.append(
            f"{name}: `{prefix}` holds exactly the wheel's payload — `blastit` (every "
            "role, the credentials-holding one as `--role=dbproxy`), `blastit-lsp`, "
            "the shims (`libblastit_py*.so`, `libblastit_php*.so`) and the Node view "
            "addon (`libblastit_node-*.node`)"
        )
    if not members:
        problems.append(f"{wheel} carries nothing under {prefix}")
    # A `.so` outside the two payload directories is never part of this wheel: the
    # retired per-minor extension (`blastit/_blastit.cpython-31x-*.so`) is the one
    # that used to live here, and a stale copy staged by hand would keep
    # `blastit._blastit`'s `sys.executable` fallback green while shipping a second
    # image the wheel does not prove. Only the repacked payload travels.
    for name in infos:
        if not name.endswith(".so"):
            continue
        if name.startswith(prefix) or name.startswith("blastit.libs/"):
            continue
        problems.append(
            f"{name}: a shared object outside `{prefix}`/`blastit.libs/` — a wheel "
            "carries only the repacked payload, never a stale per-minor extension"
        )

    # The staged set is what `--require-shims` counted and what the repack was
    # handed: a shim that never reaches the zip is a wheel a user installs and
    # then cannot load PHP/CPython from.
    wanted = {prefix + "blastit", prefix + "blastit-lsp"}
    if staged.is_dir():
        wanted |= {prefix + path.name for path in staged.glob("libblastit_*.so")}
        wanted |= {prefix + path.name for path in staged.glob("libblastit_node-*.node")}
    for name in sorted(wanted):
        info = infos.get(name)
        if info is None:
            problems.append(f"{name}: staged for the repack, and this wheel does not carry it")
            continue
        mode = (info.external_attr >> 16) & 0o777
        # The Node addon is `dlopen`ed by node, never executed: it travels 0644.
        expected = 0o644 if name.endswith(".node") else 0o755
        if mode != expected:
            problems.append(
                f"{name}: mode {mode:o}, not {expected:o} — pip drops a wheel's modes, "
                "so a program or library that travels with the wrong mode cannot run"
            )

    # The tag of the *repacked* wheel: `py3-none-<platform>`, the promise that one
    # artifact serves every CPython minor `packaging/languages.tsv` declares. The
    # repack names the file from this platform, so a disagreement is a repack bug
    # caught here rather than at `pip install`.
    wheel_meta = next((name for name in infos if name.endswith(".dist-info/WHEEL")), "")
    if not wheel_meta:
        problems.append("no *.dist-info/WHEEL in the archive")
    else:
        lines = archive.read(wheel_meta).decode("utf-8").splitlines()
        tags = [line.split(":", 1)[1].strip() for line in lines if line.startswith("Tag:")]
        if tags != [f"py3-none-{platform}"]:
            problems.append(
                f"*.dist-info/WHEEL tags {tags or 'nothing'}, this build promised "
                f"py3-none-{platform}"
            )
        if "Root-Is-Purelib: false" not in lines:
            problems.append("*.dist-info/WHEEL has no `Root-Is-Purelib: false`: the binary is not purelib")
    if not wheel.name.endswith(f"-py3-none-{platform}.whl"):
        problems.append(f"{wheel.name}: not named for the py3-none-{platform} tag it carries")

    if problems:
        for problem in problems:
            print(f"error: {problem}", file=sys.stderr)
        sys.exit(1)
    with (scratch / "members").open("w", encoding="utf-8") as members_file:
        for index, name in enumerate(members):
            target = scratch / f"_bin{index}"
            target.write_bytes(archive.read(name))
            target.chmod(0o755)
            members_file.write(f"{name}\t{target}\n")
PY
# `members` is written only by the zip path above, so an empty or absent file
# means the note already said why there is nothing to check.
if [ -s "$scratch/members" ]; then
    while IFS=$'\t' read -r member extracted; do
        echo "wheel: $member"
        # `$ORIGIN`-relative search paths are how a musllinux wheel carries its
        # own objects (`blastit.libs/`, maturin's repair); absolute build-host
        # paths are still refused, and the standalone archive is checked with no
        # relaxation at all (`make rs-no-python`, `scripts/build-standalone.sh`).
        scripts/check-portable-elf.sh --allow-origin-rpath "$extracted"
        # The floor, on the same file: `manylinux_…#` is a promise about glibc,
        # and an embedded shim that outgrew it would make the tag a lie.
        if [[ $wheel_platform == manylinux_* ]]; then
            scripts/check-portable-elf.sh --allow-origin-rpath \
                --max-glibc "$wheel_floor" "$extracted"
        fi
        # `MB.3.67`: the removed-seam measurement, on the same file the portable-ELF
        # assertion just read. A shipped binary that an environment variable can
        # pause or fault is the denial-of-service surface the archive's binary is
        # checked for in `scripts/build-standalone.sh`.
        for seam in BLASTIT_TEST_SWAP_POINT BLASTIT_TEST_RELOAD_FAULT BLASTIT_TEST_RELOAD_PAUSE; do
            if grep -a -q -F -- "$seam" "$extracted"; then
                echo "error: $member carries the removed test seam $seam: this wheel ships" >&2
                echo "  a binary that an environment variable can pause or fault" >&2
                echo "  delete the reference; do not re-add the name in any build profile" >&2
                exit 1
            fi
        done
    done < "$scratch/members"
fi

