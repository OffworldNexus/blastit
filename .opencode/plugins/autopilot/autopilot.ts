/**
 * Keeps the top-level `conductor` session of one checkout running while `.opencode/state/AUTOPILOT` is "on"
 * (a gitignored local file). Wiring lives in index.ts.
 *
 * Triggers:
 *  - a conductor execution ends (`session.execution.succeeded|failed`, or `interrupted` for any reason other than
 *    the user's Esc): nudge after a backoff;
 *  - the watchdog (index.ts, every minute) finds the conductor idle for 15 min with work left: nudge.
 * A user Esc (`session.execution.interrupted` with reason "user") cancels the pending nudge and silences the
 * conductor until its next outcome.
 *
 * Ownership: an instance only handles sessions whose location is exactly its own checkout. The owner's copy and a
 * worktree's copy of this plugin are both loaded into one server, so each session is handled by one instance.
 *
 * State: the last conductor outcome is persisted to `.opencode/state/conductor-session.json`, so the watchdog still
 * nudges after a server restart. Decisions go to `.opencode/state/autopilot.log`; nothing is written unless the
 * state directory exists, so a removed worktree is never recreated.
 */
import { execFile } from "node:child_process"
import { appendFile, readFile, stat, writeFile } from "node:fs/promises"
import { join, resolve } from "node:path"
import { promisify } from "node:util"
import { openWork } from "./work.ts"

const run = promisify(execFile)
const AGENT = "conductor"
const GH_TIMEOUT_MS = 30_000
const GH_MAX_BUFFER = 8 * 1024 * 1024
/** Delay before the next nudge, indexed by consecutive nudges without progress (last repeats). */
const IDLE_BACKOFF_MS = [5_000, 2 * 60_000, 10 * 60_000, 30 * 60_000]
const FAILURE_BACKOFF_MS = 60_000
export const WATCHDOG_IDLE_MS = 15 * 60_000

type Outcome = "succeeded" | "failed" | "interrupted"

interface Tracker {
  idleWithoutProgress: number
  lastMarker: string
  failures: number
}

interface Session {
  busy: boolean
  /** Bumped by a user interrupt and on dispose: a nudge or schedule started under an older epoch does nothing. */
  epoch: number
  outcome?: Outcome
  idleSince?: number
  lastNudgeAt?: number
  lastWatchCheckAt?: number
  pending?: ReturnType<typeof setTimeout>
  tracker: Tracker
}

interface SessionInfo {
  parentID?: string
  agent?: string
  location?: { directory?: string }
}

/** `.opencode/state/conductor-session.json`: the last top-level conductor outcome, read back after a restart. */
interface Persisted {
  sessionID: string
  outcome: Outcome
  reason?: string
  at: string
}

export interface AutopilotCtx {
  session: {
    get(i: { sessionID: never }): Promise<unknown>
    prompt(i: { sessionID: never; text: string }): Promise<unknown>
  }
}

export class Autopilot {
  private readonly sessions = new Map<string, Session>()
  private lastConductor?: string
  private lastSkip = ""
  private disposed = false

  constructor(
    private readonly ctx: AutopilotCtx,
    private readonly root: string,
    private readonly clock: () => number = Date.now,
  ) {}

  private get stateDir(): string {
    return join(this.root, ".opencode", "state")
  }

  /** False once the checkout is gone; the caller then stops the watchdog. */
  async rootExists(): Promise<boolean> {
    return stat(this.root).then(
      () => true,
      () => false,
    )
  }

  private async hasStateDir(): Promise<boolean> {
    return stat(this.stateDir).then(
      (s) => s.isDirectory(),
      () => false,
    )
  }

  private session(id: string): Session {
    let s = this.sessions.get(id)
    if (!s) {
      s = { busy: false, epoch: 0, tracker: { idleWithoutProgress: 0, lastMarker: "", failures: 0 } }
      this.sessions.set(id, s)
    }
    return s
  }

  private async flag(): Promise<string> {
    try {
      return (await readFile(join(this.stateDir, "AUTOPILOT"), "utf8")).trim()
    } catch {
      return "off"
    }
  }

  private async output(cmd: string, args: string[]): Promise<string | undefined> {
    try {
      const { stdout } = await run(cmd, args, { cwd: this.root, timeout: GH_TIMEOUT_MS, maxBuffer: GH_MAX_BUFFER })
      return stdout.trim()
    } catch (error) {
      await this.log(`${cmd} ${args[0]} unavailable: ${String(error).split("\n")[0]}`)
      return undefined
    }
  }

