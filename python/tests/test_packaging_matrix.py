"""Every packaging output carries every minor its channel ships (#271).

`scripts/build-rpm.sh --channel nightly` packaged the committed stable spec, which
has no `blastit-python-3.16`, while the nightly channel built
`libblastit_py316-*.so`. rpmbuild refused the unpackaged file and the nightly RPM
job went red. The matrix declared 3.16 for nightly; nothing compared that
declaration with the spec the RPM build read.

This protects `TESTING_PLAN.md` §3: "System packages (`apt` and `dnf`)" installs
the same CPython and PHP minors the package set names, and the nightly bullet
adds 3.16 on the nightly channel. Each test runs the real generators and listings
for each channel and asserts that every output names every minor of that channel:

* the RPM spec (`gen_spec.py --stdout`, the spec `build-rpm.sh --print-spec`
  prints, and the spec a fake `rpmbuild` is handed by a real build),
* the package sets (`packaging/package-set.sh --names`, `build-deb.sh` and
  `build-rpm.sh --print-set`),
* the matrix (`platform_matrix.py --matrix packages | py-shims | shims`).

A missing minor fails with that minor and the output that lacks it. Nothing here
needs Docker, rpmbuild or dpkg: the build test stands a fake `rpmbuild` on PATH.
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from typing import NamedTuple

REPO = Path(__file__).resolve().parents[2]
SCRIPTS = REPO / "scripts"
COMMITTED_SPEC = SCRIPTS / "rpm" / "blastit.spec"
GEN_SPEC = SCRIPTS / "rpm" / "gen_spec.py"
BUILD_RPM = SCRIPTS / "build-rpm.sh"
BUILD_DEB = SCRIPTS / "build-deb.sh"
PACKAGE_SET = REPO / "packaging" / "package-set.sh"
PLATFORM_MATRIX = SCRIPTS / "platform_matrix.py"

# The loaders are imported, never copied: `platform_matrix` reads the one table
# through `languages`, and this suite asks the matrix which minors a channel ships.
sys.path.insert(0, str(SCRIPTS))
import languages
import platform_matrix

CHANNELS = languages.CHANNELS


class Shim(NamedTuple):
    language: str  # "python" or "php"
    minor: str  # "3.16"
    package: str  # "blastit-python-3.16"
    slug: str  # "py316"


def shims_of(channel: str) -> list[Shim]:
    """One shim package per minor `channel` ships, as the matrix declares them."""
    by_language = {
        "python": platform_matrix.py_minors(channel),
        "php": platform_matrix.php_minors(channel),
    }
    return [
        Shim(language, minor, languages.package_name(language, minor), slug)
        for language, minors in by_language.items()
        for minor, slug in minors.items()
    ]


def nightly_only_shims() -> list[Shim]:
    stable = {(s.language, s.minor) for s in shims_of("stable")}
    return [s for s in shims_of("nightly") if (s.language, s.minor) not in stable]


def _run(*argv: str) -> str:
    result = subprocess.run(
        list(argv), capture_output=True, text=True, check=False, cwd=REPO
    )
    if result.returncode != 0:
        raise AssertionError(
            f"{' '.join(argv)} exited {result.returncode}: {result.stderr.strip()}"
        )
    return result.stdout


def generated_spec(channel: str) -> str:
    return _run(sys.executable, str(GEN_SPEC), "--channel", channel, "--stdout")


def built_spec(channel: str) -> str:
    """The spec `build-rpm.sh` packages for `channel` (its `--print-spec`)."""
    return _run("bash", str(BUILD_RPM), "--channel", channel, "--print-spec")


def package_set_names(channel: str) -> list[str]:
    return _run("bash", str(PACKAGE_SET), "--channel", channel, "--names").split()


def print_set_names(script: Path, channel: str) -> list[str]:
    rows = _run("bash", str(script), "--channel", channel, "--print-set")
    return [row.split("\t", 1)[0] for row in rows.splitlines() if row]


def matrix_legs(family: str, channel: str) -> list[dict]:
    text = _run(
        sys.executable, str(PLATFORM_MATRIX), "--matrix", family, "--channel", channel
    )
    return json.loads(text)["include"]


# --- the spec, read as blank-line-separated stanzas ----------------------------


def _stanza(spec: str, head: str) -> str | None:
    """The stanza whose first line is exactly `head`, or None when there is none."""
    for block in spec.split("\n\n"):
        if block.splitlines()[:1] == [head]:
            return block
    return None


def _without_stanza(spec: str, head: str) -> str:
    """`spec` with the stanza whose first line is `head` removed."""
    return "\n\n".join(
        block for block in spec.split("\n\n") if block.splitlines()[:1] != [head]
    )


# --- the checks: pure functions of one output, so a test can feed one a mutant ---


def spec_problems(channel: str, spec: str, shims: list[Shim], source: str) -> list[str]:
    """One problem per shim the spec does not package, naming its minor."""
    problems = []
    for shim in shims:
        glob = f"%{{_datadir}}/blastit/lib/libblastit_{shim.slug}-*.so"
        missing = []
        if _stanza(spec, f"%package -n {shim.package}") is None:
            missing.append(f"no `%package -n {shim.package}`")
        files = _stanza(spec, f"%files -n {shim.package}")
        if files is None:
            missing.append(f"no `%files -n {shim.package}` block")
        elif glob not in files.splitlines():
            missing.append(f"its `%files -n {shim.package}` block lacks {glob}")
        if missing:
            problems.append(
                f"{channel}: {source} does not package the {shim.language} "
                f"{shim.minor} shim ({'; '.join(missing)})"
            )
    return problems


def missing_packages(
    channel: str, source: str, names: list[str], shims: list[Shim]
) -> list[str]:
    return [
        f"{channel}: {source} does not list {shim.package}, the "
        f"{shim.language} {shim.minor} package"
        for shim in shims
        if shim.package not in names
    ]


def missing_legs(
    channel: str, source: str, legs: list[dict], shims: list[Shim]
) -> list[str]:
    minors = {leg["minor"] for leg in legs}
    return [
        f"{channel}: {source} has no leg for {shim.language} {shim.minor} "
        f"({shim.package})"
        for shim in shims
        if shim.minor not in minors
    ]


def packaging_problems(channel: str) -> list[str]:
    shims = shims_of(channel)
    python = [shim for shim in shims if shim.language == "python"]
    php = [shim for shim in shims if shim.language == "php"]
    problems = spec_problems(
        channel,
        generated_spec(channel),
        shims,
        f"gen_spec.py --channel {channel} --stdout",
    )
    problems += spec_problems(
        channel,
        built_spec(channel),
        shims,
        f"build-rpm.sh --channel {channel} --print-spec",
    )
    problems += missing_packages(
        channel,
        f"packaging/package-set.sh --channel {channel} --names",
        package_set_names(channel),
        shims,
    )
    problems += missing_packages(
        channel,
        f"build-deb.sh --channel {channel} --print-set",
        print_set_names(BUILD_DEB, channel),
        shims,
    )
    problems += missing_packages(
        channel,
        f"build-rpm.sh --channel {channel} --print-set",
        print_set_names(BUILD_RPM, channel),
        shims,
    )
    for leg in matrix_legs("packages", channel):
        problems += missing_packages(
            channel,
            f"platform_matrix.py --matrix packages --channel {channel} "
            f"(leg {leg['name']}) set",
            leg["set"],
            shims,
        )
    problems += missing_legs(
        channel,
        f"platform_matrix.py --matrix py-shims --channel {channel}",
        matrix_legs("py-shims", channel),
        python,
    )
    problems += missing_legs(
        channel,
        f"platform_matrix.py --matrix shims --channel {channel}",
        matrix_legs("shims", channel),
        php,
    )
    return problems


class EveryChannelPackagesEveryMinor(unittest.TestCase):
    def test_each_channel_packages_each_declared_minor(self) -> None:
        for channel in CHANNELS:
            with self.subTest(channel=channel):
                problems = packaging_problems(channel)
                if problems:
                    self.fail("\n".join(problems))


class NightlyRpmBuild(unittest.TestCase):
    """#271: the nightly RPM build packaged the stable spec and lost the nightly shim."""

    def test_the_build_renders_the_nightly_spec_and_the_committed_one_stays_stable(
        self,
    ) -> None:
        nightly_only = nightly_only_shims()
        if not nightly_only:
            self.fail(
                "packaging/languages.tsv has no nightly-only minor, so #271 has nothing to prove"
            )
        committed = COMMITTED_SPEC.read_text(encoding="utf-8")
        printed = built_spec("nightly")
        for shim in nightly_only:
            if _stanza(printed, f"%files -n {shim.package}") is None:
                self.fail(
                    f"build-rpm.sh --channel nightly --print-spec has no "
                    f"`%files -n {shim.package}` block for the nightly-only "
                    f"{shim.language} {shim.minor} shim"
                )
            if shim.package in committed:
                self.fail(
                    f"scripts/rpm/blastit.spec names {shim.package}, a nightly-only "
                    "package: the committed spec must stay the stable rendering"
                )
        self.maxDiff = None
        self.assertEqual(
            built_spec("stable"),
            committed,
            "build-rpm.sh --channel stable --print-spec differs from scripts/rpm/blastit.spec",
        )

    def test_the_committed_stable_spec_fails_the_nightly_check_on_the_nightly_minors(
        self,
    ) -> None:
        # The bug, reproduced on the file the nightly build used to package: it must
        # fail on exactly the nightly-only shims, each named by its minor.
        expected = nightly_only_shims()
        problems = spec_problems(
            "nightly",
            COMMITTED_SPEC.read_text(encoding="utf-8"),
            shims_of("nightly"),
            "scripts/rpm/blastit.spec",
        )
        if len(problems) != len(expected):
            names = ", ".join(shim.package for shim in expected)
            self.fail(
                f"the committed spec should fail the nightly check on exactly "
                f"{names}, but it reports {len(problems)} problem(s):\n"
                + "\n".join(problems)
            )
        for index, shim in enumerate(expected):
            problem = problems[index]
            if shim.minor not in problem or shim.package not in problem:
                self.fail(f"the problem for {shim.package} does not name it: {problem}")


