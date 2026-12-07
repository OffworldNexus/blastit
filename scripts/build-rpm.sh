#!/usr/bin/env bash
# Packages a staged Blastit bundle as one RPM per package `packaging/package-set.sh`
# names (`universal-distribution.md` §6.1, `MB.65`).
#
#   make install PREFIX=/tmp/opencode/bundle
#   scripts/build-rpm.sh --version 0.2.1 --release 1 --bundle /tmp/opencode/bundle
#   scripts/build-rpm.sh --print-set        # the rows, no bundle needed
#
# The layout is `scripts/build-deb.sh`'s, restated for RPM, and the split is
# named once in `packaging/package-set.sh` (this script *reads* it):
#
#   blastit                       /usr/bin/{blastit,blastit-lsp}, LICENSE, python/blastit/*.py
#   blastit-<language>-<version>  /usr/share/blastit/lib/libblastit_<slug>-<arch>-gnu.so
#   blastit-node                  /usr/share/blastit/lib/libblastit_node-<arch>-gnu.node (0644)
#
# blastit-node `Requires: nodejs >= 22` (a hard requirement, #517); the language
# shims only `Recommends:` their interpreter.
#
# `scripts/rpm/gen_spec.py --channel <channel>` renders the spec a build packages,
# into a scratch directory: the committed `scripts/rpm/blastit.spec` is the stable
# rendering only (`gen_spec.py --check`), so a nightly build must never read it
# (`#271`). The spec only moves the staged tree into the buildroot. `rpmbuild`
# runs on the host when it exists; otherwise the same spec is
# built inside a `rockylinux:9` container (the builder distribution, not the
# supported floor). Both paths run it as the calling user, never as root: the
# container installs the builder and stages the inputs as root, then drops to
# `HOST_UID`/`HOST_GID` with `setpriv` for `rpmbuild`, exactly as
# `scripts/build-package-bundle.sh` does. That is also why `%install` never
# `chown`s the buildroot: the payload's owner is the spec's `%defattr`, and every
# RPM is checked after the build that each of its payload entries records
# `root:root`. The RPMs' payload is never installed on the host — the proof is
# `e2e/run_packaging.py --leg rpm` inside a container.
#
# The staged tree is asserted against §6.1 before anything is written
# (`scripts/check-bundle-layout.sh`: every shim `packaging/languages.tsv`
# declares, the four modules, no strays), every shim must be owned by exactly one
# package, and `BUNDLE_SKIP_VERSION=1` lets a cross-arch `--arch arm64` set be
# built on an x86_64 host.
#
# # The dependency floor is measured per package, never as a bundle maximum
#
# `scripts/check-portable-elf.sh --max-glibc` is run for `blastit`+`blastit-lsp`
# (the core) and then for each shim on its own, exactly as
# `scripts/build-deb.sh` does: the core gets `glibc >= <core floor>` (2.34 on
# today's artifacts) and a PHP shim gets `glibc >= <its own floor>` (2.17), so no
# package demands a newer glibc than its own bytes need. Each measurement
# also says whether that package's `DT_NEEDED` set carries `libgcc_s.so.1`; only
# those packages declare `libgcc`. The measurement is handed to the spec as
# `blastit_glibc_<tag>`/`blastit_libgcc_<tag>` defines.
# `--max-glibc` enforces a ceiling (the declared `shim_floor`), so a bundle built
# for another distribution fails instead of shipping a floor nobody checked.
# `WEAK` version needs (glibc's own advisory references) do not raise the floor,
# because the loader does not require them.
#
# The interpreter relationship is a `Recommends:` on the runtime package
# `packaging/languages.tsv` names — weak on both formats, never a hard
# `Requires:`, because a supported distribution may ship another minor (Rocky 9's
# `php-embedded` is 8.0): a shim package that cannot be installed on a supported
# distribution is worse than a visible advisory (see the spec's comment).
set -euo pipefail

# One timestamp for the payload, so two hosts produce the same bytes; a release
# caller passes the commit time.
export SOURCE_DATE_EPOCH="${SOURCE_DATE_EPOCH:-0}"

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
scratch_base="${TMPDIR:-/tmp}/opencode"
# shellcheck source=../packaging/package-set.sh
source "$root/packaging/package-set.sh"

