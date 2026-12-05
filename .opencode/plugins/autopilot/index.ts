/**
 * Blastit harness plugin: composition root.
 *
 *  - Autopilot: keeps the top-level conductor running while .opencode/state/AUTOPILOT is "on" (see autopilot.ts).
 *
 * Loaded by OpenCode's directory autoload (`.opencode/plugins/autopilot`), so no `plugins` entry is needed.
 * Completion arrives as `session.execution.*` in OpenCode 2.x; `session.idle` is not emitted there.
 *
 * Every checkout carries its own copy of this plugin and one server loads them all. OpenCode registers a plugin by
 * its `Plugin.define` id, so the id names this copy's directory: with one shared id, only one copy was ever set up.
 */
import { Plugin } from "@opencode/plugin"
import { fileURLToPath } from "node:url"
import { Autopilot } from "./autopilot.ts"

const WATCHDOG_EVERY_MS = 60_000
const copy = fileURLToPath(new URL(".", import.meta.url))
const report = (where: string) => (error: unknown) => console.error(`[blastit-autopilot] ${where} failed`, error)

export default Plugin.define({
  id: `blastit.autopilot:${copy}`,
  async setup(ctx) {
    const root = String(ctx.location.directory)
    const autopilot = new Autopilot(ctx as never, root)
    const controller = new AbortController()
    let timer: ReturnType<typeof setInterval> | undefined
    const stop = () => {
      if (timer !== undefined) clearInterval(timer)
      timer = undefined
      controller.abort()
      autopilot.dispose()
    }
    const tick = async () => {
      if (!(await autopilot.rootExists())) return stop()
      await autopilot.watchdog()
    }
    await autopilot.started().catch(report("setup log"))

    void (async () => {
      try {
        for await (const event of ctx.event.subscribe({
          types: [
            "session.execution.started",
            "session.execution.succeeded",
            "session.execution.failed",
            "session.execution.interrupted",
          ],
          signal: controller.signal,
        })) {
          const { type, data } = event as { type: string; data?: { sessionID?: string; reason?: string } }
          // Not awaited: one hung gh or session call must not stall the event stream.
          if (data?.sessionID) void autopilot.onExecution(type, data.sessionID, data.reason).catch(report("event handler"))
        }
      } catch (error) {
        if (!controller.signal.aborted) report("event stream")(error)
      }
    })()

    timer = setInterval(() => void tick().catch(report("watchdog")), WATCHDOG_EVERY_MS)
    return async () => stop()
  },
})