class BuildHandsRpmbuildTheChannelSpec(unittest.TestCase):
    """A real `build-rpm.sh --channel nightly` run, with a fake `rpmbuild` on PATH.

    The fake records its argv, keeps the spec it was handed and writes one
    placeholder RPM per `%package` that spec names, so `build-rpm.sh`'s own
    set check runs. The bundle is staged from copies of a real ELF, which passes
    the same readelf floor and layout checks a shipped bundle does.
    """

    def test_rpmbuild_is_handed_the_nightly_spec_with_the_nightly_only_minor(
        self,
    ) -> None:
        if not shutil.which("readelf") or not shutil.which("true"):
            self.skipTest(
                "needs readelf and a dynamically linked `true` to stage a bundle"
            )
        if not shutil.which("cc"):
            self.skipTest("needs a C compiler to build the Node-API addon fixture")
        if shutil.which("rpm"):
            self.skipTest(
                "the fake rpmbuild writes placeholder RPMs that `rpm -qp` would refuse; "
                "a host with rpm runs the real payload check"
            )
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            bundle = root / "bundle"
            shims = shims_of("nightly")
            _stage_bundle(bundle, shims)
            fakes = root / "bin"
            fakes.mkdir()
            rpmbuild = fakes / "rpmbuild"
            rpmbuild.write_text(FAKE_RPMBUILD, encoding="utf-8")
            rpmbuild.chmod(0o755)
            record = root / "record"
            record.mkdir()
            scratch = root / "scratch"
            scratch.mkdir()
            out = root / "out"
            env = {
                **os.environ,
                "PATH": f"{fakes}{os.pathsep}{os.environ.get('PATH', os.defpath)}",
                "TMPDIR": str(scratch),
                "FAKE_RPMBUILD_RECORD": str(record),
            }
            result = subprocess.run(
                [
                    "bash",
                    str(BUILD_RPM),
                    "--channel",
                    "nightly",
                    "--version",
                    "0.2.1",
                    "--release",
                    "1",
                    "--bundle",
                    str(bundle),
                    "--out",
                    str(out),
                ],
                capture_output=True,
                text=True,
                check=False,
                cwd=REPO,
                env=env,
            )
            if result.returncode != 0:
                self.fail(
                    f"build-rpm.sh --channel nightly exited {result.returncode}:\n"
                    f"{result.stderr}"
                )
            argv = (record / "argv").read_text(encoding="utf-8")
            handed = (record / "spec.copy").read_text(encoding="utf-8")
        if str(COMMITTED_SPEC) in argv:
            self.fail(
                "rpmbuild was handed the committed stable spec, not the nightly rendering"
            )
        for shim in nightly_only_shims():
            if _stanza(handed, f"%files -n {shim.package}") is None:
                self.fail(
                    f"the spec rpmbuild was handed has no `%files -n {shim.package}` "
                    f"block for the nightly-only {shim.language} {shim.minor} shim"
                )
        self.maxDiff = None
        self.assertEqual(
            handed,
            generated_spec("nightly"),
            "the spec rpmbuild was handed differs from gen_spec.py --channel nightly --stdout",
        )


