/**
 * Behaviour of the Autopilot class: real state machine, real state files in a temp checkout, injected clock,
 * command runner (gh/git answers) and timers. Run with `bun test` from this directory.
 */
import { afterEach, beforeEach, describe, expect, test } from "bun:test"
import { mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import {
  Autopilot,
  CHILD_BUSY_MAX_MS,
  type Exec,
  NUDGE_FLOOR_MS,
  type Timer,
  WATCHDOG_IDLE_MS,
} from "./autopilot.ts"

const CONDUCTOR = "ses_conductor"
const CHILD = "ses_child"
const WORKTREE_CHILD = "ses_worktree_child"
const GRANDCHILD = "ses_grandchild"
const OTHER_CONDUCTOR = "ses_other_conductor"
const OTHER_CHILD = "ses_other_child"
const STARTED = "session.execution.started"
const SUCCEEDED = "session.execution.succeeded"
const FAILED = "session.execution.failed"
const INTERRUPTED = "session.execution.interrupted"
const MIN = 60_000
const FLOOR = NUDGE_FLOOR_MS

interface Info {
  parentID?: string
  agent?: string
  location?: { directory: string }
}

interface Prompt {
  sessionID: string
  text: string
}

class Fixture {
  readonly prompts: Prompt[] = []
  readonly ap: Autopilot
  readonly failLookups = new Set<string>()
  head = "sha-1"
  issues = '[{"number":7}]'
  prs = "[]"
  private now = 1_700_000_000_000
  private nextTimer = 1
  private readonly timers = new Map<number, { due: number; fn: () => unknown }>()
  private readonly sessions: Record<string, Info>

  private constructor(
    readonly root: string,
    readonly other: string,
  ) {
    this.sessions = {
      [CONDUCTOR]: { agent: "conductor", location: { directory: root } },
      [CHILD]: { parentID: CONDUCTOR, agent: "implementer", location: { directory: root } },
      [WORKTREE_CHILD]: {
        parentID: CONDUCTOR,
        agent: "implementer",
        location: { directory: join(root, ".worktrees", "523-harness") },
      },
      [GRANDCHILD]: { parentID: CHILD, agent: "implementer", location: { directory: root } },
      [OTHER_CONDUCTOR]: { agent: "conductor", location: { directory: other } },
      [OTHER_CHILD]: { parentID: OTHER_CONDUCTOR, agent: "implementer", location: { directory: other } },
    }
    const ctx = {
      session: {
        get: async ({ sessionID }: { sessionID: string }) => {
          if (this.failLookups.has(sessionID)) throw new Error(`lookup of ${sessionID} failed`)
          const info = this.sessions[sessionID]
          if (!info) throw new Error(`no session ${sessionID}`)
          return info
        },
        prompt: async (input: Prompt) => {
          this.prompts.push({ sessionID: input.sessionID, text: input.text })
        },
      },
    }
    const exec: Exec = async (cmd, args) => {
      if (cmd === "git") return `${this.head}\n`
      if (args[0] === "issue") return this.issues
      if (args[0] === "pr") return this.prs
      throw new Error(`unexpected command ${cmd} ${args.join(" ")}`)
    }
    const timer: Timer = {
      set: (fn, ms) => {
        const id = this.nextTimer++
        this.timers.set(id, { due: this.now + ms, fn })
        return id
      },
      clear: (id) => {
        this.timers.delete(id as number)
      },
    }
    this.ap = new Autopilot(ctx as never, root, { clock: () => this.now, exec, timer })
  }

  static async open(): Promise<Fixture> {
    const root = await mkdtemp(join(tmpdir(), "autopilot-test-"))
    const other = await mkdtemp(join(tmpdir(), "autopilot-other-"))
    await mkdir(join(root, ".opencode", "state"), { recursive: true })
    await writeFile(join(root, ".opencode", "state", "AUTOPILOT"), "on\n", "utf8")
    return new Fixture(root, other)
  }

  async close(): Promise<void> {
    this.ap.dispose()
    await rm(this.root, { recursive: true, force: true })
    await rm(this.other, { recursive: true, force: true })
  }

  async setFlag(value: "on" | "off"): Promise<void> {
    await writeFile(join(this.root, ".opencode", "state", "AUTOPILOT"), `${value}\n`, "utf8")
  }

  async log(): Promise<string> {
    return readFile(join(this.root, ".opencode", "state", "autopilot.log"), "utf8").catch(() => "")
  }

  get timerCount(): number {
    return this.timers.size
  }

  /** Moves the clock forward and runs every timer that comes due, waiting for each nudge to finish. */
  async advance(ms: number): Promise<void> {
    this.now += ms
    const due = [...this.timers.entries()]
      .filter(([, t]) => t.due <= this.now)
      .sort(([, a], [, b]) => a.due - b.due)
    for (const [id, t] of due) {
      this.timers.delete(id)
      await t.fn()
    }
  }

  /** Moves the clock and starts the nudges that come due without waiting for them (a nudge in flight). */
  startDue(ms: number): Promise<unknown>[] {
    this.now += ms
    return [...this.timers.entries()]
      .filter(([, t]) => t.due <= this.now)
      .sort(([, a], [, b]) => a.due - b.due)
      .map(([id, t]) => {
        this.timers.delete(id)
        return Promise.resolve(t.fn())
      })
  }

  started(sessionID: string): Promise<void> {
    return this.ap.onExecution(STARTED, sessionID)
  }

  ended(sessionID: string, type = SUCCEEDED, reason?: string): Promise<void> {
    return this.ap.onExecution(type, sessionID, reason)
  }
}

let f: Fixture

beforeEach(async () => {
  f = await Fixture.open()
})

afterEach(async () => {
  await f.close()
})

describe("nudge floor", () => {
  test("two conductor reports within 10 minutes give one nudge until the floor", async () => {
    await f.started(CONDUCTOR)
    await f.ended(CONDUCTOR)
    await f.advance(5_000)
    expect(f.prompts.map((p) => p.sessionID)).toEqual([CONDUCTOR])

    await f.advance(MIN)
    await f.started(CONDUCTOR)
    f.head = "sha-2"
    await f.advance(MIN)
    await f.ended(CONDUCTOR)
    expect(await f.log()).toContain(`nudge ${CONDUCTOR} in 480s`)

    await f.advance(480_000 - 1)
    expect(f.prompts).toHaveLength(1)
    await f.advance(1)
    expect(f.prompts).toHaveLength(2)
  })

  test("the first nudge after the floor has passed is quick again (5 s)", async () => {
    await f.started(CONDUCTOR)
    await f.ended(CONDUCTOR)
    await f.advance(5_000)
    expect(f.prompts).toHaveLength(1)

    await f.started(CONDUCTOR)
    await f.advance(11 * MIN)
    f.head = "sha-2"
    await f.ended(CONDUCTOR)
    expect(await f.log()).toContain(`nudge ${CONDUCTOR} in 5s`)
    await f.advance(5_000)
    expect(f.prompts).toHaveLength(2)
  })

  test("a failed execution waits the 60 s failure backoff", async () => {
    await f.ended(CONDUCTOR, FAILED)
    expect(await f.log()).toContain(`nudge ${CONDUCTOR} in 60s (failed execution`)
  })

  test("failure backoff applies on top of the floor (the larger wins)", async () => {
    await f.ended(CONDUCTOR)
    await f.advance(5_000)
    await f.advance(MIN)
    await f.ended(CONDUCTOR, FAILED)
    expect(await f.log()).toContain(`nudge ${CONDUCTOR} in 540s (failed execution`)
  })

  test("an interrupt for a reason other than the user still nudges", async () => {
    await f.ended(CONDUCTOR, INTERRUPTED, "inactivity")
    expect(await f.log()).toContain(`nudge ${CONDUCTOR} in 5s (succeeded execution`)
    await f.advance(5_000)
    expect(f.prompts.map((p) => p.sessionID)).toEqual([CONDUCTOR])
  })
})

describe("busy children", () => {
  test("a busy child at schedule time skips the nudge", async () => {
    await f.started(CONDUCTOR)
    await f.started(CHILD)
    await f.ended(CONDUCTOR)
    expect(await f.log()).toContain("skipped: 1 child sessions busy")
    expect(f.timerCount).toBe(0)
    expect(f.prompts).toHaveLength(0)
  })

  test("a child that starts before the nudge is due is skipped at fire time", async () => {
    await f.ended(CONDUCTOR)
    await f.started(CHILD)
    await f.advance(5_000)
    expect(await f.log()).toContain("skipped: 1 child sessions busy")
    expect(f.prompts).toHaveLength(0)
  })

  test("a child running in a worktree of this checkout counts", async () => {
    await f.started(WORKTREE_CHILD)
    await f.ended(CONDUCTOR)
    expect(await f.log()).toContain("skipped: 1 child sessions busy")
    expect(f.timerCount).toBe(0)
  })

  test("a failed lookup at child start fails closed until the child's end", async () => {
    f.failLookups.add(CHILD)
    await f.started(CHILD)
    await f.ended(CONDUCTOR)
    expect(await f.log()).toContain("skipped: 1 child sessions busy")
    expect(f.timerCount).toBe(0)

    f.failLookups.delete(CHILD)
    await f.ended(CHILD)
    await f.ended(CONDUCTOR)
    expect(await f.log()).toContain(`nudge ${CONDUCTOR} in 5s`)
    expect(f.timerCount).toBe(1)
  })

  test("a busy child whose end event never arrives stops counting after 2 h", async () => {
    await f.started(CONDUCTOR)
    await f.started(CHILD)
    await f.ended(CONDUCTOR)
    expect(await f.log()).toContain("skipped: 1 child sessions busy")

    await f.advance(CHILD_BUSY_MAX_MS - MIN)
    await f.ap.watchdog()
    expect(f.timerCount).toBe(0)
    expect(f.ap.trackedSessions).toBe(2)

    await f.advance(MIN)
    await f.ap.watchdog()
    expect(await f.log()).toContain(`nudge ${CONDUCTOR} in 5s (watchdog:`)
    expect(f.timerCount).toBe(1)
    expect(f.ap.trackedSessions).toBe(1)
  })

  test("a nudge in flight counts against the floor for a concurrent turn end", async () => {
    await f.ended(CONDUCTOR)
    const [inFlight] = f.startDue(5_000)
    await f.ended(CONDUCTOR)
    expect(await f.log()).toContain(`nudge ${CONDUCTOR} in 600s`)
    await inFlight
    expect(f.prompts).toHaveLength(1)
  })

  test("a grandchild counts: the parentID chain is walked up to the conductor", async () => {
    await f.started(GRANDCHILD)
    await f.ended(CONDUCTOR)
    expect(await f.log()).toContain("skipped: 1 child sessions busy")
    expect(f.timerCount).toBe(0)
  })

  test("a finished child leaves no entry, the conductor keeps its own", async () => {
    await f.started(CONDUCTOR)
    await f.started(CHILD)
    expect(f.ap.trackedSessions).toBe(2)
    await f.ended(CHILD)
    expect(f.ap.trackedSessions).toBe(1)
    expect(await f.log()).toContain(`skipped ${CHILD}: child session of ${CONDUCTOR}`)

    await f.ended(CONDUCTOR)
    expect(await f.log()).toContain(`nudge ${CONDUCTOR} in 5s`)
    expect(f.timerCount).toBe(1)
  })

  test("a conductor in another checkout is ignored", async () => {
    await f.started(OTHER_CONDUCTOR)
    await f.ended(OTHER_CONDUCTOR)
    expect(f.timerCount).toBe(0)
    expect(f.prompts).toHaveLength(0)
    expect(f.ap.trackedSessions).toBe(0)
  })

  test("a busy child of another checkout's conductor does not block this one", async () => {
    await f.started(OTHER_CHILD)
    expect(f.ap.trackedSessions).toBe(0)
    await f.started(CONDUCTOR)
    await f.ended(CONDUCTOR)
    expect(await f.log()).toContain(`nudge ${CONDUCTOR} in 5s`)
    expect(f.timerCount).toBe(1)
  })
})

describe("watchdog", () => {
  test("nudges after 15 min idle with work left, not earlier", async () => {
    await f.setFlag("off")
    await f.ended(CONDUCTOR)
    expect(await f.log()).toContain("AUTOPILOT is off")
    await f.setFlag("on")

    await f.advance(WATCHDOG_IDLE_MS - MIN)
    await f.ap.watchdog()
    expect(await f.log()).toContain("idle for less than 15 min")
    expect(f.timerCount).toBe(0)

    await f.advance(MIN)
    await f.ap.watchdog()
    expect(await f.log()).toContain(
      `nudge ${CONDUCTOR} in 5s (watchdog: idle 15 min, 1 active issue, 0 green PRs`,
    )
    await f.advance(5_000)
    expect(f.prompts).toHaveLength(1)
    expect(f.prompts[0]?.sessionID).toBe(CONDUCTOR)
    expect(f.prompts[0]?.text).toContain("AUTOPILOT nudge")
  })

  test("stays quiet when nothing is left to do", async () => {
    f.issues = "[]"
    await f.setFlag("off")
    await f.ended(CONDUCTOR)
    await f.setFlag("on")
    await f.advance(WATCHDOG_IDLE_MS)
    await f.ap.watchdog()
    expect(await f.log()).toContain("idle, nothing to do (0 active issues, 0 green PRs)")
    expect(f.timerCount).toBe(0)
  })

  test("a busy child blocks the watchdog even after 15 min idle", async () => {
    await f.setFlag("off")
    await f.ended(CONDUCTOR)
    await f.setFlag("on")
    await f.started(CHILD)
    await f.advance(WATCHDOG_IDLE_MS)
    await f.ap.watchdog()
    expect(await f.log()).toContain("skipped: 1 child sessions busy")
    expect(f.timerCount).toBe(0)
    expect(f.prompts).toHaveLength(0)
  })
})

describe("cancellation and switches", () => {
  test("a user Esc cancels the pending nudge", async () => {
    await f.ended(CONDUCTOR)
    expect(f.timerCount).toBe(1)
    await f.ended(CONDUCTOR, INTERRUPTED, "user")
    expect(f.timerCount).toBe(0)
    expect(await f.log()).toContain("pending nudge cancelled")
    await f.advance(NUDGE_FLOOR_MS)
    expect(f.prompts).toHaveLength(0)
  })

  test("dispose clears pending nudges", async () => {
    await f.ended(CONDUCTOR)
    f.ap.dispose()
    expect(f.timerCount).toBe(0)
  })

  test("AUTOPILOT off: nothing is scheduled and the watchdog does nothing", async () => {
    await f.setFlag("off")
    await f.ended(CONDUCTOR)
    expect(await f.log()).toContain(`skipped ${CONDUCTOR}: AUTOPILOT is off`)
    expect(f.timerCount).toBe(0)

    await f.advance(WATCHDOG_IDLE_MS)
    await f.ap.watchdog()
    expect(await f.log()).toContain("skipped: watchdog: AUTOPILOT is off")
    expect(f.prompts).toHaveLength(0)
  })
})
