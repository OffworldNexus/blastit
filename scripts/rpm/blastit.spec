# Packs a staged Blastit bundle (`make install PREFIX=<dir>`) as nine RPM
# packages (`universal-distribution.md` §6.1, `MB.65`).
#
# `scripts/build-rpm.sh` drives this spec; it defines `blastit_version`,
# `blastit_release`, `blastit_bundle` (the staged `/usr` tree) and — one pair per
# package — `blastit_glibc_<tag>`/`blastit_libgcc_<tag>`: the floor
# `scripts/check-portable-elf.sh --max-glibc` measured **for that package's own
# ELFs** and whether its measured `DT_NEEDED` set needs `libgcc_s.so.1`. The tags
# are `core`, `py313`, `py314`, `py315`, `php83`, `php84`, `php85`, `php86`, `node`. The spec's
# only job is to move that tree into the buildroot and declare those measured
# relationships; it never compiles anything.
#
# # One floor per package, never the bundle's maximum
#
# `scripts/build-deb.sh` measures `blastit`+`blastit-lsp` for the core and each
# shim for its own package, and this spec is the RPM mirror of that: the core
# `Requires: glibc >= %%{blastit_glibc_core}` (2.34 on today's artifacts) and
# `blastit-php-8.6` `Requires: glibc >= %%{blastit_glibc_php86}` (2.17), so a
# shim does not demand a newer glibc than its own bytes need. `libgcc` is
# declared only where the measured `DT_NEEDED` set carries `libgcc_s.so.1`
# (the binaries and the CPython shims; not the PHP shims).
#
# `AutoReqProv: no` is deliberate: RPM's automatic dependency generator would
# walk the shims and invent `libphp.so.*` / `libpython3.*` requirements for
# libraries Blastit `dlopen`s at run time and does not link. It is a *package*
# header, so every `%package -n` below restates it as `AutoReq: no`/`AutoProv:
# no` — without that, the subpackages (and only they) get generated
# `libc.so.6(GLIBC_2.x)` requirements that nobody measured.
#
# # The interpreter relationship is weak, and has to be
#
# Every shim package — `blastit-python-*` and `blastit-php-*` — carries the
# matching distro runtime as a **`Recommends:`**, exactly as
# `scripts/build-deb.sh`'s control files do (`Recommends: python3.15` /
# `Recommends: libphp8.6-embed` there, `Recommends: python3.15` /
# `Recommends: php-embedded` here, because RPM distributions name no interpreter
# package per minor). RPM distributions cannot back a hard requirement: Rocky 9
# has **no** `python3.15` (it ships 3.9) and its `php-embedded` is 8.0, so
# `Requires: python3.15` or `Requires: php-embedded` would make the shim package
# uninstallable on a distribution the release still supports. `Recommends:`
# states the intent, shows in `dnf info`, is pulled by a plain `dnf install` when
# available and skipped when it is not, and leaves the operator in control. A
# host that follows the docs installs the matching interpreter first.
#
# `__os_install_post` is disabled so the payload stays byte-identical to the
# bundle that was measured: a strip or a build-id relink would make the floor a
# fact about a file nobody measured.
#
# # The Node view addon needs a hard Node, and says so
#
# `blastit-node` `Requires: nodejs >= 22`: an `entrypoint node` view
# runs in the host's Node, and an addon without one can serve nothing, so the
# relation is hard where the language shims' is a `Recommends:`. One addon
# serves every Node version (N-API is ABI-stable), so the package is per
# architecture and libc, never per Node. It never `Provides:`/`Conflicts:`
# nodejs, never bundles it, and never requires `npm`.
#
# # The packager writes the files, the package owns them
#
# `rpmbuild` runs as an ordinary user — a GitHub runner is one, and the
# local container build drops to the caller with `setpriv` — so the install
# step cannot `chown` the buildroot, and never tries: ownership is package
# *metadata*, not a filesystem property of whoever built it. Each files
# block therefore opens with a `defattr(-,root,root,-)` line, which records
# every payload entry as `root:root` in the RPM header; the mode still comes
# from the staged tree, because `scripts/build-rpm.sh` stages binaries `0755`
# and modules `0644` with `install -m`. `scripts/build-rpm.sh` asserts the
# recorded ownership of every payload entry after the build, and the container
# build asserts it again before it copies each RPM out, so a spec that ever
# loses that `defattr` line fails where it is written, not on a runner.

%global _build_id_links none
%global debug_package %{nil}
%global __os_install_post %{nil}