FAKE_RPMBUILD = r"""#!/usr/bin/env bash
set -euo pipefail
printf '%s\n' "$*" >>"$FAKE_RPMBUILD_RECORD/argv"
spec="" top="" version="" release="" target=""
while [ "$#" -gt 0 ]; do
    case "$1" in
        -bb) spec=$2; shift 2 ;;
        --define)
            case "$2" in
                _topdir\ *) top=${2#_topdir } ;;
                blastit_version\ *) version=${2#blastit_version } ;;
                blastit_release\ *) release=${2#blastit_release } ;;
            esac
            shift 2
            ;;
        --target) target=$2; shift 2 ;;
        *) shift ;;
    esac
done
cp "$spec" "$FAKE_RPMBUILD_RECORD/spec.copy"
mkdir -p "$top/RPMS/$target"
for name in $(sed -n 's/^%package -n //p' "$spec") blastit; do
    : >"$top/RPMS/$target/$name-$version-$release.$target.rpm"
done
"""


def _build_addon(addon: Path, scratch: Path) -> None:
    """A shared object whose only export is the Node-API module entry point.

    It calls `puts`, so it imports a versioned libc symbol: the package floor is
    measured from `GLIBC_` versions, and a shipped addon always carries one.
    """
    source = scratch / "addon.c"
    source.write_text(
        "#include <stdio.h>\n"
        "void *napi_register_module_v1(void *env, void *exports) {\n"
        "    puts((const char *)exports);\n"
        "    return env;\n"
        "}\n",
        encoding="utf-8",
    )
    subprocess.run(
        ["cc", "-shared", "-fPIC", "-o", str(addon), str(source)],
        capture_output=True,
        text=True,
        check=True,
    )