  private async progressMarker(): Promise<string> {
    const newest = ["--state", "all", "--limit", "1", "--search", "sort:updated-desc", "--json", "updatedAt", "--jq", ".[0].updatedAt"]
    const [commit, issue, pr] = await Promise.all([
      this.output("git", ["for-each-ref", "refs/heads", "--sort=-committerdate", "--count=1", "--format=%(objectname)"]),
      this.output("gh", ["issue", "list", ...newest]),
      this.output("gh", ["pr", "list", ...newest]),
    ])
    return [commit, issue, pr].map((value) => value ?? "unavailable").join("|")
  }

  /** Never throws: a failed log write goes to the console only. */
  private async log(line: string): Promise<void> {
    try {
      if (!(await this.hasStateDir())) return
      await appendFile(join(this.stateDir, "autopilot.log"), `- ${new Date(this.clock()).toISOString()} ${line}\n`, "utf8")
    } catch (error) {
      console.error("[blastit-autopilot] log failed", error)
    }
  }

  private async skip(reason: string): Promise<void> {
    if (reason === this.lastSkip) return
    this.lastSkip = reason
    await this.log(`skipped: ${reason}`)
  }

  /** Never throws, like `log`. */
  private async persist(entry: Persisted): Promise<void> {
    try {
      if (!(await this.hasStateDir())) return
      await writeFile(join(this.stateDir, "conductor-session.json"), `${JSON.stringify(entry)}\n`, "utf8")
    } catch (error) {
      console.error("[blastit-autopilot] persist failed", error)
    }
  }

  /** The conductor to watch: the last one seen in this process, else the one persisted before a restart. */
  private async recall(): Promise<string | undefined> {
    if (this.lastConductor) return this.lastConductor
    try {
      const entry = JSON.parse(await readFile(join(this.stateDir, "conductor-session.json"), "utf8")) as Persisted
      if (typeof entry.sessionID !== "string") return undefined
      const s = this.session(entry.sessionID)
      s.outcome = entry.outcome
      s.idleSince = Date.parse(entry.at) || undefined
      this.lastConductor = entry.sessionID
      await this.log(`restored conductor ${entry.sessionID} from state (outcome ${entry.outcome}, at ${entry.at})`)
      return entry.sessionID
    } catch {
      return undefined
    }
  }

  private cancel(s: Session): void {
    s.epoch += 1
    clearTimeout(s.pending)
    s.pending = undefined
  }

  private async lookup(sessionID: string): Promise<SessionInfo | undefined> {
    try {
      return (await this.ctx.session.get({ sessionID: sessionID as never })) as SessionInfo
    } catch (error) {
      await this.log(`skipped ${sessionID}: session.get failed: ${String(error)}`)
      return undefined
    }
  }

  /** Records that setup ran for this checkout (the first line of a proof that the plugin loaded). */
  async started(): Promise<void> {
    await this.log("loaded: watching this checkout; watchdog checks every 60 s")
  }

  /** A session event from the bus (`type` is one of the subscribed `session.execution.*` types). */
  async onExecution(type: string, sessionID: string, reason?: string): Promise<void> {
    const s = this.session(sessionID)
    if (type === "session.execution.started") {
      s.busy = true
      return
    }
    const terminal: Outcome | undefined = type.endsWith(".succeeded")
      ? "succeeded"
      : type.endsWith(".failed")
        ? "failed"
        : type.endsWith(".interrupted")
          ? "interrupted"
          : undefined
    if (!terminal) return
    s.busy = false
    s.idleSince = this.clock()
    const userEsc = terminal === "interrupted" && reason === "user"
    if (userEsc) this.cancel(s)
    const epoch = s.epoch
    // Other interrupt reasons (inactivity, superseded, shutdown) end a turn like any other: nudge allowed.
    const outcome: Outcome = terminal === "interrupted" && !userEsc ? "succeeded" : terminal
    s.outcome = userEsc ? "interrupted" : outcome
    this.lastSkip = ""

    const info = await this.lookup(sessionID)
    if (this.disposed || !info) return
    const dir = info.location?.directory
    if (dir === undefined) return this.log(`skipped ${sessionID}: session has no location`)
    if (resolve(dir) !== resolve(this.root)) return
    if (info.parentID) return this.log(`skipped ${sessionID}: child session of ${info.parentID}`)
    if (info.agent !== AGENT) return this.log(`skipped ${sessionID}: agent ${info.agent ?? "unknown"} is not ${AGENT}`)
    this.lastConductor = sessionID
    await this.persist({ sessionID, outcome: s.outcome, reason, at: new Date(this.clock()).toISOString() })
    if (userEsc) return this.log(`skipped ${sessionID}: interrupted by the user (reason user); pending nudge cancelled`)
    if (terminal === "interrupted") {
      await this.log(`${sessionID} execution interrupted (reason ${reason ?? "unknown"}); treated as a finished turn`)
    }
    s.tracker.failures = outcome === "failed" ? s.tracker.failures + 1 : 0
    if ((await this.flag()) !== "on") return this.log(`skipped ${sessionID}: AUTOPILOT is off`)
    if (this.disposed || s.epoch !== epoch) return
    await this.schedule(sessionID, s, `${outcome} execution`, epoch)
  }