# How many shims one language family ships. `packaging/languages.tsv` names every
# shim row `blastit-<language>-<version>`, so the family is the segment after
# `blastit-`: the count is the table's, never a literal here.
shim_count_of() {
    local wanted=$1 name _ rest count=0
    while IFS=$'\t' read -r name _; do
        rest=${name#blastit-}
        [ "${rest%%-*}" = "$wanted" ] || continue
        count=$((count + 1))
    done < <(blastit_package_shims)
    printf '%s\n' "$count"
}

version=""
release="1"
arch=""
bundle=""
out="$scratch_base/blastit-packages"
max_glibc=""
builder_image="${BLASTIT_RPM_BUILDER_IMAGE:-rockylinux:9}"

usage_text() {
    cat <<'USAGE'
usage: scripts/build-rpm.sh --version <ver> --bundle <dir>
                            [--release <rel>] [--arch amd64|arm64]
                            [--max-glibc <major>_<minor>] [--out <dir>]
                            [--channel stable|nightly]
       scripts/build-rpm.sh [--channel stable|nightly] --print-set
       scripts/build-rpm.sh [--channel stable|nightly] --print-spec

  --bundle     a `make install PREFIX=<dir>` tree (bin/ + share/blastit/)
  --release    RPM release, default 1 (nightly: 0.nightly.<date>.r<n>.g<sha>)
  --arch       defaults to the machine type of the bundle's `blastit`
  --max-glibc  refuse a set whose measured floor is above this ceiling
  --channel    the release channel whose rows are packaged (`stable`, the
               default, or `nightly`, which adds the nightly-only rows)
  --out        where the RPMs are written; `packaging/package-set.sh` names
               them (the core `blastit` plus one per shim row of
               `packaging/languages.tsv`), as `blastit-<ver>-<rel>.<arch>.rpm`
               and `<package>-<ver>-<rel>.<arch>.rpm`
  --print-set  print the package rows (`packaging/package-set.sh --rows`) and
               exit without needing a bundle or root
  --print-spec print the RPM spec this channel builds (`scripts/rpm/gen_spec.py
               --channel <channel> --stdout`) and exit, without a bundle or root

Each package's `Requires: glibc >= …` is measured from its own ELFs, so the
core and a PHP shim do not have to claim the same floor.

Set BLASTIT_RPM_BUILDER_IMAGE to use another builder (default rockylinux:9) when
`rpmbuild` is not installed on the host.

`--print-spec` and a build both render the channel's spec with
`uv run --no-project scripts/rpm/gen_spec.py`, so `uv` must be on PATH.
USAGE
}

# An explicit `--help` is success; a bad argument is a usage error (`2`).
usage() {
    if [ "${1:-2}" = 0 ]; then
        usage_text
    else
        usage_text >&2
    fi
    exit "${1:-2}"
}

die() {
    echo "error: $*" >&2
    exit 1
}

# A bad argument is a usage error: exit `2`, as `usage` does.
usage_error() {
    echo "error: $*" >&2
    exit 2
}

# Scratch directories this run owns. One trap removes whichever of them exist, so
# every exit path (a refusal, a failed build, `--print-spec`) leaves nothing behind.
stage=""
topdir=""
specdir=""
cleanup() {
    local dir
    for dir in "$stage" "$topdir" "$specdir"; do
        if [ -n "$dir" ]; then
            rm -rf "$dir"
        fi
    done
}
trap cleanup EXIT

# Renders the RPM spec for the selected channel from packaging/languages.tsv into
# `$specdir/blastit.spec` and sets `$spec`. `--print-spec` and a build both call
# this one function, so the file a test reads is the file rpmbuild (or the
# container) is handed. `scripts/rpm/blastit.spec` is the stable rendering only
# (`gen_spec.py --check` keeps it so): a nightly build that packaged it would ship
# no `py316` shim, and rpmbuild would refuse the unpackaged file (#271).
stage_spec() {
    command -v uv >/dev/null 2>&1 ||
        die "uv is required to render the $BLASTIT_LANGUAGES_CHANNEL RPM spec: install uv (scripts/rpm/gen_spec.py runs under uv run --no-project)"
    mkdir -p "$scratch_base"
    specdir=$(mktemp -d "$scratch_base/blastit-rpmspec.XXXXXX")
    spec="$specdir/blastit.spec"
    uv run --no-project "$root/scripts/rpm/gen_spec.py" \
        --channel "$BLASTIT_LANGUAGES_CHANNEL" --stdout >"$spec" ||
        die "scripts/rpm/gen_spec.py cannot render the $BLASTIT_LANGUAGES_CHANNEL spec (see the reason above)"
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        --version)
            [ "$#" -ge 2 ] || usage
            version=$2
            shift 2
            ;;
        --release)
            [ "$#" -ge 2 ] || usage
            release=$2
            shift 2
            ;;
        --arch)
            [ "$#" -ge 2 ] || usage
            arch=$2
            shift 2
            ;;
        --bundle)
            [ "$#" -ge 2 ] || usage
            bundle=$2
            shift 2
            ;;
        --out)
            [ "$#" -ge 2 ] || usage
            out=$2
            shift 2
            ;;
        --max-glibc)
            [ "$#" -ge 2 ] || usage
            max_glibc=$2
            shift 2
            ;;
        --print-set) print_set=1; shift ;;
        --print-spec) print_spec=1; shift ;;
        --channel)
            [ "$#" -ge 2 ] || usage
            BLASTIT_LANGUAGES_CHANNEL=$2
            shift 2
            ;;
        -h | --help) usage 0 ;;
        *) usage ;;
    esac
