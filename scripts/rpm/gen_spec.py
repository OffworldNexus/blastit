#!/usr/bin/env python3
"""Generate `scripts/rpm/blastit.spec` from `packaging/languages.tsv` (`MB.67.2`).

`rpmbuild` cannot read the canonical table, so the spec is a *generated* file
rather than a second hand-kept copy: the tag list in the header, the per-package
`blastit_glibc_<tag>`/`blastit_libgcc_<tag>` macro defaults, the `%package -n` /
`Summary:` / `Requires:` / `Recommends:` stanzas and the `%files -n` globs are
all derived from one row of `packaging/languages.tsv` per package. The plumbing
that is not per-language — `Name:`/`Version:`/`Release:`, the measured-floor
rationale, `%install`, the core `%files` — stays verbatim in this file.

Two invariants are the generator's, not the packaging scripts' (`MB.69`):

* `%install` never `chown`s the buildroot: ownership is package *metadata*, so
  every `%files` block opens with `%defattr(-,root,root,-)` and a non-root
  `rpmbuild` (a GitHub runner, the local container's `setpriv` step) records the
  same `root:root` payload a root build would.
* A `#` comment never carries a live `%{…}`: RPM expands macros inside comments
  and warns about it, so the prose escapes them as `%%{…}`.

Stdlib only, and it reads the table through the one loader (`scripts/languages.py`)
like every other consumer:

    scripts/rpm/gen_spec.py             # print the spec
    scripts/rpm/gen_spec.py --stdout    # the same, spelled out
    scripts/rpm/gen_spec.py --write     # rewrite scripts/rpm/blastit.spec
    scripts/rpm/gen_spec.py --check     # exit 1 + a unified diff when stale

`scripts/platform_matrix.py --check` runs `--check`, and the package workflows
run that `--check`, so a stale committed spec fails the same gate that validates
the matrix.
"""

from __future__ import annotations

import difflib
import sys
from pathlib import Path

SCRIPT_DIR = Path(__file__).resolve().parent
sys.path.insert(0, str(SCRIPT_DIR.parent))

import languages  # noqa: E402

# The Node view package's macro tag (`blastit_glibc_node`), the same spelling the
# builder defines for it (`scripts/build-rpm.sh`).
NODE_TAG = "node"

SPEC = SCRIPT_DIR / "blastit.spec"

_USAGE = """usage: scripts/rpm/gen_spec.py [--channel stable|nightly] [--stdout|--write|--check]

  --channel CH  the release channel the spec is rendered for: stable (the
             default, and the shape the committed spec has) or nightly
  --stdout   print the generated spec (the default)
  --write    rewrite scripts/rpm/blastit.spec from packaging/languages.tsv
  --check    exit 1 with a unified diff when the committed spec is stale, and
             exit 3 when this table cannot be rendered at all (a language with
             no template, or no row for the prose's worked example)
"""


# The header's second half: the measured-floor rationale, with its worked
# examples rendered from the table's own rows. A withdrawn version therefore
# cannot leave a freshly generated spec naming a package or macro that no
# longer exists, which a hand-spelled `blastit-php-8.4`/`blastit_glibc_php84`
# did (`MB.67.2` review).
class CannotRender(Exception):
    """The declared table cannot be rendered into a spec (no template, no example)."""


def _worked_example(
    rows: list[languages.Language], language: str
) -> languages.Language:
    """The row the prose names: the newest declared row of `language`.

    One rule for every language, so the `Recommends:` paragraph and the floor
    paragraph both render a version the table actually ships, and withdrawing a
    row simply moves the example to the next newest (`MB.67.2` review).
    """
    versions = languages.versions_of(rows, language)
    if not versions:
        raise CannotRender(
            f"{language}: packaging/languages.tsv declares no {language} row, so the "
            "spec's worked example has no version to render"
        )
    version = versions[0]
    return next(
        row for row in rows if row.language == language and row.version == version
    )