def _stage_bundle(bundle: Path, shims: list[Shim]) -> None:
    """A `make install PREFIX=` tree whose every ELF is a copy of `true`."""
    share = bundle / "share" / "blastit"
    lib = share / "lib"
    lib.mkdir(parents=True)
    (bundle / "bin").mkdir()
    true = Path(os.path.realpath(shutil.which("true") or "/bin/true"))
    names = ["blastit", "blastit-lsp"]
    names += [f"libblastit_{shim.slug}-x86_64-gnu.so" for shim in shims]
    for name in names:
        copy = lib / name
        shutil.copyfile(true, copy)
        copy.chmod(0o755)
    # `blastit-node` (#517) ships exactly one Node-API addon, mode 0644 like the
    # real one: `build-rpm.sh` owns it, so a bundle without it is refused. It must
    # export `napi_register_module_v1` (the payload check reads it), so it is a
    # one-function shared object, not a copy of `true`.
    addon = lib / "libblastit_node-x86_64-gnu.node"
    _build_addon(addon, bundle.parent)
    addon.chmod(0o644)
    for name in ("blastit", "blastit-lsp"):
        (bundle / "bin" / name).symlink_to(f"../share/blastit/lib/{name}")
    (share / "LICENSE").write_text("fixture\n", encoding="utf-8")
    package = share / "python" / "blastit"
    package.mkdir(parents=True)
    for module in ("__init__", "__main__", "_blastit", "_check_pytest"):
        (package / f"{module}.py").write_text("", encoding="utf-8")


