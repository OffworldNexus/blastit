/**
 * What keeps a conductor busy in one checkout: open `status:active` issues, or green non-draft feature PRs into
 * `develop` (release PRs belong to the owner). Reads GitHub only; `undefined` from `run` means the call failed.
 */
export interface WorkStatus {
  remains: boolean
  reason: string
}

export type Run = (cmd: string, args: string[]) => Promise<string | undefined>

interface PullRequest {
  isDraft: boolean
  headRefName?: string | null
  baseRefName?: string | null
  statusCheckRollup?: { conclusion?: string | null; state?: string | null }[]
}

const GREEN = new Set(["SUCCESS", "NEUTRAL", "SKIPPED"])

export async function openWork(run: Run): Promise<WorkStatus> {
  const [issues, prs] = await Promise.all([
    run("gh", ["issue", "list", "--label", "status:active", "--state", "open", "--json", "number", "--limit", "100"]),
    run("gh", ["pr", "list", "--state", "open", "--json", "number,isDraft,headRefName,baseRefName,statusCheckRollup", "--limit", "100"]),
  ])
  const active = parse<{ number: number }>(issues)
  const green = parse<PullRequest>(prs)?.filter(isGreenFeaturePr)
  if (!active || !green) return { remains: false, reason: "gh unavailable" }
  return {
    remains: active.length + green.length > 0,
    reason: `${plural(active.length, "active issue")}, ${plural(green.length, "green PR")}`,
  }
}

function parse<T>(raw: string | undefined): T[] | undefined {
  if (raw === undefined) return undefined
  try {
    const value: unknown = JSON.parse(raw)
    return Array.isArray(value) ? (value as T[]) : undefined
  } catch {
    return undefined
  }
}

function isGreenFeaturePr(pr: PullRequest): boolean {
  const head = String(pr.headRefName ?? "")
  if (pr.isDraft || String(pr.baseRefName ?? "") !== "develop" || head.startsWith("release/")) return false
  const checks = pr.statusCheckRollup ?? []
  return checks.length > 0 && checks.every((c) => GREEN.has(String(c.conclusion || c.state || "").toUpperCase()))
}

function plural(count: number, noun: string): string {
  return `${count} ${noun}${count === 1 ? "" : "s"}`
}
