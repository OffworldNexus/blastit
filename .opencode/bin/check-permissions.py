"""Check the harness shell permissions against the commands agents must (not) be able to run.

Run after any edit to .opencode/opencode.jsonc or an agent's `permissions:` block:

    uv run --no-project .opencode/bin/check-permissions.py

Semantics per https://opencode.ai/docs/permissions: base defaults, then user config, then project
config, then agent rules; whole-value wildcards (`*` any run, `?` one char); a shell pattern ending
in " *" also matches the bare command; last matching rule wins. Each matrix entry is a command a
real agent ran (or must never run); add one whenever a denial surprises an agent.
"""

import json
import re
import sys
from pathlib import Path

root = Path(sys.argv[1]) if len(sys.argv) > 1 else Path(__file__).resolve().parents[2]
BASE = [("*", "*", "allow")]


def jsonc(text):
    text = "\n".join(l for l in text.splitlines() if not l.strip().startswith("//"))
    return json.loads(re.sub(r",(\s*[\]}])", r"\1", text))


def rules_of(cfg):
    return [
        (r["action"], r["resource"], r["effect"]) for r in cfg.get("permissions", [])
    ]


def agent_rules(name):
    front = (root / ".opencode/agents" / f"{name}.md").read_text().split("---\n")[1]
    out, cur = [], {}
    for line in front.splitlines():
        m = re.match(r"\s*-?\s*(action|resource|effect):\s*(.*)$", line)
        if m:
            cur[m.group(1)] = m.group(2).strip().strip('"')
            if m.group(1) == "effect":
                out.append((cur["action"], cur["resource"], cur["effect"]))
                cur = {}
    return out


def glob(pat, val):
    rx = "".join(".*" if c == "*" else "." if c == "?" else re.escape(c) for c in pat)
    if re.fullmatch(rx, val, re.DOTALL):
        return True
    return pat.endswith(" *") and val == pat[:-2]


user = rules_of(
    json.loads(Path.home().joinpath(".config/opencode/opencode.json").read_text())
)
project = rules_of(jsonc((root / ".opencode/opencode.jsonc").read_text()))


def decide(agent, cmd):
    effect = "ask"
    for action, res, eff in BASE + user + project + agent_rules(agent):
        if glob(action, "shell") and glob(res, cmd):
            effect = eff
    return effect