class TheCheckBites(unittest.TestCase):
    """A dropped minor in any output fails, and the failure names that minor."""

    def test_removing_one_minor_from_an_output_fails_and_names_that_minor(self) -> None:
        for channel in CHANNELS:
            with self.subTest(channel=channel):
                shims = shims_of(channel)
                spec = generated_spec(channel)
                names = package_set_names(channel)
                legs = {
                    "py-shims": matrix_legs("py-shims", channel),
                    "shims": matrix_legs("shims", channel),
                }
                for target in shims:
                    family = "py-shims" if target.language == "python" else "shims"
                    cases = {
                        "rendered spec": spec_problems(
                            channel,
                            _without_stanza(spec, f"%files -n {target.package}"),
                            shims,
                            "gen_spec.py --stdout",
                        ),
                        "package set": missing_packages(
                            channel,
                            "packaging/package-set.sh --names",
                            [name for name in names if name != target.package],
                            shims,
                        ),
                        f"matrix {family}": missing_legs(
                            channel,
                            f"platform_matrix.py --matrix {family}",
                            [
                                leg
                                for leg in legs[family]
                                if leg["minor"] != target.minor
                            ],
                            [s for s in shims if s.language == target.language],
                        ),
                    }
                    for output, problems in cases.items():
                        if len(problems) != 1 or target.minor not in problems[0]:
                            self.fail(
                                f"removing {target.package} (minor {target.minor}) from "
                                f"the {output} of {channel} did not fail with exactly one "
                                f"problem naming {target.minor}: {problems}"
                            )


class UnknownChannelIsAUsageError(unittest.TestCase):
    """#277: an unknown `--channel` is a usage error (exit 2), not a runtime failure.

    The values are the ones a caller can really pass: a typo, the empty string, a
    valid list read as one word (`stable nightly`) and a valid name with a trailing
    space. Only a whole-word match is accepted, so each of them must be refused.
    """

    BAD_CHANNELS = ("bogus", "", "stable nightly", "stable ")

    def test_an_unknown_channel_exits_2_and_names_every_valid_channel(self) -> None:
        for script in (BUILD_RPM, BUILD_DEB):
            for channel in self.BAD_CHANNELS:
                for extra in ([], ["--print-set"]):
                    argv = ["bash", str(script), "--channel", channel, *extra]
                    with self.subTest(script=script.name, channel=channel, extra=extra):
                        result = subprocess.run(
                            argv, capture_output=True, text=True, check=False, cwd=REPO
                        )
                        self.assertEqual(
                            result.returncode,
                            2,
                            f"{script.name} exited {result.returncode} for --channel "
                            f"{channel!r}, not the usage error 2: "
                            f"{result.stderr.strip()}",
                        )
                        self.assertEqual(
                            result.stdout,
                            "",
                            f"{script.name} printed to stdout on a usage error",
                        )
                        if channel:
                            self.assertIn(
                                channel,
                                result.stderr,
                                f"{script.name} does not echo the bad channel "
                                f"{channel!r}: {result.stderr.strip()}",
                            )
                        for valid in CHANNELS:
                            self.assertIn(
                                valid,
                                result.stderr,
                                f"{script.name} does not name the valid channel "
                                f"{valid}: {result.stderr.strip()}",
                            )


