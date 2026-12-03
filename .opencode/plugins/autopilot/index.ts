/**
 * Blastit harness plugin: composition root.
 *
 *  - Autopilot: keeps the top-level conductor running while .opencode/state/AUTOPILOT is "on".
 */
import { Plugin } from "@opencode/plugin";
import { Autopilot } from "./autopilot.ts";

export default Plugin.define({
  id: "blastit.autopilot",
  async setup(ctx) {
    const root = String(ctx.location.project?.directory ?? ctx.location.directory);
    const autopilot = new Autopilot(ctx as never, root);
    const controller = new AbortController();

    void (async () => {
      try {
        for await (const event of ctx.event.subscribe({ types: ["session.idle"], signal: controller.signal })) {
          const sessionID = (event as { data?: { sessionID?: string } }).data?.sessionID;
          if (!sessionID) continue;
          try {
            await autopilot.onIdle(sessionID);
          } catch (error) {
            console.error("[blastit-autopilot] event handler failed", error);
          }
        }
      } catch (error) {
        if (!controller.signal.aborted) console.error("[blastit-autopilot] event stream failed", error);
      }
    })();

    return async () => {
      controller.abort();
      autopilot.dispose();
    };
  },
});