def _prose_one_floor(rows: list[languages.Language]) -> str:
    py = _worked_example(rows, "python")
    php = _worked_example(rows, "php")
    return (
        "# # One floor per package, never the bundle's maximum\n"
        "#\n"
        "# `scripts/build-deb.sh` measures `blastit`+`blastit-lsp` for the core and "
        "each\n"
        "# shim for its own package, and this spec is the RPM mirror of that: the "
        "core\n"
        "# `Requires: glibc >= %%{blastit_glibc_core}` (2.34 on today's artifacts) "
        "and\n"
        f"# `{php.package}` `Requires: glibc >= %%{{blastit_glibc_{php.slug}}}` "
        "(2.17), so a\n"
        "# shim does not demand a newer glibc than its own bytes need. `libgcc` is\n"
        "# declared only where the measured `DT_NEEDED` set carries "
        "`libgcc_s.so.1`\n"
        "# (the binaries and the CPython shims; not the PHP shims).\n"
        "#\n"
        "# `AutoReqProv: no` is deliberate: RPM's automatic dependency generator "
        "would\n"
        "# walk the shims and invent `libphp.so.*` / `libpython3.*` requirements "
        "for\n"
        "# libraries Blastit `dlopen`s at run time and does not link. It is a "
        "*package*\n"
        "# header, so every `%package -n` below restates it as `AutoReq: "
        "no`/`AutoProv:\n"
        "# no` — without that, the subpackages (and only they) get generated\n"
        "# `libc.so.6(GLIBC_2.x)` requirements that nobody measured.\n"
        "#\n"
        "# # The interpreter relationship is weak, and has to be\n"
        "#\n"
        "# Every shim package — `blastit-python-*` and `blastit-php-*` — carries "
        "the\n"
        "# matching distro runtime as a **`Recommends:`**, exactly as\n"
        "# `scripts/build-deb.sh`'s control files do (`Recommends: "
        f"{py.deb_runtime}` /\n"
        f"# `Recommends: {php.deb_runtime}` there, `Recommends: {py.rpm_runtime}` /\n"
        f"# `Recommends: {php.rpm_runtime}` here, because RPM distributions name no "
        "interpreter\n"
        "# package per minor). RPM distributions cannot back a hard requirement: "
        "Rocky 9\n"
        f"# has **no** `{py.rpm_runtime}` (it ships 3.9) and its "
        f"`{php.rpm_runtime}` is 8.0, so\n"
        f"# `Requires: {py.rpm_runtime}` or `Requires: {php.rpm_runtime}` would "
        "make the shim package\n"
        "# uninstallable on a distribution the release still supports. "
        "`Recommends:`\n"
        "# states the intent, shows in `dnf info`, is pulled by a plain `dnf "
        "install` when\n"
        "# available and skipped when it is not, and leaves the operator in "
        "control. A\n"
        "# host that follows the docs installs the matching interpreter first.\n"
        "#\n"
        "# `__os_install_post` is disabled so the payload stays byte-identical to "
        "the\n"
        "# bundle that was measured: a strip or a build-id relink would make the "
        "floor a\n"
        "# fact about a file nobody measured."
    )


def _prose_ownership() -> str:
    """The header's statement of the non-root invariant (`MB.69`).

    Prose names the steps plainly ("the install step", "each files block", "a
    `defattr(...)` line") so `^%install` stays greppable in the generated file;
    the only doubled sigils left are the macro *names*, which RPM would otherwise
    expand inside a comment.
    """
    return (
        "# # The packager writes the files, the package owns them\n"
        "#\n"
        "# `rpmbuild` runs as an ordinary user — a GitHub runner is one, and the\n"
        "# local container build drops to the caller with `setpriv` — so the "
        "install\n"
        "# step cannot `chown` the buildroot, and never tries: ownership is "
        "package\n"
        "# *metadata*, not a filesystem property of whoever built it. Each files\n"
        "# block therefore opens with a `defattr(-,root,root,-)` line, which "
        "records\n"
        "# every payload entry as `root:root` in the RPM header; the mode still "
        "comes\n"
        "# from the staged tree, because `scripts/build-rpm.sh` stages binaries "
        "`0755`\n"
        "# and modules `0644` with `install -m`. `scripts/build-rpm.sh` asserts the\n"
        "# recorded ownership of every payload entry after the build, and the "
        "container\n"
        "# build asserts it again before it copies each RPM out, so a spec that "
        "ever\n"
        "# loses that `defattr` line fails where it is written, not on a runner."
    )


_GLOBALS = """\
%global _build_id_links none
%global debug_package %{nil}
%global __os_install_post %{nil}"""

_VARIABLES = """\
%{!?blastit_version:%global blastit_version 0.0.0}
%{!?blastit_release:%global blastit_release 1}
%{!?blastit_bundle:%global blastit_bundle %{_builddir}/bundle}"""

