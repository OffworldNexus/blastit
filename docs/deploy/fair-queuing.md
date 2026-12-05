# Fair queuing

A scraper, a bad bot or one user hammering export can eat the whole worker
budget. Without fair queuing it eats it from the front of a FIFO: everyone else
waits behind that client's backlog.

Fair queuing orders the admission queue by client instead of by arrival.

## What it does

* **Two levels of flows.** Clients are grouped by IP prefix (`/24`, `/56`) into
  *outer* flows, then split by a hash of a few headers and cookies into *inner*
  flows. One browser behind a NAT cannot starve its neighbours, one network
  cannot starve another.
* **Round-robin turns.** Each flow keeps a *balance*, starting at zero. A turn
  adds one quantum (`BLASTIT_FQ_QUANTUM`, `20ms`). If the balance is then
  positive, the flow sends one request; otherwise it waits for the next round.
  A route that cannot take a request yet takes no turn. A negative balance is
  *debt*.
* **Charged its CPU.** A flow is debited the CPU its view spends on its request,
  as the request goes: the view reports the CPU of each send just before it, and
  the flow is debited for it then. Waiting on a database or a socket costs
  nothing, because no CPU is spent while waiting. A request the view bailed out
  of pays only the CPU it streamed before the bailout. One the scheduler
  answered itself, such as a `503` or a `504`, pays no CPU at all.
* **Debt is capped, then forgiven.** Debt never goes below `BLASTIT_FQ_MAX_DEBT`
  (`5s`): debt beyond the cap is forgiven, so a flow never owes more than `5s`.
  It is repaid one quantum per round, so a flow in debt by `1s` at the default
  quantum needs about 50 rounds, and meanwhile waits behind every flow that is
  not in debt. A positive balance resets to zero when the backlog empties, so
  going idle never banks credit.
* **Forgotten when idle.** An idle flow not in debt is forgotten at once. One
  still in debt is kept for `BLASTIT_FQ_DEBT_TTL` (`30s`) after its last request.
  Requests still in flight keep charging it, so going quiet cannot launder debt.

```mermaid
flowchart TB
    outer["outer flow · 203.0.113.0/24"]
    outer --> i1["inner · session a · balance -1s"]
    outer --> i2["inner · session b · balance -3s"]
    other["outer flow · 198.51.100.0/24"] --> next["served first"]
```

## Turn it on safely

!!! warning

    Flows key on the client address. If every request looks like it comes from
    your load balancer, all clients share one outer flow and the per-client split
    is lost. Measure the address first.

- [ ] **The client IP is right.** See the warning above and the
  [deployments overview](index.md#measure-your-ingress).
- [ ] **One office or NAT shares a `/24`.** They share a queue, which is usually
  fine: outer flows key on `/24` for IPv4 and `/56` for IPv6.
- [ ] **Your session cookie is one the queue splits on.** Inner flows are keyed
  by the client address, the request headers `user-agent`, `accept-language`,
  `sec-ch-ua`, `sec-ch-ua-platform`, `sec-ch-ua-mobile` and `authorization`, and
  the cookies `sessionid` and `session`. There is no setting to change that list,
  so a session cookie under another name does not split a user from their network.
- [ ] **Turn it on:** `BLASTIT_FAIR_QUEUING=on`. Both presets already do.
- [ ] **Watch it:** `cost_ns` is what each request was charged. `cpu_ns` is the
  view's CPU time, shown for information only, in the [`request`
  event](../reference/log-events.md#the-events). A full queue answers `503` with
  `Retry-After`.

| Setting | Default | What it does |
|---|---|---|
| `BLASTIT_FAIR_QUEUING` | `off` | fair order instead of FIFO; `1` or `on` enables it |
| `BLASTIT_FQ_QUANTUM` | `20ms` | what a flow gains at each turn, the most it may spend before it waits |
| `BLASTIT_FQ_MAX_DEBT` | `5s` | how far below zero a balance may go; debt beyond it is forgiven |
| `BLASTIT_FQ_DEBT_TTL` | `30s` | how long an idle flow in debt is remembered |

The queue's depth and wait are `BLASTIT_QUEUE_SIZE` (`256`) and
`BLASTIT_QUEUE_TIMEOUT` (`10s`); every other knob is in
[the settings](../reference/settings.md#fair-queuing).
