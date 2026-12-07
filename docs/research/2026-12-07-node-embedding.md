# Embedding libnode vs exec'ing `node` for Node views
- Node: #101 (ADR-0018 follow-up, no issue opened)   - Author: researcher   - Date: 2026-12-07

Owner question: can Node views be embedded like PHP and Python (fd-pinned `dlopen` of `libnode` plus a shim inside the forked view, ADR-0010, ADR-0017), instead of exec'ing the pinned `node` binary (ADR-0018 points 1, 2 and 4)?

## TL;DR
- **A shared `libnode` exists, but only on some distros, and it has no stable ABI.** Ubuntu 26.04, Fedora 43/44, Alpine 3.21+ and Debian forky ship `libnode.so.<NODE_MODULE_VERSION>` (`.127` Node 22, `.137` Node 24, `.147` Node 26). nodejs.org, NodeSource and Debian 13 stable ship none for Node 22+.
- **No stable embedder ABI.** The C++ embedder API may break on each semver-major "without prior warning". The C embedder API (PR #54660, PR #58207) closed unmerged on 2026-08-09 and is absent from Node 26.14.0's `src/`. Only Node-API (`node_api.h`) is ABI-stable, and it is for addons, not hosts.
- **Probe on this host (Debian 13, glibc 2.41):** the distro `libnode.so.115` (Node 20.19.2) loaded with `RTLD_GLOBAL` and ran JavaScript through `node::Start`, exit 0. The Node 22 and 24 distro libnodes need `GLIBC_2.43` and newer ICU/llhttp/ada/simdjson sonames, so they did not run here.
- **Fork rule:** Node has no `pthread_atfork` hook for V8 or its platform threads. An embedded view must initialise Node after its own fork and never fork a Node process.
- **Verdict:** exec'ing the pinned `node` (ADR-0018) is feasible now. Embedding is **feasible with caveats**, and it removes no security wall: it trades the exec barrier for an in-process one. Recommendation: keep ADR-0018 unchanged. The owner decides.

## Developer Experience Implications
- **Exec:** one runtime, any Node 22+ `node` on `PATH` or `BLASTIT_NODE`. nodejs.org, NodeSource, Fedora, Alpine and Ubuntu 26.04 all ship it. The recipe stays `entrypoint node "…"` with no extra line.
- **Embed:** the user needs a libnode whose soname matches the Node major and whose userland matches. On Debian 13, `apt install libnode-dev` yields Node 20, so the 12-factor default becomes a boot refusal. Every recipe gains a discovery knob (`BLASTIT_LIBNODE`) and a soname rule.
- **Either way:** Vite runs `import('vite')` and an esbuild `execve` child, so a full Node runtime is needed. Embedding removes no dependency.

## 1. Can Node >= 22 be embedded as a shared library today?

| Source (snapshot 2026-12-07) | Node >= 22 `node` | Ships `libnode.so`? (soname → major) | Evidence |
|---|---|---|---|
| nodejs.org tarballs | 22.23.5, 24.23.0, 26.14.0 | **No** | `tar -tJf` lists `bin/node` and `include/node/*.h` only |
| NodeSource `nodejs` (apt) | 22.23.5, 24.23.0 | **No** | `deb.nodesource.com/node_{22,24}.x` Packages: 0 libnode packages |
| Debian 12 bookworm | no (18.20.4) | `libnode108` (18) | `deb.debian.org/debian/dists/bookworm` Packages |
| Debian 13 trixie (stable) | no (20.19.2) | `libnode115` (20) | `dists/trixie`; `trixie-backports` has no `nodejs` entry |
| Debian forky (testing) | 24.22.2 | `libnode137` (24), needs glibc 2.43 | `dists/forky` Packages; `objdump -T` |
| Ubuntu 24.04 noble (universe) | no (18.19.1) | `libnode109` (18) | `archive.ubuntu.com/ubuntu/dists/noble/universe` |
| Ubuntu 26.04 resolute (universe) | 22.22.1 | `libnode127` (22), needs glibc 2.43 | `…/resolute/universe` Packages; `.deb` `Depends` |
| Fedora 43 | 22.19.0 (`nodejs`), 24.6.0 (`nodejs24`) | `nodejs-libs` `libnode.so.127`; `nodejs24-libs` `.137` | `dl.fedoraproject.org/…/43/Everything/x86_64/os/repodata/*primary.xml.zst` |
| Fedora 44 | 22.22.0 (`nodejs22`), 24.13.1 (`nodejs24`) | `nodejs22-libs` `.127`; `nodejs24-libs` `.137` | `…/44/…/repodata/*primary.xml.zst` |
| Alpine 3.21, 3.22 (musl) | 22.23.5 | `nodejs-libs` `so:libnode.so.127` | `dl-cdn.alpinelinux.org/alpine/v3.2{1,2}/main/x86_64/APKINDEX.tar.gz` |
| Alpine edge | 26.13.1 | `nodejs-libs` `so:libnode.so.147` | `…/edge/main/x86_64/APKINDEX.tar.gz` |

- **Soname = the Node major's ABI number.** `NODE_MODULE_VERSION` is 127, 137 and 147 in the 22.23.5, 24.23.0 and 26.14.0 headers.
- **Exported surface of the shipped libraries** (Alpine 22.23.5, Alpine 26.13.1, Ubuntu 22.22.1): `node::Start` (`_ZN4node5StartEiPPc`) and `CommonEnvironmentSetup` are present, 145 `napi_*` symbols are exported, and **zero `node_embedding_*` symbols** are exported.
- **Probes (run in `/tmp/opencode/node-embed/script/probe_start.py`):**
  - P1, run: `ctypes.CDLL("/usr/lib/x86_64-linux-gnu/libnode.so.115", RTLD_GLOBAL)`, then `node::Start(3, ["node","-p", "'embedded ' + process.version + ' ' + (1+1)"])`. Output `embedded v20.19.2 2`, return `0`.
  - P2, not run: Ubuntu 26.04 `libnode127` and Debian forky `libnode137` require `GLIBC_2.43` (host: 2.41) plus `libicu78`, `libllhttp9.x`, `libada`, `libsimdjson`, `libsimdutf` and `libuv1t64>=1.51`, none present here.

**Stable embedder ABI?** No.
- nodejs.org, "C++ embedder API" (v26.14.0): breaking changes "do not follow typical Node.js deprecation policy and may occur on each semver-major release".
- nodejs.org, Node-API: only `node_api.h` is ABI-stable. `node.h`, `uv.h` and `v8.h` carry no guarantee across majors.
- PR #54660 (`node-api: use c-based api for libnode embedding`) and PR #58207 (`node_embed_start`) are both closed unmerged, on 2026-08-09 (GitHub API). #54660's stated goal was "access to shared libnode from languages that do not support C++ interop".
- `src/node_embedding_api.h` returns 404 on `main`, `v25.0.0` and `v26.14.0`. The v26.14.0 source tarball's `src/` has no embedder header.
- **Minors:** the soname did not change across 22.19 (Fedora 43), 22.22 (Fedora 44), 22.22.1 (Ubuntu) and 22.23.5 (Alpine). Distros bump the soname per major. No Node document promises the C++ layout across minors, so per-minor shims (the libphp model) are unjustified; per-major is what the sonames imply. Untested.

## 2. What an embedded worker looks like in Blastit's model

```mermaid
flowchart LR
    subgraph exec["Today: exec the pinned node (ADR-0018)"]
        s1a["stage 1 fork<br/>ChildPlan + View seccomp"] --> ex["execveat node by fd<br/>fresh image, swapped env"]
        ex --> bs1["bootstrap in memfd<br/>+ napi shim (memfd)"]
    end
    subgraph emb["Option: embed libnode (libphp model)"]
        s1b["stage 1 fork<br/>parent never loads Node"] --> dl["dlopen fd-pinned libnode.so.NNN<br/>then per-major C++ shim"]
        dl --> ce["InitializeOncePerProcess,<br/>CommonEnvironmentSetup, LoadEnvironment"]
    end
```

- **Shape.** Stage 1 forks the view under `ChildPlan` and the View seccomp filter, as today. The child then `dlopen`s the pinned libnode (`RTLD_NOW|RTLD_GLOBAL`) and the per-major shim (`RTLD_NOW|RTLD_LOCAL`), the two-step of ADR-0010 §1. The shim calls `CommonEnvironmentSetup::Create` and `LoadEnvironment` with the bootstrap as a string, so no memfd file is needed. The `view.chan` codec and the thread clock move unchanged. The `AsyncLocalStorage` hook is JS-side and is unaffected.
- **Fork safety.** `MultiIsolatePlatform` starts worker threads in the `WorkerThreadsTaskRunner` constructor (`src/node_platform.cc:245-267`, v26.14.0 source). The only `pthread_atfork` in `deps/uv` is libuv's signal re-init (`deps/uv/src/unix/signal.c:66-72`). A fork after Node init leaves the child with no platform threads. So the rule is: parent never loads libnode, Node initialises only in a view child after its fork, and no Node process forks without `exec`. Blastit's topology already fits, because views fork from Rust stage 1 (ADR-0015 too). A Node app's own `child_process` is libuv fork-then-exec, so it is safe.
- **Secrets and walls.** Exec gives a fresh image with only the envp Blastit chooses. Fork-plus-dlopen inherits the stage-1 image (secret-free by the stage-0 barrier, as PHP and Python are today) and every non-`CLOEXEC` fd, which must be audited. `--disable-proto=delete` (`src/node_options.cc:1655`) is a plain argument, so embedding can pass the same flag, but flag parsing moves into Blastit's code. `ALWAYS_STRIP` already covers `NODE_*`.
- **Per-flow CPU.** The shim reads `CLOCK_THREAD_CPUTIME_ID` in both models, so accounting is unchanged.

## 3. Exec'd `node` vs embedded libnode

| Concern | Exec'd `node` (ADR-0018 today) | Embedded libnode |
|---|---|---|
| Artifact | official `node`: max glibc **2.28** for 22.23.5, 24.23.0 and 26.14.0 (`objdump -T`); needs `libstdc++`, `libgcc_s`, and `libatomic.so.1` on 26 | distro `libnode.so.NNN` plus its userland: Ubuntu 26.04 needs glibc 2.43 and more than a dozen distro libraries |
| Where Node >= 22 is found | nodejs.org, NodeSource, Fedora, Alpine, Ubuntu 26.04 | Fedora, Alpine, Ubuntu 26.04, Debian forky; **not** nodejs.org, NodeSource, Debian 13 |
| Discovery | `BLASTIT_NODE`, `PATH` in dev (exists) | new `BLASTIT_LIBNODE` and soname-by-major rules |
| ABI Blastit depends on | `node` CLI and `node_api.h` (napi) | C++ `node::` symbols per major, plus a matching libstdc++ |
| Pin | `node` by `(dev, ino, size, ctime)` | libnode and shim by the same tuple, as for PHP |
| Env barrier | fresh `execveat`, `ALWAYS_STRIP` | fork inherits stage-1 image; fd audit needed |
| Walls | `--disable-proto=delete` on argv | same flag through init args, owned by Blastit |
| Fork after init | impossible (exec resets) | forbidden: init only after fork |
| Maintenance | a new major needs no rebuild | a new major rebuilds the shim and reruns the distro matrix |
| Memory per view | 45–90 MiB RSS (ADR-0018, S0 spike) | **unmeasured** |

## 4. Verdict, recommendation and cheapest spike
- **Exec (ADR-0018):** feasible now; it is what the ADR builds. Its costs are the `node` discovery knob and the glibc-2.28 floor, which the official binaries already meet.
- **Embed:** feasible with caveats: a per-major C++ shim, distro-coupled userland, no C ABI, and the fork discipline above.
- **Recommendation:** keep ADR-0018. Revisit embedding only for a measured reason (RSS, startup, or per-request CPU), or when Node ships a C embedder API.
- **Cheapest spike, if the owner wants data (1–2 days):** in an `ubuntu:26.04` container, dlopen `/proc/self/fd/<n>` of libnode127, run `e2e/apps/node`'s bootstrap through `CommonEnvironmentSetup` and `LoadEnvironment(string)` under the View filter, and measure (a) RSS and startup against the exec run, (b) whether a child forked after init fails (this checks the fork rule empirically), and (c) the syscall census against `node-s0-spike.md`. The gate is RSS and fork behaviour, not feasibility.

## Unverified / open questions
- The Node 22 and 24 libnodes were not executed on this host; only the Node 20 one ran. Node 22/24 libnode behaviour is unproven here.
- Per-minor stability of the C++ surface is untested; the soname evidence is indirect.
- Fedora and Alpine libnodes were not executed (Alpine is musl; the Fedora rpm was not downloaded, metadata only).
- Memory per embedded view is unmeasured.
- Node 26's official binary needs `libatomic.so.1` (`libatomic1` on Debian, present here). No repo doc names it. A docs follow-up if exec stays.
- Not checked: `noble-updates`/`noble-backports`, Alpine 3.23+, and the reason PR #54660 and #58207 were closed.

## Sources
- ADR-0010, ADR-0017, ADR-0018 (`docs/decisions/`); `docs/research/node-s0-spike.md`, `docs/research/node-cost-hook.md`.
- nodejs.org: `api/embedding.html` (v26.14.0 C++ API), `api/n-api.html` (ABI stability), `dist/v{22.23.5,24.23.0,26.14.0}/node-v*-linux-x64.tar.xz` (tarball listings and headers), `dist/v26.14.0/node-v26.14.0.tar.xz` (`src/node_platform.cc`, `src/node_options.cc`, `deps/uv/src/unix/signal.c`).
- GitHub: `nodejs/node#54660` and `#58207` (closed unmerged, GitHub API 2026-08-09); `nodejs/node#52289` (C FFI request).
- Indexes: `deb.debian.org/debian/dists/{bookworm,trixie,trixie-backports,forky}/main/binary-amd64/Packages.xz`; `archive.ubuntu.com/ubuntu/dists/{noble,resolute}/universe/binary-amd64/Packages.gz`; `dl.fedoraproject.org/pub/fedora/linux/releases/{43,44}/Everything/x86_64/os/repodata/` (`primary.xml.zst`); `dl-cdn.alpinelinux.org/alpine/{v3.21,v3.22,edge}/main/x86_64/APKINDEX.tar.gz`; `deb.nodesource.com/node_{22,24}.x/dists/nodistro/main/binary-amd64/Packages.gz`.
- Binaries: `nodejs-libs` `libnode.so.127` and `.147` from Alpine APKs; `libnode127` `.deb` from `archive.ubuntu.com/ubuntu/pool/universe/n/nodejs/`; `libnode137` `.deb` from `deb.debian.org/debian/pool/main/n/nodejs/`.
- Probe: `/tmp/opencode/node-embed/script/probe_start.py`.