done

# The channel decides the package set (`MB.75`), so an unknown one is a usage
# error, never a silently stable build.
blastit_channel_is_valid "$BLASTIT_LANGUAGES_CHANNEL" ||
    usage_error "--channel '$BLASTIT_LANGUAGES_CHANNEL' is not one of: ${BLASTIT_LANGUAGES_CHANNELS// /, }"

# `--print-set` is the table, not a build: it prints the rows an operator (or a
# test) can compare before a bundle or root exists. The rows come from the
# *sourced* loader so the selected channel is the one asked for (`MB.75`); a
# subprocess would default back to stable.
if [ -n "${print_set:-}" ]; then
    validate_table || exit 1
    blastit_package_rows
    exit 0
fi

# `--print-spec` prints the spec a build of this channel packages (the same
# `stage_spec` file), so a test or an operator can check the channel wiring without
# rpmbuild, a bundle or root.
if [ -n "${print_spec:-}" ]; then
    stage_spec
    cat "$spec"
    exit 0
fi

[ -n "$version" ] || usage
[ -n "$bundle" ] || usage

command -v readelf >/dev/null 2>&1 ||
    die "readelf is required to measure the floor: dnf install binutils, or build inside the container"

# An RPM `Version` cannot contain `-` (`Release` owns that separator), so the
# nightly stamp lives in `--release` as `0.nightly.<date>.r<n>.g<sha>`.
printf '%s' "$version" | grep -Eq '^[0-9][0-9A-Za-z.+~]*$' ||
    die "--version '$version' is not an RPM version (letters, digits, '.', '+', '~')"
[ -n "$release" ] || die "--release must not be empty"
printf '%s' "$release" | grep -Eq '^[0-9][0-9A-Za-z.+~_]*$' ||
    die "--release '$release' is not an RPM release (letters, digits, '.', '+', '~', '_')"

share="$bundle/share/blastit"
lib="$share/lib"
[ -d "$share" ] || die "$share is not a staged bundle: run \`make install PREFIX=$bundle\` first"
for name in blastit blastit-lsp; do
    [ -f "$lib/$name" ] || die "$lib/$name is missing: run \`make install PREFIX=$bundle\` first"
    [ -x "$lib/$name" ] || die "$lib/$name is not executable"
    [ -L "$bundle/bin/$name" ] || die "$bundle/bin/$name is not a symlink (a bundle has two symlinks into share/blastit/lib)"
    resolved=$(readlink -f "$bundle/bin/$name")
    case "$resolved" in
        "$(readlink -f "$lib")"/*) ;;
        *) die "$bundle/bin/$name -> $resolved, which is outside $lib" ;;
    esac
done
[ -f "$share/LICENSE" ] || die "$share/LICENSE is missing: run \`make install PREFIX=$bundle\` first"
[ -f "$share/python/blastit/__init__.py" ] ||
    die "$share/python/blastit/__init__.py is missing: run \`make install PREFIX=$bundle\` first"

detect_arch() {
    local machine
    machine=$(readelf -h "$1" 2>/dev/null | sed -n 's/^ *Machine: *//p' | head -n 1)
    case "$machine" in
        "Advanced Micro Devices X86-64") echo amd64 ;;
        "AArch64") echo arm64 ;;
        *) echo "" ;;
    esac
}