  /** Called every minute by index.ts. Nudges the last conductor only when it has been idle 15 min with work left. */
  async watchdog(): Promise<void> {
    if (this.disposed) return
    if ((await this.flag()) !== "on") return this.skip("watchdog: AUTOPILOT is off")
    const id = await this.recall()
    if (this.disposed) return
    if (!id) return this.skip("watchdog: no conductor turn recorded yet")
    const s = this.session(id)
    if (s.busy) return this.skip(`watchdog: ${id} is busy`)
    if (s.outcome === "interrupted") return this.skip(`watchdog: ${id} was interrupted by the user`)
    if (s.pending) return this.skip(`watchdog: a nudge for ${id} is already scheduled`)
    const now = this.clock()
    const quietSince = Math.max(s.idleSince ?? 0, s.lastNudgeAt ?? 0, s.lastWatchCheckAt ?? 0)
    if (now - quietSince < WATCHDOG_IDLE_MS) return this.skip(`watchdog: ${id} idle for less than 15 min`)
    s.lastWatchCheckAt = now
    const epoch = s.epoch
    const work = await openWork((cmd, args) => this.output(cmd, args))
    if (this.disposed || s.epoch !== epoch) return
    if (!work.remains) return this.skip(`watchdog: ${id} idle, nothing to do (${work.reason})`)
    await this.schedule(id, s, `watchdog: idle 15 min, ${work.reason}`, epoch)
  }

  private async schedule(sessionID: string, s: Session, why: string, epoch: number): Promise<void> {
    const marker = await this.progressMarker()
    if (this.disposed || s.epoch !== epoch) return
    s.tracker.idleWithoutProgress = marker === s.tracker.lastMarker ? s.tracker.idleWithoutProgress + 1 : 0
    s.tracker.lastMarker = marker
    const delay =
      s.tracker.failures > 0
        ? FAILURE_BACKOFF_MS * Math.min(s.tracker.failures, 10)
        : IDLE_BACKOFF_MS[Math.min(s.tracker.idleWithoutProgress, IDLE_BACKOFF_MS.length - 1)]
    clearTimeout(s.pending)
    s.pending = setTimeout(() => {
      this.fire(sessionID, s, epoch).catch((error: unknown) => console.error("[blastit-autopilot] fire failed", error))
    }, delay)
    await this.log(
      `nudge ${sessionID} in ${Math.round(delay / 1000)}s (${why}; nudges without progress: ${s.tracker.idleWithoutProgress})`,
    )
  }

  /** Runs from a timer. Never throws: every failure is logged (or printed if the log is unavailable). */
  private async fire(sessionID: string, s: Session, epoch: number): Promise<void> {
    if (this.disposed || s.epoch !== epoch) return
    s.pending = undefined
    try {
      if (s.busy) return await this.log(`skipped nudge ${sessionID}: busy when due`)
      if ((await this.flag()) !== "on") return await this.log(`skipped nudge ${sessionID}: AUTOPILOT is off`)
      if (this.disposed || s.epoch !== epoch) return
      s.lastNudgeAt = this.clock()
      await this.ctx.session.prompt({ sessionID: sessionID as never, text: this.nudgeText(s) })
      this.lastSkip = ""
      await this.log(`nudged ${sessionID}`)
    } catch (error) {
      await this.log(`nudge ${sessionID} failed: ${String(error)}`)
    }
  }

  private nudgeText(s: Session): string {
    return [
      `AUTOPILOT nudge (nudges without progress: ${s.tracker.idleWithoutProgress}` +
        (s.tracker.failures ? `, after ${s.tracker.failures} failed execution(s)` : "") +
        ").",
      "Autopilot is on: keep the loop going. Reload skills dx-first, issue-tracker, dispatch and git-workflow if they are not in context.",
      "If subagents you launched are still running, do not re-dispatch their issues: end your turn, their reports wake you.",
      "Otherwise resume at Boot step 3 (merged worktrees, merge green PRs, owner answers, triage) and continue the Main loop.",
      "If everything left waits on the owner, make sure each question is an open kind:human issue, then end your turn quietly:",
      "this nudge comes back later. Never turn autopilot off yourself and never use the question tool.",
    ].join("\n")
  }

  dispose(): void {
    this.disposed = true
    for (const s of this.sessions.values()) {
      s.epoch += 1
      clearTimeout(s.pending)
      s.pending = undefined
    }
  }
}