_HEADER_FIELDS = """\
Name: blastit
Version: %{blastit_version}
Release: %{blastit_release}
Summary: Zero-trust application harness and sandbox"""

_CORE_METADATA = """\
License: Apache-2.0
URL: https://github.com/offworld-nexus/blastit
AutoReqProv: no
Requires: glibc >= %{blastit_glibc_core}
%if "%{blastit_libgcc_core}" == "1"
Requires: libgcc
%endif"""

_CORE_DESCRIPTION = """\
%description
Blastit runs 12-factor web applications as isolated per-route sandboxes, validates
every inbound byte, and keeps credentials behind protocol-aware capability proxies.
This package ships the interpreter-free server, the native language server, the
licence and the pure-Python helper package; the language shims are the
`blastit-python-*` and `blastit-php-*` subpackages beside it, and `blastit-node`
is the Node view addon."""


def _prose_node(node: languages.NodePackage) -> str:
    """The header's statement of the Node package's hard requirement (#517).

    Unlike a language shim, the Node addon is *useless* without the host's Node, so
    its `Requires:` is hard (`nodejs >= <min>`), and the RPM spec says why it is not
    the weak `Recommends:` the interpreter shims use.
    """
    return (
        "# # The Node view addon needs a hard Node, and says so\n"
        "#\n"
        f"# `{node.package}` `Requires: {node.rpm_requires}`: an `entrypoint node` view\n"
        "# runs in the host's Node, and an addon without one can serve nothing, so the\n"
        "# relation is hard where the language shims' is a `Recommends:`. One addon\n"
        "# serves every Node version (N-API is ABI-stable), so the package is per\n"
        "# architecture and libc, never per Node. It never `Provides:`/`Conflicts:`\n"
        "# nodejs, never bundles it, and never requires `npm`."
    )


# `cp -a` keeps the staging user on disk; the payload's *recorded* owner is the
# `%defattr` of every `%files` block below, which is what a non-root build needs
# and what the installed files get.
_INSTALL = """\
%install
rm -rf %{buildroot}
mkdir -p %{buildroot}
cp -a %{blastit_bundle}/usr %{buildroot}/"""

# `-` for the mode: each entry keeps the mode the staging tree gave it.
_CORE_FILES = """\
%files
%defattr(-,root,root,-)
%{_bindir}/blastit
%{_bindir}/blastit-lsp
%{_datadir}/blastit/LICENSE
%{_datadir}/blastit/python
%{_datadir}/blastit/lib/blastit
%{_datadir}/blastit/lib/blastit-lsp"""

# How a language names its package in prose: what the shim *is* (`Summary:` /
# `%description -n`) for each language the TSV may declare. A language without a
# template is an error, not a guessed sentence — the spec is read by operators.
_TEMPLATES = {
    "python": {
        "summary": "CPython {version} view shim for blastit",
        "description": (
            "The libblastit_{slug} shim lets blastit run Python WSGI views on "
            "CPython {version}. It is\n"
            "loaded into the host interpreter by the blastit binary; install it "
            "together with\n"
            "blastit, never instead of it."
        ),
    },
    "php": {
        "summary": "PHP {version} embedded SAPI shim for blastit",
        "description": (
            "The libblastit_{slug} shim lets blastit run PHP view scripts through "
            "the host's\n"
            "embedded NTS libphp {version}. It is loaded by the blastit binary; "
            "install it together\n"
            "with blastit and a PHP {version} embedded build, never instead of it."
        ),
    },
}

_NUMBERS = (
    "zero",
    "one",
    "two",
    "three",
    "four",
    "five",
    "six",
    "seven",
    "eight",
    "nine",
    "ten",
    "eleven",
    "twelve",
)


def _count_word(count: int) -> str:
    return _NUMBERS[count] if count < len(_NUMBERS) else str(count)


def _tags(rows: list[languages.Language]) -> str:
    """The per-package macro tags, `core` first: `` `core`, `py313`, ..., `node` ``."""
    tags = ("core", *(row.slug for row in rows), NODE_TAG)
    return ", ".join(f"`{tag}`" for tag in tags)