detected=$(detect_arch "$lib/blastit")
case "$arch" in
    "") arch=$detected ;;
    amd64 | x86_64 | x86-64)
        arch=amd64
        [ -z "$detected" ] || [ "$detected" = amd64 ] ||
            die "--arch amd64 given for a bundle whose blastit is $detected"
        ;;
    arm64 | aarch64)
        arch=arm64
        [ -z "$detected" ] || [ "$detected" = arm64 ] ||
            die "--arch arm64 given for a bundle whose blastit is $detected"
        ;;
    *) die "--arch '$arch' is not amd64 or arm64" ;;
esac
[ -n "$arch" ] || die "could not read the machine type of $lib/blastit: pass --arch amd64|arm64"
case "$arch" in
    amd64) rpm_arch=x86_64 ;;
    arm64) rpm_arch=aarch64 ;;
esac

# --- the split is only honest if every shim has exactly one owner ------------
# One core package plus one package per shim row: both counts are the table's.
shim_count=$(blastit_package_shims | grep -c '' || true)
package_names=()
while IFS= read -r name; do package_names+=("$name"); done < <(blastit_package_names)
[ "${#package_names[@]}" -eq "$((shim_count + 1))" ] ||
    die "packaging/package-set.sh names ${#package_names[@]} packages but packaging/languages.tsv declares $shim_count shims (one package each) plus the core"

while IFS=$'\t' read -r owner glob; do
    matches=()
    for candidate in "$lib"/$glob; do
        [ -e "$candidate" ] || continue
        matches+=("$candidate")
    done
    [ "${#matches[@]}" -eq 1 ] ||
        die "$lib/$glob matches ${#matches[@]} file(s); $owner ships exactly one shim, so build the leg or remove the stray"
done < <(blastit_package_shims)

for shim in "$lib"/libblastit_*.so "$lib"/libblastit_*.node; do
    [ -e "$shim" ] || continue
    basename=$(basename "$shim")
    owners=$(blastit_package_owners "$basename" || true)
    if [ -z "$owners" ]; then
        die "$lib/$basename is owned by no package: add it to packaging/package-set.sh or remove it from the bundle"
    fi
    count=$(printf '%s\n' "$owners" | wc -l)
    [ "$count" -eq 1 ] ||
        die "$lib/$basename is claimed by $count packages ($(printf '%s' "$owners" | tr '\n' ' ')): one shim belongs to one package"
done

mkdir -p "$scratch_base" "$out" || die "cannot create $scratch_base or $out"
# `docker -v` reads a relative source as a volume name: resolve `--out` once so a
# relative directory behaves exactly like an absolute one.
out=$(cd "$out" && pwd -P) || die "cannot resolve $out to an absolute path"
stage=$(mktemp -d "$scratch_base/blastit-rpm.XXXXXX")
topdir=$(mktemp -d "$scratch_base/blastit-rpmbuild.XXXXXX")
# The spec this build packages is the selected channel's rendering (#271), written
# by the same function `--print-spec` uses: the host `rpmbuild` and the container
# both build `$spec`.
stage_spec

# --- §6.1's tree, as the spec's `/usr` payload --------------------------------
install -d -m 0755 "$stage/usr/bin" "$stage/usr/share/blastit/lib" \
    "$stage/usr/share/blastit/python/blastit"
