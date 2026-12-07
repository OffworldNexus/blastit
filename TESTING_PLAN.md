# Blastit Testing Plan

## 1. Testing Philosophy

Blastit is verified **end-to-end through real user workflows**: real web frameworks, real PostgreSQL databases, real static asset trees, and real packaged binaries running in the environments developers and operators actually use. Every test must verify both the **expected user outcome** and the **security or fail-closed boundary** promised by the documentation.

Focused non-E2E tests exist **only** for self-contained language, protocol, and editor surfaces whose combinatorial rules are clearer to verify directly: `Blastfile` syntax and formatting, SQL grant matching, HTTP request framing, the language server, and the Zed extension. **No test exists unless it protects one of the user stories below.**

---

## 2. Applications & Runtimes

- **Laravel and Symfony (PHP) with per-view PostgreSQL rights and static files:** Run a multi-route Laravel or Symfony application where public routes serve static assets and read-only views, authenticated routes hold narrow per-table and per-column write grants, and ungranted queries or columns are rejected without exposing database credentials.
- **PHP runtime compatibility and fault isolation (PHP 8.3, 8.4, 8.5, and 8.6):** Serve PHP applications seamlessly across every supported PHP minor release; recover cleanly when an individual request calls `exit()` or hits a fatal error without taking down other requests; and remain immune by construction to CGI/FastCGI argument-injection exploit classes (`php2shell`).
- **Django and Flask / SQLAlchemy (Python WSGI) across Python 3.13, 3.14 and 3.15 (and 3.16 on the nightly channel):** Run a multi-view WSGI project using shared `trait` grants, parameterized read/write queries, and static mounts across supported Python releases, proving each view can execute only its declared database operations.
- **Standalone Static Sites and Single-Page Applications (SPAs):** Serve static directories, fingerprinted `immutable` bundles, conditional `ETag` requests, and SPA history-mode index fallbacks **with neither Python nor PHP installed**, strictly confining file access to the declared root and blocking path traversal (`..`), symlinks, dotfiles, and source-file leaks.
- **Node apps on Node 22, 24 and 26 (SvelteKit, React Router, Nuxt, Hono and Next standalone):** Run them with `blastit dev` locally, and serve their prebuilt output in production, under per-route database rights and outbound lockdown.

---

## 3. Installation & Project Workflow

- **System packages (`apt` and `dnf`):** Install Blastit on Debian/Ubuntu and Fedora/RHEL through the setup script and signed package repositories, and immediately run `blastit dev`, `blastit check`, `blastit fmt`, and `blastit-lsp`.
- **Unprivileged user-space and Alpine installs:** Install standalone releases without root privileges in user space and on Alpine Linux across `x86_64` and `arm64` (`glibc` and `musl`), rejecting tampered archives on checksum mismatch.
- **Project-pinned Python and PHP installs with safe CLI handoff:** Add Blastit to a Python project (`uv` or `pip`, Python 3.12+ for CLI/CI commands and 3.13–3.15 for WSGI apps (3.16 on the nightly channel)) or a PHP project (`composer`), with the global `blastit` command automatically delegating to the project-pinned binary when permissions are safe and refusing untrusted or group/world-writable paths.

---

## 4. Local Development (`blastit dev`)

- **Zero-`sudo` local parity:** Start any supported project locally with zero `sudo`, displaying a clear route table, clickable local URL, and structured request and SQL denial logs while keeping real database credentials out of application workers.
- **Live reload with syntax-error resilience:** Edit application source files or the `Blastfile` during development and see routes and workers reload automatically without dropping in-flight requests, keeping the last valid configuration running if an edit introduces a syntax error, and shutting down cleanly on interrupt.
- **Single-pass `--learn` and `--dry-run`:** Exercise an application once under `blastit dev --learn` (or preview changes via `--learn --dry-run`) to record missing views and parameterized SQL grants into the `Blastfile` while preserving comments, ignoring vulnerability-scanner probes (`/.env`, `/.git`, `..`), and never recording raw SQL literal values.
- **Loopback safety by default:** Bind only to loopback unless external exposure is explicitly requested and acknowledged (`--host` with `BLASTIT_DEV_EXPOSE=1`), warning prominently when exposed.
- **A Python app that never finishes loading:** When my app takes longer than the load limit to import (an endless loop, a service that never answers), `blastit` stops and tells me which app, how long it waited and which setting raises the limit. It does not hang, and it exits when I press Ctrl-C or send it a stop signal while it is still loading.
- **Editing an app into a loop while `blastit dev` runs:** If I save a change that makes my app fail to load or never finish loading, `blastit dev` keeps running, keeps serving the last working version, and prints what is wrong. I fix the file and save again.

