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
 * Limits: no nudge while a descendant of the conductor (a child, grandchild, ...) is busy, because that child's
 * report wakes the conductor anyway; and at least NUDGE_FLOOR_MS between two nudges, whatever the progress marker
 * says. The 5 s fast path is reserved for the first nudge once the floor has passed.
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

/** Runs `cmd args` in `cwd` and resolves to its stdout; rejects when the command fails. */
export type Exec = (cmd: string, args: string[], cwd: string) => Promise<string>

/** Timers for the nudges; tests replace them to fire a nudge on demand. */
export interface Timer {
  set(fn: () => unknown, ms: number): unknown
  clear(handle: unknown): void
}

/** Collaborators the Autopilot needs from its environment; production defaults are the real ones. */
export interface Deps {
  clock: () => number
  exec: Exec
  timer: Timer
}

const execCommand: Exec = async (cmd, args, cwd) => {
  const { stdout } = await run(cmd, args, { cwd, timeout: GH_TIMEOUT_MS, maxBuffer: GH_MAX_BUFFER })
  return stdout
}

const realTimer: Timer = {
  set: (fn, ms) => setTimeout(fn, ms),
  clear: (handle) => clearTimeout(handle as ReturnType<typeof setTimeout>),
}
/** Delay before the next nudge, indexed by consecutive nudges without progress (last repeats). */
const IDLE_BACKOFF_MS = [5_000, 2 * 60_000, 10 * 60_000, 30 * 60_000]
const FAILURE_BACKOFF_MS = 60_000
export const WATCHDOG_IDLE_MS = 15 * 60_000
export const NUDGE_FLOOR_MS = 10 * 60_000
/** Parent chains longer than this are treated as not reaching the conductor (guards against cycles). */
const MAX_PARENT_DEPTH = 32
/** A busy child older than this no longer counts, so a lost end event cannot freeze the loop. */
export const CHILD_BUSY_MAX_MS = 2 * 60 * 60_000

type Outcome = "succeeded" | "failed" | "interrupted"

interface Tracker {
  idleWithoutProgress: number
  lastMarker: string
  failures: number
}

interface Session {
  busy: boolean
  /** A child (or deeper descendant) of this checkout's conductor. Only busy descendants keep their entry. */
  descendant?: boolean
  /** Its descendant status could not be looked up: counted as busy until its end event (fail closed). */
  unknown?: boolean
  /** When its latest execution started (clock ms); a busy child older than CHILD_BUSY_MAX_MS stops counting. */
  startedAt?: number
  parentID?: string
  /** Bumped by a user interrupt and on dispose: a nudge or schedule started under an older epoch does nothing. */
  epoch: number
  outcome?: Outcome
  idleSince?: number
  lastNudgeAt?: number
  lastWatchCheckAt?: number
  pending?: unknown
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

  private readonly clock: () => number
  private readonly exec: Exec
  private readonly timer: Timer

  constructor(
    private readonly ctx: AutopilotCtx,
    private readonly root: string,
    deps: Partial<Deps> = {},
  ) {
    this.clock = deps.clock ?? Date.now
    this.exec = deps.exec ?? execCommand
    this.timer = deps.timer ?? realTimer
  }

  private get stateDir(): string {
    return join(this.root, ".opencode", "state")
  }