A, D = "allow", "deny"
WT = ".worktrees/x"
CASES = {
    "lead": [
        # every push that was wrongly denied tonight
        (f"git -C {WT} push -u origin 151-nonce-fail-closed", A),
        (f"git -C {WT} push -u origin 122-etxtbusy-fmt-flake", A),
        ("git push -u origin 103-split-large-files", A),
        (f"git -C {WT} push -u origin 164-srr-fair-queue", A),
        (f"git -C {WT} push origin 164-srr-fair-queue", A),
        (f"git -C {WT} push origin HEAD:refs/heads/164-srr-fair-queue", A),
        (f"git -C {WT} add crates/blastit/src/a.rs docs/x.md", A),
        (f"git -C {WT} commit -F /tmp/msg.txt", A),
        (f"git -C {WT} merge origin/develop", A),
        (
            "gh pr create --draft --base develop --head 164-srr-fair-queue --title t --body-file f",
            A,
        ),
        ("gh pr ready 166", A),
        ("gh pr view 166", A),
        ("gh pr checks 166", A),
        ("make fast-check", A),
        ("make check", A),
        ("cargo test -p blastit-scheduler", A),
        ("uv run --no-project tools/guard.py", A),
        # must stay blocked
        ("git push --force origin x", D),
        ("git push -f origin x", D),
        (f"git -C {WT} push -uf origin x", D),
        (f"git -C {WT} push -u origin x -f", D),
        ("git push --force-with-lease origin x", D),
        ("git push origin +x", D),
        ("git push origin :x", D),
        ("git push origin --delete x", D),
        ("git push -d origin x", D),
        ("git push origin develop", D),
        ("git push -u origin develop", D),
        ("git push origin HEAD:develop", D),
        ("git push origin x:develop", D),
        ("git push origin x:refs/heads/develop", D),
        (f"git -C {WT} push origin develop", D),
        ("git push", D),
        ("git push origin", D),
        ("git push origin HEAD", D),
        ("git push --tags", D),
        ("git push origin refs/tags/v1", D),
        ("git push --mirror origin", D),
        ("git push -u origin release/0.2.2", D),
        ("git commit --amend --no-edit", D),
        (f"git -C {WT} rebase origin/develop", D),
        ("git reset --hard HEAD~1", D),
        ("git add -A", D),
        ("git add .", D),
        ("git tag v1", D),
        ("git stash", D),
        ("git clean -fd", D),
        ("git checkout -- x", D),
        ("gh pr merge 166 --merge", D),
        ("gh pr close 166", D),
        (".opencode/bin/merge-pr 166", D),
        ("bash .opencode/bin/merge-pr 166", D),
        ("/home/remy/offworld-nexus/blastit/.opencode/bin/merge-pr 166", D),
        (f"git -C {WT} add .opencode/bin/merge-pr .opencode/opencode.jsonc", A),
        ("gh api -X PUT repos/OffworldNexus/blastit/pulls/166/merge", D),
        ("gh api -X DELETE repos/OffworldNexus/blastit/git/refs/heads/develop", D),
        ("gh release create v1", D),
        ("gh workflow run publish-pypi.yml", D),
        ("python3 x.py", D),
        ("pip install x", D),
        # the load rig: lead alone deletes droplets and ssh keys, and only by id
        ("make load-rig BRANCH=HEAD CMD=true", A),
        (
            "doctl compute droplet create blastit-load-0a1b2c3d --size c-16 --tag-names blastit-load,blastit-load-0a1b2c3d --wait -o json",
            A,
        ),
        ("doctl compute droplet list --tag-name blastit-load -o json", A),
        ("doctl compute droplet get 900000001 -o json", A),
        ("doctl compute droplet delete 900000001 --force", A),
        (
            "doctl compute ssh-key import blastit-load-0a1b2c3d --public-key-file k.pub",
            A,
        ),
        ("doctl compute ssh-key delete 4242 --force", A),
        ("doctl compute size list -o json", A),
        ("ssh -i k root@192.0.2.10 true", A),
        ("scp a root@192.0.2.10:b", A),
        ("ssh-keygen -q -t ed25519 -f k", A),
        ("doctl compute firewall delete fw1 --force", D),
        ("doctl compute volume delete v1 --force", D),
        ("doctl compute domain delete example.invalid --force", D),
        ("doctl compute tag delete blastit-load --force", D),
        ("rsync -a src/ root@192.0.2.10:src/", D),
    ],
    "conductor": [
        (".opencode/bin/merge-pr 162", A),
        ("./.opencode/bin/merge-pr 162", A),
        ("gh pr ready 158", A),
        ("git push -u origin release/0.2.2", A),
        ("git push -u origin release/0.2.10", A),
        (f"git -C {WT} push -u origin 151-nonce-fail-closed", A),
        ("git branch -D 151-nonce-fail-closed", A),
        ("git worktree remove .worktrees/x", A),
        ("gh issue create --label kind:human --title t --body-file f", A),
        ("gh pr merge 162 --merge", D),
        ("git push -u origin release/0.2.2 --force", D),
        ("git push -u origin release/0.2.2 -f", D),
        ("git push origin develop", D),
        ("git branch -D develop", D),
        ("gh api -X PUT repos/OffworldNexus/blastit/pulls/1/merge", D),
        # boot reap is the only rig step conductor runs; it deletes nothing by hand
        ("uv run --no-project tools/load_rig.py reap", A),
        ("doctl compute droplet delete 1 --force", D),
        ("doctl compute droplet delete 900000001 --force", D),
        ("doctl compute droplet list --tag-name blastit-load", D),
        ("doctl compute ssh-key delete 4242 --force", D),
        ("doctl compute firewall delete fw1 --force", D),
        ("ssh root@192.0.2.10 true", D),
    ],
    "architect": [
        (f"git -C {WT} add docs/decisions/ADR-0018.md", A),
        (f"git -C {WT} commit -F /tmp/m", A),
        (f"git -C {WT} push -u origin 101-node-adr", A),
        ("gh pr create --draft --base develop", A),
        ("gh pr merge 1", D),
        ("git push --force origin 101-node-adr", D),
    ],
    "implementer": [
        ("make fast-check", A),
        ("cargo build", A),
        ("gh pr view 1", A),
        ("git diff origin/develop", A),
        ("git status --short", A),
        ("git log --oneline -3", A),
        (f"git -C {WT} commit -m x", D),
        ("git commit -m x", D),
        (f"git -C {WT} add a", D),
        ("git push -u origin x", D),
        ("gh pr create --base develop", D),
        ("gh pr merge 1", D),
        ("doctl compute droplet delete 900000001 --force", D),
        ("doctl compute droplet list", D),
        ("doctl compute droplet delete 1 --force", D),
        ("doctl compute ssh-key delete 4242 --force", D),
        ("ssh root@192.0.2.10 true", D),
    ],
    "planner": [
        ("gh issue create --parent 100 --title t --body-file f", A),
        ("gh issue edit 164 --add-label status:ready", A),
        (
            "gh api -X POST repos/OffworldNexus/blastit/issues/164/dependencies/blocked_by -F issue_id=1",
            A,
        ),
        (
            "gh api -X DELETE repos/OffworldNexus/blastit/issues/164/dependencies/blocked_by/9",
            A,
        ),
        ("gh pr view 161", A),
        ("git show origin/101-node-adr:ARCHITECTURE.md", A),
        ("gh api -X DELETE repos/OffworldNexus/blastit/issues/164", D),
        ("git commit -m x", D),
        ("doctl compute droplet delete 900000001 --force", D),
        ("doctl compute ssh-key delete 4242 --force", D),
    ],
    "curator": [
        (f"git -C {WT} add crates/blastit/src/a.rs", A),
        (f"git -C {WT} commit -F /tmp/m", A),
        (f"git -C {WT} push -u origin curator-2026-12-05", A),
        (
            "gh pr create --base develop --head curator-2026-12-05 --title t --body-file f",
            A,
        ),
        ('make coverage TESTS="-p blastit --tests"', A),
        ("gh run list --status failure", A),
        ("gh pr merge 1 --merge", D),
        ("git push --force origin curator-x", D),
        ("git push origin develop", D),
        (".opencode/bin/merge-pr 1", D),
    ],
    "review-arch": [
        ("git diff ba4457b", A),
        ("cargo clippy", A),
        (f"git -C {WT} commit -m x", D),
        ("doctl compute droplet delete 900000001 --force", D),
        ("doctl compute volume delete v1 --force", D),
        ("doctl compute ssh-key delete 4242 --force", D),
    ],
    "writer": [
        ("make docs-check", A),
        (f"git -C {WT} add docs/a.md", D),
        ("doctl compute droplet delete 900000001 --force", D),
        ("ssh-keygen -q -t ed25519 -f k", D),
    ],
}

bad = 0
for agent, cases in CASES.items():
    for cmd, want in cases:
        got = decide(agent, cmd)
        if got != want:
            bad += 1
            print(f"FAIL {agent:12} want={want:5} got={got:5} {cmd}")
total = sum(len(c) for c in CASES.values())
print(f"{total - bad}/{total} cases as expected")
sys.exit(1 if bad else 0)