**Node apps — Local**

- **One command to develop:** A developer runs their Vite-based Node app (SvelteKit, React Router, Nuxt, Hono or Next standalone) with `blastit dev` alone, with zero `sudo` and no second server to start. Pages, API routes and the one address they open all work as before.
- **Hot reload:** Editing a component or page updates the open browser page without a restart. Editing project configuration or dependencies restarts the app by itself.
- **WebSockets in development:** A Node route connects and exchanges messages, and the framework's live-update channel works.
- **An open websocket is visible:** When a browser opens a websocket to my app under `blastit dev`, I see a line saying the socket is open (with the route and the time), so a long-lived connection is visible before it closes.
- **A failed upgrade says so:** When the upgrade fails because the browser went away before the connection was established, the log says so (no "connected" line, one line for the failed upgrade) instead of showing a success.
- **Clear refusal without Node:** If no supported Node version (22, 24 or 26) is available, startup stops and names the setting that points Blastit at one.
- **Learning grants from a run:** A developer lets Blastit record the routes and queries a dev session uses, then reviews the proposed grants before accepting them.
- **An app that cannot start does not hang the browser:** If an app never finishes starting under `blastit dev` (a top-level `await` that never settles, a dev server that never comes up), the first request is answered `503` with a `Retry-After` within the request timeout, instead of waiting for ever. A slow start that is still making progress is not a failure: in development the app is compiled just in time, so the first request can legitimately take a long time and is served normally once the app is ready, even when it takes longer than the queue timeout. The bound applies to an app that never becomes ready.

---

## 5. CI/CD Completeness & Formatting (`blastit check` & `blastit fmt`)

- **Zero-drift CI gate (`blastit check`):** Run a project's test suite (as well as database-free and static-only projects) through `blastit check` in CI, succeeding only when every route is declared, every view is exercised, every request body policy is specified, every executed SQL statement is granted, and zero dead grants remain.
- **Actionable human and `--json` diagnostics:** Report missing grants, dead grants, unrouted requests, unexercised views, and missing body policies with identical accuracy in human terminal output and machine-readable `--json` output for CI pipelines and coding agents.
- **Controlled route bootstrapping (`blastit check --learn`):** Propose newly discovered views and their observed grants from a test run without silently widening permissions on existing views.
- **Idempotent `Blastfile` formatting (`blastit fmt`):** Format a `Blastfile` canonically while preserving comments, and fail `blastit fmt --check` in CI with a clear diff whenever the file is unformatted.

**Node apps — CI**

- **Test command found automatically:** A CI run of a Node project runs the project's own test command, chosen from its lockfile and package scripts, and prints the command it picked.
- **No test command, no pass:** If no test command can be found, or the lockfile is missing or ambiguous, the run fails and says what to add or fix. It never reports success without running tests.
- **Test command override:** A developer can name a different test command in the project's Blastit configuration, and that command runs instead of the detected one.
- **Tests reach the running app:** The tests receive the address of the running app.
- **CI completeness for Node routes:** A CI run that exercises every route reports each missing grant with the exact fix, fails until the project covers the traffic, and reads the same as a local run.
- **Stale build fails CI:** A CI check of a project whose built output is missing or older than its sources fails and names the build command to run first.

---

## 6. Production Deployment & Zero-Trust Isolation

- **Root and rootless deployment presets:** Run in production either as container root (`--preset digitalocean-paas`) or as an unprivileged service user with minimal file capabilities (`--preset compose-traefik`) behind a reverse proxy or load balancer, honoring trusted forwarded client headers, enforcing fair queuing so slow views cannot starve fast ones, and draining active requests cleanly on shutdown.
- **Per-view zero-trust containment:** Isolate every view in its own OS user identity with zero real database credentials in memory or environment, blocking undeclared outbound network connections and shell execution, and preventing any compromised view from reaching another view's database permissions.
- **Fail-closed startup and runtime integrity:** Refuse to start or serve in production whenever security invariants are not met — including missing OS isolation privileges, group/world-writable binaries or parent directories, tampered application entry files, unknown presets, or `body raw` routes not explicitly marked `unvalidated`.