install -m 0755 "$lib/blastit" "$lib/blastit-lsp" "$stage/usr/share/blastit/lib/"
shims=0
for shim in "$lib"/libblastit_*.so "$lib"/libblastit_*.node; do
    [ -e "$shim" ] || continue
    # The Node addon is 0644 (production refuses a group/other-writable one); the
    # dlopen-ed shims are 0755, as they always were.
    case "$shim" in
        *.node) install -m 0644 "$shim" "$stage/usr/share/blastit/lib/" ;;
        *) install -m 0755 "$shim" "$stage/usr/share/blastit/lib/" ;;
    esac
    shims=$((shims + 1))
done
install -m 0644 "$share/LICENSE" "$stage/usr/share/blastit/LICENSE"
modules=0
for module in "$share"/python/blastit/*.py; do
    [ -e "$module" ] || continue
    install -m 0644 "$module" "$stage/usr/share/blastit/python/blastit/"
    modules=$((modules + 1))
done
ln -s ../share/blastit/lib/blastit "$stage/usr/bin/blastit"
ln -s ../share/blastit/lib/blastit-lsp "$stage/usr/bin/blastit-lsp"

# --- the payload is §6.1's, or this is not a Blastit package ------------------
layout=$(BLASTIT_LANGUAGES_CHANNEL="$BLASTIT_LANGUAGES_CHANNEL" \
    BUNDLE_REQUIRE_PY_SHIMS="$(shim_count_of python)" \
    BUNDLE_REQUIRE_PHP_SHIMS="$(shim_count_of php)" BUNDLE_SKIP_VERSION=1 \
    "$root/scripts/check-bundle-layout.sh" "$stage/usr")
printf '%s\n' "$layout" | sed 's/^/build-rpm: layout: /'

# --- one measured floor per package -----------------------------------------
ceiling=auto
[ -z "$max_glibc" ] || ceiling=$max_glibc
measured_floor=""
measured_needed=""

floor_of() {
    # Measures `$@` and leaves `measured_floor`/`measured_needed` set.
    local report
    report=$("$root/scripts/check-portable-elf.sh" --max-glibc "$ceiling" "$@")
    measured_floor=$(printf '%s\n' "$report" |
        sed -n 's/^max-glibc: \([0-9][0-9]*\(\.[0-9][0-9]*\)\+\) (.*/\1/p')
    [ -n "$measured_floor" ] ||
        die "no shipped ELF names a GLIBC_ symbol, so the package floor is unknown: refusing to write an unmeasured Requires"
    measured_needed=$(printf '%s\n' "$report" | sed -n 's/^needed: //p')
    case " $measured_needed " in
        *" libc.so.6 "*) ;;
        *) die "no shipped ELF needs libc.so.6 (needed: ${measured_needed:-none}): this is not a glibc bundle" ;;
    esac
}

#: `1` when the last `floor_of` call's `DT_NEEDED` set carries libgcc.
libgcc_of() {
    case " $measured_needed " in
        *" libgcc_s.so.1 "*) echo 1 ;;
        *) echo 0 ;;
    esac
}

defines=()
floor_of "$stage/usr/share/blastit/lib/blastit" "$stage/usr/share/blastit/lib/blastit-lsp"
echo "build-rpm: blastit: measured glibc floor $measured_floor, libgcc $(libgcc_of), needed: $measured_needed"
defines+=("blastit_glibc_core $measured_floor" "blastit_libgcc_core $(libgcc_of)")
core_floor=$measured_floor

while IFS=$'\t' read -r owner glob; do
    shim=""
    for candidate in "$stage/usr/share/blastit/lib/"$glob; do
        [ -e "$candidate" ] || continue
        shim=$candidate
    done
    [ -n "$shim" ] || die "$owner owns no shim in the staged tree ($glob)"
    floor_of "$shim"
    case "$owner" in
        blastit-python-*)
            tag="py${owner##blastit-python-}"
            tag=${tag//./}
            ;;
        blastit-php-*)
            tag="php${owner##blastit-php-}"
            tag=${tag//./}
            ;;
        blastit-node) tag=node ;;
        *) die "$owner is a shim package whose floor define this builder does not know" ;;
    esac
    echo "build-rpm: $owner: measured glibc floor $measured_floor, libgcc $(libgcc_of), needed: $measured_needed"
    defines+=("blastit_glibc_$tag $measured_floor" "blastit_libgcc_$tag $(libgcc_of)")