class BundleAndSetScriptsRefuseAnUnknownChannel(unittest.TestCase):
    """#294: the bundle builder, the layout checker and `package-set.sh` share one rule.

    Each used to match the channel as a substring of `stable nightly`, so a value
    such as `stable nightly` slipped past, and the first two exited 1 (a runtime
    failure) instead of the usage error 2. They now all call the loader's
    `blastit_channel_is_valid`; each is run for real, against empty scratch
    directories, so a refusal can only come from the channel check.
    """

    BAD_CHANNELS = UnknownChannelIsAUsageError.BAD_CHANNELS

    def _argv(self, name: str, scratch: Path, channel: str) -> list[str]:
        empty = scratch / "empty"
        empty.mkdir(exist_ok=True)
        return {
            "build-package-bundle.sh": [
                "bash",
                str(SCRIPTS / "build-package-bundle.sh"),
                "--out",
                str(scratch / "out"),
                "--shim-dir",
                str(empty),
                "--py-shim-dir",
                str(empty),
                "--channel",
                channel,
            ],
            "check-bundle-layout.sh": [
                "bash",
                str(SCRIPTS / "check-bundle-layout.sh"),
                "--channel",
                channel,
                str(empty),
            ],
            "package-set.sh": [
                "bash",
                str(PACKAGE_SET),
                "--channel",
                channel,
                "--names",
            ],
        }[name]

    def _run(self, name: str, channel: str) -> subprocess.CompletedProcess[str]:
        with tempfile.TemporaryDirectory() as tmp:
            return subprocess.run(
                self._argv(name, Path(tmp), channel),
                capture_output=True,
                text=True,
                check=False,
                cwd=REPO,
            )

    NAMES = ("build-package-bundle.sh", "check-bundle-layout.sh", "package-set.sh")

    def test_an_unknown_channel_exits_2_and_names_every_valid_channel(self) -> None:
        for name in self.NAMES:
            for channel in self.BAD_CHANNELS:
                with self.subTest(script=name, channel=channel):
                    result = self._run(name, channel)
                    self.assertEqual(
                        result.returncode,
                        2,
                        f"{name} exited {result.returncode} for --channel {channel!r}, "
                        f"not the usage error 2: {result.stderr.strip()}",
                    )
                    self.assertEqual(
                        result.stdout,
                        "",
                        f"{name} printed to stdout on a usage error",
                    )
                    if channel:
                        self.assertIn(
                            channel,
                            result.stderr,
                            f"{name} does not echo the bad channel {channel!r}: "
                            f"{result.stderr.strip()}",
                        )
                    for valid in CHANNELS:
                        self.assertIn(
                            valid,
                            result.stderr,
                            f"{name} does not name the valid channel {valid}: "
                            f"{result.stderr.strip()}",
                        )

    def test_a_declared_channel_passes_the_channel_check(self) -> None:
        for name in self.NAMES:
            for channel in CHANNELS:
                with self.subTest(script=name, channel=channel):
                    result = self._run(name, channel)
                    self.assertNotEqual(
                        result.returncode,
                        2,
                        f"{name} refused the declared channel {channel!r} as a usage "
                        f"error: {result.stderr.strip()}",
                    )
                    for refusal in ("is not one of", "unknown channel"):
                        self.assertNotIn(
                            refusal,
                            result.stderr,
                            f"{name} printed a channel refusal for the declared "
                            f"channel {channel!r}: {result.stderr.strip()}",
                        )
                    if name == "package-set.sh":
                        self.assertEqual(
                            result.returncode,
                            0,
                            f"package-set.sh --channel {channel} --names exited "
                            f"{result.returncode}: {result.stderr.strip()}",
                        )


if __name__ == "__main__":
    unittest.main()