**Node apps — Deploy**

- **Production serves the build:** `blastit` serves the app's prebuilt server code and built client files. It never builds or transforms code at startup.
- **Missing build stops startup:** If the built server code is missing, startup stops before accepting any connection, and names the missing output and the build command.
- **Stale build stops startup:** If sources, dependencies or configuration are newer than the built output, startup stops and names the newer file and the build command to run.
- **Build command detected, no guessing:** If the project has no build script, or more than one lockfile, the failure names the missing script or the conflicting lockfile to fix. No default is assumed.
- **Static files with long-lived caching:** Hashed client bundles and public files are served with long-lived caching. A request for a missing asset returns not-found and never reaches the app.
- **Streaming responses:** Streamed responses and server-sent events reach the browser as they are produced.
- **WebSockets in production:** A Node route accepts real-time connections in production.
- **Production parity:** The same app in a production container keeps the same grants as in development. Missing privileges stop startup and name what is missing.

**Node apps — Security**

- **Secrets stay out of the app:** Database passwords and API keys present in the launch environment cannot be read by application code, through its environment, process information or error messages.
- **Per-route database rights:** Each route holds only the tables and columns declared for it, in development, CI and production. A query outside those rights is rejected, and the app never receives the database password.
- **Outbound lockdown:** The app opens no outbound connection unless the project declares it. A reverse-shell or cloud-metadata request injected through a route is refused, and the attempt leaks no credential.
- **No own network port:** An app that tries to open its own network listener is refused. The app is reached only through Blastit.
- **Requests cannot change the runtime:** Request data that tries to change runtime startup options or to alter built-in object behaviour has no effect on the app.
- **Dev file probes refused:** In development, requests that read files outside the project, environment or dotfiles, or use `..` traversal through the dev file path are refused and recorded in the request log.
- **Dev file paths absent outside dev:** In CI and production, the dev file-serving paths do not exist. Such requests get not-found.
- **Smuggled requests never reach the app:** Requests with conflicting length headers or obsolete line folding are rejected before the app sees them. A response header that could split the response is replaced by a server error.
- **Upgrade to an app that does not do websockets:** A websocket upgrade to a Python or PHP route is refused as not implemented.
- **Node route without a websocket handler:** A websocket upgrade to a Node route that has no websocket handler is refused with forbidden.
- **Malformed websocket traffic:** An unmasked, malformed or oversized websocket frame closes the connection with the standard error code. The app never receives it.
- **WebSocket heartbeat:** A server that pings its websocket clients more often than the idle timeout keeps each client that answers its pings connected, in development and in production. A client that stops reading and answering is disconnected with the going-away close code.
- **Replaced runtime refused:** If the Node runtime, the app entry or the bootstrap file is replaced after startup, the new file is not run.
- **A Node install that other people can write:** If only root can write my `node`, Blastit starts normally. If someone else can write it, Blastit in production refuses to start and tells me how to fix it; in development it just starts.
- **Noisy neighbours cannot starve others:** A client that floods requests or websocket messages, or whose requests burn CPU, cannot starve other clients. Quiet routes keep answering while the heavy traffic is slowed, and the heavy traffic is cancelled if it stays over budget.

---

## 7. Language, Protocol & Editor Tooling (Focused Coverage)

- **`Blastfile` language & surgical editing:** Verify grammar parsing, clear line/column error diagnostics, route pattern precedence (`exact`, prefix, `regex`), trait composition, comment-preserving formatting, and lossless grant insertion.
- **SQL grant matching & parameterization:** Verify table, column, and function allowlists, `$?` / `IN ($?, ...)` / multi-row `VALUES` template matching, prepared statements, session-setup queries, and strict rejection of SQL injection, multi-statement batches, unparameterized literals, and ungranted columns.
- **HTTP/1.1 framing & body enforcement:** Verify request framing, `body` policies (`none`, `json`, `form`, `raw unvalidated`), payload size limits, client disconnects, and rejection of `Content-Length` / `Transfer-Encoding` request smuggling and protocol upgrades.
- **Language server (`blastit-lsp`) & Zed extension:** Verify live `Blastfile` diagnostics, `$?` / `...` hover documentation, format-on-save, and the SQL literal-to-`$?` quick-fix action across `blastit-lsp` (Linux, macOS, and Windows) and the Zed editor extension.