%{!?blastit_version:%global blastit_version 0.0.0}
%{!?blastit_release:%global blastit_release 1}
%{!?blastit_bundle:%global blastit_bundle %{_builddir}/bundle}

# Per-package measured floors, one pair each (see the header). The defaults are
# the oldest glibc a gnu artifact may claim; `build-rpm.sh` always passes the
# measured value, so a default only shows up in a hand-run rpmbuild.
%{!?blastit_glibc_core:%global blastit_glibc_core 2.17}
%{!?blastit_libgcc_core:%global blastit_libgcc_core 0}
%{!?blastit_glibc_py313:%global blastit_glibc_py313 2.17}
%{!?blastit_libgcc_py313:%global blastit_libgcc_py313 0}
%{!?blastit_glibc_py314:%global blastit_glibc_py314 2.17}
%{!?blastit_libgcc_py314:%global blastit_libgcc_py314 0}
%{!?blastit_glibc_py315:%global blastit_glibc_py315 2.17}
%{!?blastit_libgcc_py315:%global blastit_libgcc_py315 0}
%{!?blastit_glibc_php83:%global blastit_glibc_php83 2.17}
%{!?blastit_libgcc_php83:%global blastit_libgcc_php83 0}
%{!?blastit_glibc_php84:%global blastit_glibc_php84 2.17}
%{!?blastit_libgcc_php84:%global blastit_libgcc_php84 0}
%{!?blastit_glibc_php85:%global blastit_glibc_php85 2.17}
%{!?blastit_libgcc_php85:%global blastit_libgcc_php85 0}
%{!?blastit_glibc_php86:%global blastit_glibc_php86 2.17}
%{!?blastit_libgcc_php86:%global blastit_libgcc_php86 0}
%{!?blastit_glibc_node:%global blastit_glibc_node 2.17}
%{!?blastit_libgcc_node:%global blastit_libgcc_node 0}

Name: blastit
Version: %{blastit_version}
Release: %{blastit_release}
Summary: Zero-trust application harness and sandbox

License: Apache-2.0
URL: https://github.com/offworld-nexus/blastit
AutoReqProv: no
Requires: glibc >= %{blastit_glibc_core}
%if "%{blastit_libgcc_core}" == "1"
Requires: libgcc
%endif

%description
Blastit runs 12-factor web applications as isolated per-route sandboxes, validates
every inbound byte, and keeps credentials behind protocol-aware capability proxies.
This package ships the interpreter-free server, the native language server, the
licence and the pure-Python helper package; the language shims are the
`blastit-python-*` and `blastit-php-*` subpackages beside it, and `blastit-node`
is the Node view addon.

%package -n blastit-python-3.13
Summary: CPython 3.13 view shim for blastit
Requires: glibc >= %{blastit_glibc_py313}
%if "%{blastit_libgcc_py313}" == "1"
Requires: libgcc
%endif
Requires: blastit = %{version}-%{release}
AutoReq: no
AutoProv: no
Recommends: python3.13

%description -n blastit-python-3.13
The libblastit_py313 shim lets blastit run Python WSGI views on CPython 3.13. It is
loaded into the host interpreter by the blastit binary; install it together with
blastit, never instead of it.

%package -n blastit-python-3.14
Summary: CPython 3.14 view shim for blastit
Requires: glibc >= %{blastit_glibc_py314}
%if "%{blastit_libgcc_py314}" == "1"
Requires: libgcc
%endif
Requires: blastit = %{version}-%{release}
AutoReq: no
AutoProv: no
Recommends: python3.14

%description -n blastit-python-3.14
The libblastit_py314 shim lets blastit run Python WSGI views on CPython 3.14. It is
loaded into the host interpreter by the blastit binary; install it together with
blastit, never instead of it.

%package -n blastit-python-3.15
Summary: CPython 3.15 view shim for blastit
Requires: glibc >= %{blastit_glibc_py315}
%if "%{blastit_libgcc_py315}" == "1"
Requires: libgcc
%endif
Requires: blastit = %{version}-%{release}
AutoReq: no
AutoProv: no
Recommends: python3.15

%description -n blastit-python-3.15
The libblastit_py315 shim lets blastit run Python WSGI views on CPython 3.15. It is
loaded into the host interpreter by the blastit binary; install it together with
blastit, never instead of it.

%package -n blastit-php-8.3
Summary: PHP 8.3 embedded SAPI shim for blastit
Requires: glibc >= %{blastit_glibc_php83}
%if "%{blastit_libgcc_php83}" == "1"
Requires: libgcc
%endif
Requires: blastit = %{version}-%{release}
AutoReq: no
AutoProv: no
Recommends: php-embedded