def _intro(rows: list[languages.Language]) -> str:
    return (
        "# Packs a staged Blastit bundle (`make install PREFIX=<dir>`) as "
        f"{_count_word(len(rows) + 2)} RPM\n"
        "# packages (`universal-distribution.md` §6.1, `MB.65`).\n"
        "#\n"
        "# `scripts/build-rpm.sh` drives this spec; it defines `blastit_version`,\n"
        "# `blastit_release`, `blastit_bundle` (the staged `/usr` tree) and — one "
        "pair per\n"
        "# package — `blastit_glibc_<tag>`/`blastit_libgcc_<tag>`: the floor\n"
        "# `scripts/check-portable-elf.sh --max-glibc` measured **for that "
        "package's own\n"
        "# ELFs** and whether its measured `DT_NEEDED` set needs `libgcc_s.so.1`. "
        "The tags\n"
        f"# are {_tags(rows)}. The spec's\n"
        "# only job is to move that tree into the buildroot and declare those "
        "measured\n"
        "# relationships; it never compiles anything."
    )


def _floors(rows: list[languages.Language]) -> str:
    lines = [
        "# Per-package measured floors, one pair each (see the header). The "
        "defaults are",
        "# the oldest glibc a gnu artifact may claim; `build-rpm.sh` always passes the",
        "# measured value, so a default only shows up in a hand-run rpmbuild.",
        # The core package's own pair, then one pair per TSV row.
        "%{!?blastit_glibc_core:%global blastit_glibc_core 2.17}",
        "%{!?blastit_libgcc_core:%global blastit_libgcc_core 0}",
    ]
    for slug in (*(row.slug for row in rows), NODE_TAG):
        lines.append(f"%{{!?blastit_glibc_{slug}:%global blastit_glibc_{slug} 2.17}}")
        lines.append(f"%{{!?blastit_libgcc_{slug}:%global blastit_libgcc_{slug} 0}}")
    return "\n".join(lines)


def _template(row: languages.Language) -> dict:
    template = _TEMPLATES.get(row.language)
    if template is None:
        raise CannotRender(
            f"{row.language}: no RPM package template for this language "
            f"(known: {', '.join(sorted(_TEMPLATES))})"
        )
    return template


def _package(row: languages.Language) -> str:
    template = _template(row)
    return "\n".join(
        [
            f"%package -n {row.package}",
            "Summary: " + template["summary"].format(**row._asdict()),
            f"Requires: glibc >= %{{blastit_glibc_{row.slug}}}",
            f'%if "%{{blastit_libgcc_{row.slug}}}" == "1"',
            "Requires: libgcc",
            "%endif",
            "Requires: blastit = %{version}-%{release}",
            "AutoReq: no",
            "AutoProv: no",
            f"Recommends: {row.rpm_runtime}",
        ]
    )


def _description(row: languages.Language) -> str:
    template = _template(row)
    return "\n".join(
        [
            f"%description -n {row.package}",
            template["description"].format(**row._asdict()),
        ]
    )


def _files(row: languages.Language) -> str:
    return "\n".join(
        [
            f"%files -n {row.package}",
            "%defattr(-,root,root,-)",
            f"%{{_datadir}}/blastit/lib/libblastit_{row.slug}-*.so",
        ]
    )


def _node_package(node: languages.NodePackage) -> str:
    """The Node subpackage: a hard `Requires:` on the host's Node (#517)."""
    return "\n".join(
        [
            f"%package -n {node.package}",
            "Summary: Node.js view addon for blastit (entrypoint node)",
            f"Requires: glibc >= %{{blastit_glibc_{NODE_TAG}}}",
            f'%if "%{{blastit_libgcc_{NODE_TAG}}}" == "1"',
            "Requires: libgcc",
            "%endif",
            "Requires: blastit = %{version}-%{release}",
            f"Requires: {node.rpm_requires}",
            "AutoReq: no",
            "AutoProv: no",
        ]
    )


def _node_description(node: languages.NodePackage) -> str:
    return "\n".join(
        [
            f"%description -n {node.package}",
            (
                "The libblastit_node shim is the Node-API addon that lets blastit serve\n"
                "`entrypoint node` views in the host's Node.js, version "
                f"{node.min_major} or later. The\n"
                "blastit binary loads it into that node; it needs no Node of its own and\n"
                "never bundles one. The package requires nodejs.\n"
                "Debian and Ubuntu ship a nodejs older than "
                f"{node.min_major}: install Node {node.min_major} or later first\n"
                f"(NodeSource, or any nodejs >= {node.min_major} package), or use the release "
                "archive with --user."
            ),
        ]
    )