done < <(blastit_package_shims)

define_args=()
for define in "${defines[@]}"; do define_args+=(--define "$define"); done
echo "build-rpm: core Requires: glibc >= $core_floor (every shim declares its own measured floor)"

# A same-version rerun must not be able to satisfy the completeness loop with a
# previous run's file: remove every name this run promises before building.
for name in "${package_names[@]}"; do
    rm -f "$out/$name-$version-$release.$rpm_arch.rpm"
done

if command -v rpmbuild >/dev/null 2>&1; then
    echo "build-rpm: rpmbuild on this host, building the $BLASTIT_LANGUAGES_CHANNEL spec"
    mkdir -p "$topdir/BUILD" "$topdir/BUILDROOT" "$topdir/RPMS" "$topdir/SOURCES" \
        "$topdir/SPECS" "$topdir/SRPMS"
    rpmbuild -bb "$spec" \
        --define "_topdir $topdir" \
        --define "blastit_version $version" \
        --define "blastit_release $release" \
        --define "blastit_bundle $stage" \
        "${define_args[@]}" \
        --target "$rpm_arch"
    # Every subpackage, not just the first find(1) prints: the set is the point.
    while IFS= read -r rpm; do
        [ -n "$rpm" ] || continue
        mv -f "$rpm" "$out/"
    done < <(find "$topdir/RPMS" -name '*.rpm' -type f)
else
    command -v docker >/dev/null 2>&1 ||
        die "rpmbuild is not installed and docker is not available: install rpm-build (dnf install rpm-build) or docker"
    echo "build-rpm: no rpmbuild on this host, building the $BLASTIT_LANGUAGES_CHANNEL spec inside $builder_image"
    # The container gets the staged tree and the spec read-only and writes only the
    # finished RPMs into `--out`: nothing is installed on the host, and the build
    # distribution never becomes the package's floor. Installing `rpm-build` and
    # staging the inputs is root's job; the build itself is not — it drops to the
    # caller with `setpriv`, mirroring `scripts/build-package-bundle.sh`, so a
    # `%install` that tried to `chown` the buildroot fails here exactly as it does
    # on a GitHub runner (which is how `MB.69` found it).
    defines_text=$(printf '%s\n' "${defines[@]}")
    docker run --rm \
        --env "SOURCE_DATE_EPOCH=$SOURCE_DATE_EPOCH" \
        --env "HOST_UID=$(id -u)" \
        --env "HOST_GID=$(id -g)" \
        --env "BLASTIT_RPM_DEFINES=$defines_text" \
        --volume "$stage:/bundle:ro" \
        --volume "$specdir:/spec:ro" \
        --volume "$root/scripts/dnf-retry.sh:/usr/local/lib/blastit/dnf-retry.sh:ro" \
        --volume "$out:/out" \
        "$builder_image" \
        bash -euc '
            # `scripts/dnf-retry.sh` (`MB.74`): the Rocky Linux mirror can serve
            # an index its own metadata does not match while it publishes.
            . /usr/local/lib/blastit/dnf-retry.sh
            if ! command -v rpmbuild >/dev/null 2>&1; then
                dnf_install_retry rpm-build >/dev/null
            fi
            command -v setpriv >/dev/null 2>&1 || {
                echo "error: no setpriv (util-linux): the build cannot drop to uid $HOST_UID" >&2
                exit 1
            }
            work=/work
            top=$work/rpmbuild
            mkdir -p "$top"/BUILD "$top"/BUILDROOT "$top"/RPMS "$top"/SOURCES "$top"/SPECS "$top"/SRPMS
            mkdir -p "$work/spec" "$work/home"
            cp -a /bundle "$work/bundle"
            cp /spec/blastit.spec "$work/spec/blastit.spec"
            cat > "$work/build.sh" <<\INNER
set -euo pipefail
top=/work/rpmbuild
args=()
while IFS= read -r line; do
    [ -n "$line" ] || continue
    args+=(--define "$line")