%description -n blastit-php-8.3
The libblastit_php83 shim lets blastit run PHP view scripts through the host's
embedded NTS libphp 8.3. It is loaded by the blastit binary; install it together
with blastit and a PHP 8.3 embedded build, never instead of it.

%package -n blastit-php-8.4
Summary: PHP 8.4 embedded SAPI shim for blastit
Requires: glibc >= %{blastit_glibc_php84}
%if "%{blastit_libgcc_php84}" == "1"
Requires: libgcc
%endif
Requires: blastit = %{version}-%{release}
AutoReq: no
AutoProv: no
Recommends: php-embedded

%description -n blastit-php-8.4
The libblastit_php84 shim lets blastit run PHP view scripts through the host's
embedded NTS libphp 8.4. It is loaded by the blastit binary; install it together
with blastit and a PHP 8.4 embedded build, never instead of it.

%package -n blastit-php-8.5
Summary: PHP 8.5 embedded SAPI shim for blastit
Requires: glibc >= %{blastit_glibc_php85}
%if "%{blastit_libgcc_php85}" == "1"
Requires: libgcc
%endif
Requires: blastit = %{version}-%{release}
AutoReq: no
AutoProv: no
Recommends: php-embedded

%description -n blastit-php-8.5
The libblastit_php85 shim lets blastit run PHP view scripts through the host's
embedded NTS libphp 8.5. It is loaded by the blastit binary; install it together
with blastit and a PHP 8.5 embedded build, never instead of it.

%package -n blastit-php-8.6
Summary: PHP 8.6 embedded SAPI shim for blastit
Requires: glibc >= %{blastit_glibc_php86}
%if "%{blastit_libgcc_php86}" == "1"
Requires: libgcc
%endif
Requires: blastit = %{version}-%{release}
AutoReq: no
AutoProv: no
Recommends: php-embedded

%description -n blastit-php-8.6
The libblastit_php86 shim lets blastit run PHP view scripts through the host's
embedded NTS libphp 8.6. It is loaded by the blastit binary; install it together
with blastit and a PHP 8.6 embedded build, never instead of it.

%package -n blastit-node
Summary: Node.js view addon for blastit (entrypoint node)
Requires: glibc >= %{blastit_glibc_node}
%if "%{blastit_libgcc_node}" == "1"
Requires: libgcc
%endif
Requires: blastit = %{version}-%{release}
Requires: nodejs >= 22
AutoReq: no
AutoProv: no

%description -n blastit-node
The libblastit_node shim is the Node-API addon that lets blastit serve
`entrypoint node` views in the host's Node.js, version 22 or later. The
blastit binary loads it into that node; it needs no Node of its own and
never bundles one. The package requires nodejs.
Debian and Ubuntu ship a nodejs older than 22: install Node 22 or later first
(NodeSource, or any nodejs >= 22 package), or use the release archive with --user.

%prep

%build

%install
rm -rf %{buildroot}
mkdir -p %{buildroot}
cp -a %{blastit_bundle}/usr %{buildroot}/

%files
%defattr(-,root,root,-)
%{_bindir}/blastit
%{_bindir}/blastit-lsp
%{_datadir}/blastit/LICENSE
%{_datadir}/blastit/python
%{_datadir}/blastit/lib/blastit
%{_datadir}/blastit/lib/blastit-lsp

%files -n blastit-python-3.13
%defattr(-,root,root,-)
%{_datadir}/blastit/lib/libblastit_py313-*.so

%files -n blastit-python-3.14
%defattr(-,root,root,-)
%{_datadir}/blastit/lib/libblastit_py314-*.so

%files -n blastit-python-3.15
%defattr(-,root,root,-)
%{_datadir}/blastit/lib/libblastit_py315-*.so

%files -n blastit-php-8.3
%defattr(-,root,root,-)
%{_datadir}/blastit/lib/libblastit_php83-*.so

%files -n blastit-php-8.4
%defattr(-,root,root,-)
%{_datadir}/blastit/lib/libblastit_php84-*.so

%files -n blastit-php-8.5
%defattr(-,root,root,-)
%{_datadir}/blastit/lib/libblastit_php85-*.so

%files -n blastit-php-8.6
%defattr(-,root,root,-)
%{_datadir}/blastit/lib/libblastit_php86-*.so

%files -n blastit-node
%defattr(-,root,root,-)
%{_datadir}/blastit/lib/libblastit_node-*.node
