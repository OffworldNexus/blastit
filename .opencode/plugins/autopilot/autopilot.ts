/**
 * Keep-alive for the top-level `conductor` session (see index.ts for wiring).
 *
 * Re-prompts the conductor when it goes idle while `.opencode/state/AUTOPILOT` is "on" (the file is
 * gitignored local state). Never after a user interrupt (Esc). Progress = a new commit on any local
 * branch (leads commit in worktrees, which share refs) or newer GitHub issue/PR activity; after
 * MAX_IDLE_WITHOUT_PROGRESS nudges without progress it turns itself off. Backs off after failures.
 */
import { execFile } from "node:child_process";
import { appendFile, mkdir, readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { promisify } from "node:util";

const run = promisify(execFile);
const AGENT = "conductor";
const MAX_IDLE_WITHOUT_PROGRESS = 3;
const NUDGE_DELAY_MS = 5_000;
const FAILURE_BACKOFF_MS = 60_000;

interface Tracker {
  idleWithoutProgress: number;
  lastMarker: string;
  failures: number;
}

export interface AutopilotCtx {
  session: {
    get(i: { sessionID: never }): Promise<unknown>;
    prompt(i: { sessionID: never; text: string }): Promise<unknown>;
  };
}

export class Autopilot {
  private readonly trackers = new Map<string, Tracker>();
  private readonly timers = new Set<ReturnType<typeof setTimeout>>();

  constructor(
    private readonly ctx: AutopilotCtx,
    private readonly root: string,
  ) {}

  private get stateDir(): string {
    return join(this.root, ".opencode", "state");
  }

  private async flag(): Promise<string> {
    try {
      return (await readFile(join(this.stateDir, "AUTOPILOT"), "utf8")).trim();
    } catch {
      return "off";
    }
  }

  private async output(cmd: string, args: string[]): Promise<string> {
    return run(cmd, args, { cwd: this.root })
      .then((r) => r.stdout.trim())
      .catch((error: unknown) => {
        console.error(`[blastit-autopilot] ${cmd} ${args[0]} failed`, error);
        return `${cmd}-unavailable`;
      });
  }

  private async progressMarker(): Promise<string> {
    const newest = ["--state", "all", "--limit", "1", "--search", "sort:updated-desc", "--json", "updatedAt", "--jq", ".[0].updatedAt"];
    const [commit, issue, pr] = await Promise.all([
      this.output("git", ["for-each-ref", "refs/heads", "--sort=-committerdate", "--count=1", "--format=%(objectname)"]),
      this.output("gh", ["issue", "list", ...newest]),
      this.output("gh", ["pr", "list", ...newest]),
    ]);
    return `${commit}|${issue}|${pr}`;
  }

  private async log(line: string): Promise<void> {
    await mkdir(this.stateDir, { recursive: true });
    await appendFile(join(this.stateDir, "autopilot.log"), `- ${new Date().toISOString()} ${line}\n`, "utf8");
  }

  async onIdle(sessionID: string): Promise<void> {
    const info = (await this.ctx.session.get({ sessionID: sessionID as never })) as {
      parentID?: string;
      agent?: string;
      outcome?: "succeeded" | "failed" | "interrupted";
      location?: { directory?: string };
    };
    if (info.parentID || info.agent !== AGENT || info.outcome === "interrupted") return;
    const dir = info.location?.directory;
    if (dir && !String(dir).startsWith(this.root)) return;
    if ((await this.flag()) !== "on") return;

    const t = this.trackers.get(sessionID) ?? { idleWithoutProgress: 0, lastMarker: "", failures: 0 };
    const marker = await this.progressMarker();
    t.idleWithoutProgress = marker === t.lastMarker ? t.idleWithoutProgress + 1 : 0;
    t.lastMarker = marker;
    t.failures = info.outcome === "failed" ? t.failures + 1 : 0;
    this.trackers.set(sessionID, t);

    if (t.idleWithoutProgress >= MAX_IDLE_WITHOUT_PROGRESS) {
      await writeFile(join(this.stateDir, "AUTOPILOT"), "off\n", "utf8");
      await this.log(`AUTOPILOT off: ${MAX_IDLE_WITHOUT_PROGRESS} idle nudges without commits or GitHub activity`);
      return;
    }

    const delay = t.failures > 0 ? FAILURE_BACKOFF_MS * Math.min(t.failures, 10) : NUDGE_DELAY_MS;
    const text = [
      `AUTOPILOT nudge (idle-without-progress ${t.idleWithoutProgress}/${MAX_IDLE_WITHOUT_PROGRESS}` +
        (t.failures ? `, after ${t.failures} failed execution(s)` : "") +
        ").",
      ".opencode/state/AUTOPILOT is on, so do not stop. Reload skills dx-first, issue-tracker, dispatch and git-workflow if they are not in context,",
      "then resume the conductor loop at Boot step 3 (merged worktrees, owner answers, triage) and continue the Main loop.",
      "If every actionable issue is blocked on the owner (kind:human issues, PRs awaiting review), run `echo off > .opencode/state/AUTOPILOT` and ask once.",
    ].join("\n");
    const timer = setTimeout(() => {
      this.timers.delete(timer);
      void this.ctx.session
        .prompt({ sessionID: sessionID as never, text })
        .catch((error: unknown) => console.error("[blastit-autopilot] prompt failed", error));
    }, delay);
    this.timers.add(timer);
  }

  dispose(): void {
    for (const t of this.timers) clearTimeout(t);
    this.timers.clear();
  }
}