done <<< "$BLASTIT_RPM_DEFINES"
rpmbuild -bb /work/spec/blastit.spec \
    --define "_topdir $top" \
    --define "blastit_version $1" \
    --define "blastit_release $2" \
    --define "blastit_bundle /work/bundle" \
    "${args[@]}" \
    --target "$3"
for pkg in "$top"/RPMS/*/*.rpm; do
    [ -e "$pkg" ] || continue
    if ! listing=$(rpm -qp --qf "[%{FILEUSERNAME}:%{FILEGROUPNAME} %{FILENAMES}\n]" "$pkg"); then
        echo "error: cannot read the payload of $pkg: rpm -qp failed" >&2
        exit 1
    fi
    foreign=$(printf "%s\n" "$listing" | awk "!/^root:root /" | head -n 5 | tr "\n" " ")
    [ -z "$foreign" ] ||
        { echo "error: $pkg records payload entries that are not root:root: $foreign" >&2; exit 1; }
    echo "container-payload-ownership: $(basename "$pkg"): every payload entry is root:root"
    cp "$pkg" /out/
    rpm -qp --requires "$pkg" | sed "s/^/container-requires: /"
    rpm -qp --recommends "$pkg" | sed "s/^/container-recommends: /"
done
INNER
            chmod 0755 "$work/build.sh"
            chown -R "$HOST_UID:$HOST_GID" "$work"
            exec setpriv --reuid "$HOST_UID" --regid "$HOST_GID" --clear-groups \
                env HOME="$work/home" \
                bash -euo pipefail "$work/build.sh" "$1" "$2" "$3"
        ' _ "$version" "$release" "$rpm_arch"
fi

# --- the whole set, by name ---------------------------------------------------
missing=0
for name in "${package_names[@]}"; do
    rpm="$out/$name-$version-$release.$rpm_arch.rpm"
    if [ ! -f "$rpm" ]; then
        echo "error: rpmbuild produced no $name-$version-$release.$rpm_arch.rpm" >&2
        missing=$((missing + 1))
        continue
    fi
    echo "build-rpm: $rpm ($(wc -c <"$rpm") bytes)"
done
[ "$missing" -eq 0 ] || die "$missing of ${#package_names[@]} package(s) are missing from $out"
[ "$shims" -eq "$shim_count" ] ||
    die "$shims shim(s) in the bundle; packaging/languages.tsv declares $shim_count"
printf 'build-rpm: %s package(s) in %s (%s shim(s), %s python module(s))\n' \
    "${#package_names[@]}" "$out" "$shims" "$modules"

# --- the header records root:root, whoever built it ---------------------------
# This is the assertion `%defattr(-,root,root,-)` exists for (`MB.69`): the build
# runs as an ordinary user, so the only thing that makes the installed files
# root-owned is the metadata. A payload entry that is not root:root is a spec
# bug, not a builder difference, and fails here by name. The container build runs
# the same check before it copies each RPM, since `rockylinux` has `rpm` too; this
# host-side pass only repeats it where `rpm` is installed, and an unreadable
# payload is a failure, never an empty pass.
if command -v rpm >/dev/null 2>&1; then
    for name in "${package_names[@]}"; do
        built="$out/$name-$version-$release.$rpm_arch.rpm"
        if ! listing=$(rpm -qp --qf '[%{FILEUSERNAME}:%{FILEGROUPNAME} %{FILENAMES}\n]' "$built"); then
            die "cannot read the payload of $built: rpm -qp failed"
        fi
        foreign=$(printf '%s\n' "$listing" | awk '!/^root:root /' | head -n 5)
        [ -z "$foreign" ] ||
            die "$built records payload entries that are not root:root: $(printf '%s\n' "$foreign" | tr '\n' ' ')every %files block needs %defattr(-,root,root,-)"
        rpm -qp --requires "$built" | sed "s/^/build-rpm: requires ($name): /"
        rpm -qp --recommends "$built" | sed "s/^/build-rpm: recommends ($name): /"
    done
else
    echo "build-rpm: no rpm command on this host, so the payload ownership of each RPM was asserted by the builder or is left to e2e/run_packaging.py --leg rpm (the install image re-checks every payload entry is root:root)"
fi