  /** Sessions with a map entry (the conductor and busy children). Diagnostics and tests. */
  get trackedSessions(): number {
    return this.sessions.size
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

  private inRoot(info: SessionInfo): boolean {
    const dir = info.location?.directory
    return dir !== undefined && resolve(dir) === resolve(this.root)
  }

  /** The top-level conductor of this checkout (the session whose outcomes drive the loop). */
  private isOwnConductor(info: SessionInfo | undefined): boolean {
    return info !== undefined && !info.parentID && info.agent === AGENT && this.inRoot(info)
  }

  /**
   * Walks the parentID chain from `sessionID`: true when its top-level session is this checkout's conductor, false
   * when it is not, undefined when a lookup failed (unknown).
   */
  private async descendsFromConductor(sessionID: string): Promise<boolean | undefined> {
    let current: string | undefined = sessionID
    for (let depth = 0; current !== undefined && depth < MAX_PARENT_DEPTH; depth++) {
      const info = await this.lookup(current)
      if (!info) return undefined
      if (!info.parentID) return this.isOwnConductor(info)
      current = info.parentID
    }
    return false
  }

  /**
   * Busy descendants of this checkout's conductor, plus busy sessions whose status is unknown (failed lookup).
   * A busy entry older than CHILD_BUSY_MAX_MS stops counting and, if it is a known descendant, its entry is dropped.
   */
  private busyChildren(): number {
    const now = this.clock()
    let count = 0
    for (const [id, s] of this.sessions) {
      if (!s.busy || !(s.descendant || s.unknown)) continue
      if (now - (s.startedAt ?? now) >= CHILD_BUSY_MAX_MS) {
        if (s.descendant) this.sessions.delete(id)
        continue
      }
      count += 1
    }
    return count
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
      return (await this.exec(cmd, args, this.root)).trim()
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
    this.timer.clear(s.pending)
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
    if (type === "session.execution.started") return this.onStarted(sessionID)
    const s = this.session(sessionID)
    const terminal: Outcome | undefined = type.endsWith(".succeeded")
      ? "succeeded"
      : type.endsWith(".failed")
        ? "failed"
        : type.endsWith(".interrupted")
          ? "interrupted"
          : undefined
    if (!terminal) return
    s.busy = false
    s.unknown = false
    if (s.descendant) {
      // A child's end never nudges: its report wakes the conductor. Its entry goes, so the map stays small.
      this.sessions.delete(sessionID)
      return this.log(`skipped ${sessionID}: child session of ${s.parentID}`)
    }
    s.idleSince = this.clock()
    const userEsc = terminal === "interrupted" && reason === "user"
    if (userEsc) this.cancel(s)
    const epoch = s.epoch
    // Other interrupt reasons (inactivity, superseded, shutdown) end a turn like any other: nudge allowed.
    const outcome: Outcome = terminal === "interrupted" && !userEsc ? "succeeded" : terminal
    s.outcome = userEsc ? "interrupted" : outcome
    this.lastSkip = ""

    const info = await this.lookup(sessionID)
    if (info && !this.isOwnConductor(info)) this.sessions.delete(sessionID)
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

  /**
   * A session started. Records a busy child of this checkout's conductor (the only kind that holds nudges back);
   * any other session leaves no entry.
   */
  private async onStarted(sessionID: string): Promise<void> {
    const s = this.session(sessionID)
    s.busy = true
    s.startedAt = this.clock()
    const info = await this.lookup(sessionID)
    if (this.disposed) return
    // Fail closed: without a lookup the session may be a child, so it counts as busy until its end event.
    if (!info) {
      s.unknown = true
      return
    }
    s.unknown = false
    if (this.isOwnConductor(info)) return
    const descends = info.parentID ? await this.descendsFromConductor(info.parentID) : false
    if (descends === undefined) {
      s.unknown = true
      return
    }
    if (descends) {
      s.descendant = true
      s.parentID = info.parentID
      return
    }
    this.sessions.delete(sessionID)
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
    const children = this.busyChildren()
    if (children > 0) return this.skip(`${children} child sessions busy`)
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
    const children = this.busyChildren()
    if (children > 0) return this.skip(`${children} child sessions busy`)
    const marker = await this.progressMarker()
    if (this.disposed || s.epoch !== epoch) return
    s.tracker.idleWithoutProgress = marker === s.tracker.lastMarker ? s.tracker.idleWithoutProgress + 1 : 0
    s.tracker.lastMarker = marker
    const backoff =
      s.tracker.failures > 0
        ? FAILURE_BACKOFF_MS * Math.min(s.tracker.failures, 10)
        : IDLE_BACKOFF_MS[Math.min(s.tracker.idleWithoutProgress, IDLE_BACKOFF_MS.length - 1)]
    // The floor counts from the last nudge that fired, whatever the progress marker says.
    const sinceFloor = s.lastNudgeAt === undefined ? 0 : NUDGE_FLOOR_MS - (this.clock() - s.lastNudgeAt)
    const delay = Math.max(backoff, sinceFloor)
    this.timer.clear(s.pending)
    s.pending = this.timer.set(
      () => this.fire(sessionID, s, epoch).catch((error: unknown) => console.error("[blastit-autopilot] fire failed", error)),
      delay,
    )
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
      const children = this.busyChildren()
      if (children > 0) return await this.skip(`${children} child sessions busy`)
      // Set before the first await: a schedule that runs while the flag is read already sees the floor.
      const previous = s.lastNudgeAt
      s.lastNudgeAt = this.clock()
      if ((await this.flag()) !== "on") {
        s.lastNudgeAt = previous
        return await this.log(`skipped nudge ${sessionID}: AUTOPILOT is off`)
      }
      if (this.disposed || s.epoch !== epoch) {
        s.lastNudgeAt = previous
        return
      }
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
      this.timer.clear(s.pending)
      s.pending = undefined
    }
  }
}