def _node_files(node: languages.NodePackage) -> str:
    return "\n".join(
        [
            f"%files -n {node.package}",
            "%defattr(-,root,root,-)",
            "%{_datadir}/blastit/lib/libblastit_node-*.node",
        ]
    )


def render(rows: list[languages.Language], node: languages.NodePackage) -> str:
    """The whole spec, byte for byte, from the declared language rows and the Node package."""
    blocks = [
        # The header is one contiguous comment run: the generated intro, a `#`
        # separator, then the measured-floor rationale, the Node package's hard
        # requirement and the ownership invariant (`MB.69`).
        _intro(rows)
        + "\n#\n"
        + _prose_one_floor(rows)
        + "\n#\n"
        + _prose_node(node)
        + "\n#\n"
        + _prose_ownership(),
        _GLOBALS,
        _VARIABLES,
        _floors(rows),
        _HEADER_FIELDS,
        _CORE_METADATA,
        _CORE_DESCRIPTION,
    ]
    for row in rows:
        blocks.append(_package(row))
        blocks.append(_description(row))
    blocks.append(_node_package(node))
    blocks.append(_node_description(node))
    blocks.extend(["%prep", "%build", _INSTALL, _CORE_FILES])
    for row in rows:
        blocks.append(_files(row))
    blocks.append(_node_files(node))
    return "\n\n".join(blocks) + "\n"


def main(argv: list[str] | None = None) -> int:
    args = list(sys.argv[1:] if argv is None else argv)
    modes = {"--stdout": "stdout", "--write": "write", "--check": "check"}
    mode = "stdout"
    channel = languages.DEFAULT_CHANNEL
    index = 0
    while index < len(args):
        arg = args[index]
        if arg in ("-h", "--help"):
            sys.stdout.write(_USAGE)
            return 0
        if arg in modes:
            mode = modes[arg]
        elif arg == "--channel" or arg.startswith("--channel="):
            if arg == "--channel":
                index += 1
                if index >= len(args):
                    sys.stderr.write(
                        f"gen_spec: --channel needs stable|nightly\n{_USAGE}"
                    )
                    return 2
                channel = args[index]
            else:
                channel = arg.partition("=")[2]
        else:
            sys.stderr.write(f"gen_spec: unknown argument {arg}\n{_USAGE}")
            return 2
        index += 1
    if channel not in languages.CHANNELS:
        sys.stderr.write(
            f"gen_spec: unknown channel {channel!r}; expected one of "
            f"{', '.join(languages.CHANNELS)}\n{_USAGE}"
        )
        return 2

    try:
        rows = languages.rows_in_channel(languages.load(), channel)
        node = languages.node_package()
    except languages.LanguageError as error:
        sys.stderr.write(f"gen_spec: {error}\n")
        return 1

    try:
        generated = render(rows, node)
    except CannotRender as error:
        # A distinct exit code: this is "the table cannot be rendered", not
        # "the committed file is stale", and `--write` cannot fix it either.
        sys.stderr.write(f"gen_spec: cannot render packaging/languages.tsv: {error}\n")
        return 3
    if mode == "stdout":
        sys.stdout.write(generated)
        return 0
    if mode == "write":
        SPEC.write_text(generated, encoding="utf-8")
        sys.stdout.write(
            f"gen_spec: wrote {SPEC.relative_to(SCRIPT_DIR.parent.parent)}\n"
        )
        return 0

    try:
        committed = SPEC.read_text(encoding="utf-8")
    except OSError as error:
        sys.stderr.write(f"gen_spec: {SPEC}: {error.strerror or error}\n")
        return 1
    if committed == generated:
        return 0
    shown = SPEC.relative_to(SCRIPT_DIR.parent.parent)
    diff = difflib.unified_diff(
        committed.splitlines(keepends=True),
        generated.splitlines(keepends=True),
        fromfile=f"a/{shown}",
        tofile=f"b/{shown}",
    )
    sys.stderr.writelines(diff)
    sys.stderr.write(
        f"gen_spec: {shown} is stale: run `scripts/rpm/gen_spec.py --write`\n"
    )
    return 1


if __name__ == "__main__":
    raise SystemExit(main())
