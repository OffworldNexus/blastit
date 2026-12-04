//! Fair queuing between clients (ARCHITECTURE.md §2.4, D5).
//!
//! A port of the reference implementation's two-level fair scheduler, adapted
//! to blastit's admission queue. The problem it solves is the same one
//! §2.4's plain `BLASTIT_QUEUE_SIZE` FIFO has: with one queue, requests are
//! served in arrival order, so one client that sends a burst — or one client
//! whose requests are expensive — fills the worker budget and everyone else
//! waits behind it.
//!
//! # Two levels, one virtual clock
//!
//! Every waiting request belongs to a **flow**:
//!
//! * an **outer** flow, keyed by the client's IP prefix
//!   (`BLASTIT_FQ_OUTER_PREFIX_V4`, `BLASTIT_FQ_OUTER_PREFIX_V6`): one abusive
//!   network cannot starve another;
//! * an **inner** flow, keyed by a hash of the client address and of the
//!   headers and cookies the operator listed (`BLASTIT_FQ_INNER_HEADERS`,
//!   `BLASTIT_FQ_INNER_COOKIES`, `BLASTIT_FQ_INNER_INCLUDE_IP`): one browser
//!   behind a NAT cannot starve its neighbours.
//!
//! Both levels keep a virtual time `used`, and both are dispatched
//! lowest-first: of the flows with work, the one that has used the least goes
//! first, and within an outer flow the inner flow that has used the least goes
//! first. `used` is not a timestamp but a budget: a flow that becomes
//! backlogged after being quiet restarts at what its level has reached less
//! one `BLASTIT_FQ_BURST`, so a new client may spend one burst before it starts
//! queueing behind the others, and every request then charges what it cost, up
//! to one `BLASTIT_FQ_MAX_DEBT` ahead of the clock, so no flow can borrow
//! unboundedly against the future.
//!
//! `v` is the queue's own virtual time: it only moves forward, to the `used` of
//! the flow being dispatched. A flow whose `used` has fallen behind `v` — it
//! was idle while the queue moved on — is collected as soon as it has nothing
//! left to serve, as is one that has been idle for `BLASTIT_FQ_DEBT_TTL`:
//! without that, the tables would hold every client that ever connected.
//!
//! # One clock
//!
//! Every method that needs the time of day takes it as an argument, and the
//! scheduler converts its own clock once per event (`Instant::now()` on tokio's
//! clock, `.into_std()`). Nothing in here reads a clock of its own, so the
//! instant a flow is stamped with and the instant its idleness is measured
//! against are always the same clock — the paused one a test drives, or the
//! wall clock in production.
//!
//! # Bounded tables
//!
//! Both levels are bounded (`BLASTIT_FQ_OUTER_MAX`,
//! `BLASTIT_FQ_INNER_MAX_PER_OUTER`, `BLASTIT_FQ_INNER_MAX`). An outer flow
//! that does not fit shares one **overflow** flow with every other one that
//! does not fit, and so does an inner flow: the bound is a bound, and the
//! overflow flow is what it costs. A request whose client address cannot be
//! read at all (`peer_addr` was not an address) goes to the overflow flow too,
//! because "we cannot tell who this is" is the same statement as "we cannot
//! keep this apart from the others".
//!
//! # Privacy
//!
//! The inner key is a hash of header values and cookies: personal data and
//! secrets, which §8.1 forbids logging. So the hash is never logged either —
//! [`FlowRef`]'s `Debug` prints the IP prefix and hides the key — and the
//! hasher is seeded per process ([`std::collections::hash_map::RandomState`]),
//! so the keys cannot be precomputed from outside.
//!
//! # Deviations from the reference implementation
//!
//! * Its two fixed lanes (events, loop steps) become one lane per **route**.
//!   blastit's admission queue only ever serves the route a queued request
//!   belongs to, and a route whose view is not ready must not hold up the
//!   routes whose views are.
//! * It orders within one lane; here the best flow is also compared **across**
//!   routes, because every route competes for one worker budget.
//! * Its cost is the loop time it measures itself, charged while the request
//!   runs; blastit's comes from the view process (D5), is clamped by the
//!   scheduler, and is charged when the request ends.

mod accounting;
mod admission;
mod flow;
mod key;
mod queue;

pub(crate) use self::flow::Cost;
pub(crate) use self::key::FlowRef;
pub(crate) use self::queue::{FairQueue, NextFlow};
