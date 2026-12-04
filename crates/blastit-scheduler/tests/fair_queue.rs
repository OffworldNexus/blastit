//! Fair queuing (`ARCHITECTURE.md` §2.4) over real sockets: the client writes
//! `http.chan` frames, the scheduler runs, and one view process holds every
//! request until the test releases it.
//!
//! The view is the only thing that decides when a request ends, so the test
//! decides the order the queue is drained in: a request is answered by one
//! permit, and the next dispatch is awaited before the next permit. The clock is
//! paused, so the time a held request was in flight is exactly what the test
//! advanced, and that is what the scheduler charges it.
//!
//! Stories: S1 a burst does not starve another client; S2 an idle client does
//! not bank credit; S3 a debtor waits its turn, and its debt is forgiven only
//! after the idle TTL; S4 lives in the binary's e2e suite; S5 fair queuing off
//! is FIFO; S6 the overflow lane. The inner level (NAT isolation, the inner
//! table's bound), the debt clamp, the quantum floor, and the rule that header
//! and cookie values never reach the event log are pinned here too.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::Arc;
use std::time::Duration;

use blastit_frame::Frame;
use blastit_scheduler::FairConfig;
use common::{Options, Script, World, head_from};
use tokio::sync::Semaphore;

/// One route for every request, so the one view sees the order the queue chose.
const APP: &str = "view app \"/*\" {}\n";

/// The clients. `A`, `N` and `M` share one /24 (a NAT); the others each have a
/// network of their own.
const Z: &str = "10.9.0.1:5000";
const A: &str = "198.51.100.1:5000";
const N: &str = "198.51.100.2:5000";
const M: &str = "198.51.100.3:5000";
const B: &str = "203.0.113.1:5000";
const C: &str = "192.0.2.1:5000";
const D: &str = "172.16.0.1:5000";
const E: &str = "172.17.0.1:5000";
/// A peer that is not an address at all: its flow is the overflow flow (D5).
const UNREADABLE: &str = "not-an-address";

/// The options every case starts from: one worker, a queue deep enough for the
/// case, and no timeout that a test's clock advance could trip.
fn options(gate: &Arc<Semaphore>, fair: Option<FairConfig>) -> Options {
    // A spinner: a held request spends its wall time as CPU (ADR-0018), so the
    // debt these cases build is the time the test advanced, charged as CPU.
    let mut options = Options::new().blastfile(APP).script(
        0,
        Script::Spin {
            body: b"ok".to_vec(),
            gate: gate.clone(),
            extra: Duration::ZERO,
        },
    );
    options.cfg.max_workers = 1;
    options.cfg.queue_size = 256;
    options.cfg.queue_timeout = Duration::from_secs(3600);
    options.cfg.request_timeout = Duration::from_secs(3600);
    if let Some(fair) = fair {
        options.cfg.fair_queuing = true;
        options.cfg.fair = fair;
    }
    options
}

/// Fair knobs for the cases: a 1 ms quantum, so a 30 ms charge is 30 rounds of
/// debt, and the given debt ceiling.
fn fair(max_debt: Duration) -> FairConfig {
    FairConfig {
        quantum: Duration::from_millis(1),
        max_debt,
        ..FairConfig::default()
    }
}

/// The paths the one view has been handed, in the order the queue dispatched.
fn dispatched(world: &World) -> Vec<String> {
    world
        .log
        .lock()
        .expect("log lock")
        .received
        .iter()
        .filter_map(|(_, _, frame)| match frame {
            Frame::ReqHead(head) => Some(String::from_utf8_lossy(&head.target).into_owned()),
            _ => None,
        })
        .collect()
}

/// The client a `/<client>/<n>` path belongs to.
fn client(path: &str) -> char {
    path.as_bytes()[1] as char
}

/// One scheduler, its client, and the gate that holds the view's requests.
struct Rig {
    world: World,
    gate: Arc<Semaphore>,
    next_stream: u32,
}

impl Rig {
    fn start(fair: Option<FairConfig>) -> Self {
        let gate = Arc::new(Semaphore::new(0));
        let world = World::start(options(&gate, fair));
        Self {
            world,
            gate,
            next_stream: 1,
        }
    }

    /// Sends one `GET` from `peer`, as its own stream.
    async fn send(&mut self, peer: &str, path: &str) {
        let head = head_from("GET", path, peer, None);
        self.send_head(head).await;
    }

    /// Sends one request head as its own stream, with an empty body.
    async fn send_head(&mut self, head: blastit_frame::ReqHead) {
        let stream = self.next_stream;
        self.next_stream += 1;
        self.world.http.send_request(stream, head, b"").await;
    }

    fn dispatched(&self) -> Vec<String> {
        dispatched(&self.world)
    }

    /// Lets the scheduler read every frame the client sent. It runs on this
    /// thread, so yielding is enough to let it reach a steady state.
    async fn settle(&self) {
        for _ in 0..512 {
            tokio::task::yield_now().await;
        }
    }

    /// Waits until the `n`th dispatch (1-based) has reached the view.
    async fn wait_dispatched(&self, n: usize) {
        self.world.until(|world| dispatched(world).len() >= n).await;
    }

    /// Answers dispatches `from..=to` (1-based), one permit each. A dispatch is
    /// answered only once the view holds it, so the next one is always the one
    /// the queue chose after the last answer.
    async fn serve(&self, from: usize, to: usize) {
        for served in from..=to {
            self.wait_dispatched(served).await;
            self.gate.add_permits(1);
            self.settle().await;
        }
    }

    /// Answers held dispatches until the one for `path` is held. Dispatch `held`
    /// (1-based) is the one held now. Returns the index of `path`.
    async fn serve_until_held(&self, path: &str, held: usize) -> usize {
        self.wait_dispatched(held).await;
        let mut current = held;
        while self.dispatched()[current - 1] != path {
            self.gate.add_permits(1);
            self.settle().await;
            current += 1;
            self.wait_dispatched(current).await;
        }
        current
    }

    /// Moves the paused clock, which is what a held request measures.
    async fn advance(&self, by: Duration) {
        self.world.advance(by).await;
    }

    /// The `cost_ns` of the request event for `path`.
    fn cost_of(&self, path: &str) -> u64 {
        self.world
            .event_by_path(path)
            .unwrap_or_else(|| panic!("no request event for {path}"))
            .cost_ns()
    }

    /// The position of `path` in the dispatch order.
    fn position(&self, path: &str) -> usize {
        self.dispatched()
            .iter()
            .position(|dispatch| dispatch == path)
            .unwrap_or_else(|| panic!("{path} was never dispatched"))
    }
}

/// Leaves client A with a 30 ms charge and the slot free.
///
/// Dispatch 1 is a blocker from another client, dispatch 2 is A's heavy request.
/// The clock moves 30 ms while the heavy request is held, so the scheduler
/// charges it 30 ms.
async fn charge_heavy_a(rig: &mut Rig) {
    rig.send(Z, "/z/0").await;
    rig.settle().await;
    rig.send(A, "/a/1").await;
    rig.settle().await;
    rig.serve(1, 1).await;
    rig.wait_dispatched(2).await;
    rig.advance(Duration::from_millis(30)).await;
    rig.serve(2, 2).await;
}

/// Holds the slot with a new blocker, so what follows queues behind it.
async fn block_again(rig: &mut Rig, path: &str) {
    rig.send(Z, path).await;
    rig.settle().await;
}

#[tokio::test(start_paused = true)]
async fn s1_one_clients_burst_does_not_starve_another() {
    let mut rig = Rig::start(Some(fair(Duration::from_secs(5))));
    rig.send(A, "/a/0").await;
    rig.settle().await;
    for i in 1..=30 {
        rig.send(A, &format!("/a/{i}")).await;
    }
    for i in 1..=5 {
        rig.send(B, &format!("/b/{i}")).await;
    }
    rig.settle().await;
    rig.serve(1, 36).await;

    let order = rig.dispatched();
    assert_eq!(
        order.len(),
        36,
        "every request is dispatched once: {order:?}"
    );
    let last_b = order
        .iter()
        .rposition(|path| client(path) == 'b')
        .expect("B's requests were dispatched");
    assert!(
        last_b < 12,
        "B's five requests waited behind A's burst: {order:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn s2_an_idle_client_regains_its_place_without_banking_credit() {
    let mut rig = Rig::start(Some(fair(Duration::from_secs(5))));
    rig.send(Z, "/z/0").await;
    rig.settle().await;
    rig.send(A, "/a/0").await;
    for i in 1..=20 {
        rig.send(B, &format!("/b/{i}")).await;
    }
    rig.settle().await;
    rig.serve(1, 22).await;

    // A is idle for two minutes while B has the queue to itself. Whatever A
    // owed nothing is collected, and a collected flow starts from zero.
    rig.advance(Duration::from_secs(120)).await;
    block_again(&mut rig, "/z/1").await;
    for i in 1..=10 {
        rig.send(A, &format!("/a/{i}")).await;
    }
    for i in 1..=10 {
        rig.send(B, &format!("/b/{}", 20 + i)).await;
    }
    rig.settle().await;
    rig.serve(23, 43).await;

    let order = rig.dispatched();
    let burst = &order[23..43];
    assert!(
        burst
            .windows(2)
            .all(|pair| client(&pair[0]) != client(&pair[1])),
        "A's returning burst was served without alternating with B: {burst:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn s3_a_debtor_waits_its_turn() {
    let mut rig = Rig::start(Some(fair(Duration::from_millis(50))));
    charge_heavy_a(&mut rig).await;
    block_again(&mut rig, "/z/2").await;
    for i in 1..=20 {
        rig.send(B, &format!("/b/{i}")).await;
    }
    rig.send(A, "/a/2").await;
    rig.settle().await;
    rig.serve(3, 24).await;

    let last_b = rig.position("/b/20");
    assert!(
        rig.position("/a/2") > last_b,
        "A borrowed 30 ms and was served before B's backlog: {:?}",
        rig.dispatched()
    );
}

#[tokio::test(start_paused = true)]
async fn s3_debt_is_not_forgiven_before_the_idle_ttl() {
    let mut rig = Rig::start(Some(fair(Duration::from_millis(50))));
    charge_heavy_a(&mut rig).await;
    // 29 s idle is short of the 30 s TTL: the debt stays.
    rig.advance(Duration::from_secs(29)).await;
    block_again(&mut rig, "/z/2").await;
    for i in 1..=20 {
        rig.send(B, &format!("/b/{i}")).await;
    }
    rig.send(A, "/a/2").await;
    rig.settle().await;
    rig.serve(3, 24).await;

    assert!(
        rig.position("/a/2") > rig.position("/b/20"),
        "A's debt was forgiven before the TTL: {:?}",
        rig.dispatched()
    );
}

#[tokio::test(start_paused = true)]
async fn s3_debt_is_forgiven_once_the_client_has_been_idle_for_the_ttl() {
    let mut rig = Rig::start(Some(fair(Duration::from_millis(50))));
    charge_heavy_a(&mut rig).await;
    // 31 s idle is past the 30 s TTL: the flow is collected, and its debt with it.
    rig.advance(Duration::from_secs(31)).await;
    block_again(&mut rig, "/z/2").await;
    for i in 1..=20 {
        rig.send(B, &format!("/b/{i}")).await;
    }
    rig.send(A, "/a/2").await;
    rig.settle().await;
    rig.serve(3, 24).await;

    assert!(
        rig.position("/a/2") < rig.position("/b/3"),
        "A's forgiven flow still waited behind B's backlog: {:?}",
        rig.dispatched()
    );
}

#[tokio::test(start_paused = true)]
async fn a_debtors_wasted_turns_earn_its_network_no_credit() {
    // A and its neighbour N share one /24. A borrows 30 ms, then repays while its
    // own inner pass wastes the network's turns. Those wasted turns must not build
    // credit for the network: once A borrows again, the network is in debt, and
    // a bystander in another network is served before N.
    let mut rig = Rig::start(Some(fair(Duration::from_millis(50))));
    charge_heavy_a(&mut rig).await;
    block_again(&mut rig, "/z/2").await;
    // A2 repays A's debt, A3 is the second borrow, and A4 keeps the network's
    // backlog open past A3's dispatch, so A3's charge is not reset away.
    rig.send(A, "/a/2").await;
    rig.send(A, "/a/3").await;
    rig.send(A, "/a/4").await;
    rig.settle().await;
    let heavy = rig.serve_until_held("/a/3", 3).await;
    // While A3 is held, the neighbour N and a bystander C queue up behind it.
    for i in 1..=5 {
        rig.send(N, &format!("/n/{i}")).await;
    }
    for i in 1..=5 {
        rig.send(C, &format!("/c/{i}")).await;
    }
    rig.settle().await;
    rig.advance(Duration::from_millis(20)).await;
    rig.serve(heavy, heavy + 11).await;

    let order = rig.dispatched();
    let queued = &order[heavy..];
    assert!(
        queued[..5].iter().all(|path| client(path) == 'c'),
        "the debtor's network served its neighbour before the bystander: {queued:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn the_debt_floor_clamps_the_surplus_but_not_the_event_cost() {
    // A 5 ms floor against a 30 ms charge: the surplus is clamped to -5 ms, so
    // A's second request is back after about 10 of B's, not after all 20.
    let mut rig = Rig::start(Some(fair(Duration::from_millis(5))));
    charge_heavy_a(&mut rig).await;

    assert_eq!(
        rig.cost_of("/a/1"),
        30_000_000,
        "the request event carries the full charge, not the floor"
    );

    block_again(&mut rig, "/z/2").await;
    for i in 1..=20 {
        rig.send(B, &format!("/b/{i}")).await;
    }
    rig.send(A, "/a/2").await;
    rig.settle().await;
    rig.serve(3, 24).await;

    assert!(
        rig.position("/a/2") < rig.position("/b/20"),
        "a clamped debt still kept A behind all of B: {:?}",
        rig.dispatched()
    );
}

#[tokio::test(start_paused = true)]
async fn a_zero_quantum_is_floored_and_still_repays_a_debtor() {
    // A zero quantum would never repay a debt. The queue reads it as the 1 ms
    // floor, so A's second request is served after B's backlog, not never.
    let mut rig = Rig::start(Some(FairConfig {
        quantum: Duration::ZERO,
        max_debt: Duration::from_millis(50),
        ..FairConfig::default()
    }));
    charge_heavy_a(&mut rig).await;
    block_again(&mut rig, "/z/2").await;
    for i in 1..=5 {
        rig.send(B, &format!("/b/{i}")).await;
    }
    rig.send(A, "/a/2").await;
    rig.settle().await;
    rig.serve(3, 9).await;

    assert!(
        rig.position("/a/2") > rig.position("/b/5"),
        "a zero quantum must still repay A's debt, behind B: {:?}",
        rig.dispatched()
    );
}

#[tokio::test(start_paused = true)]
async fn a_burst_from_one_address_does_not_starve_its_neighbour_in_the_same_prefix() {
    // Inner round: one NAT behind one /24. A bursts 30; N's three requests still
    // alternate with A's, so N is done within the first few dispatches.
    let mut rig = Rig::start(Some(fair(Duration::from_secs(5))));
    rig.send(Z, "/z/0").await;
    rig.settle().await;
    for i in 1..=30 {
        rig.send(A, &format!("/a/{i}")).await;
    }
    for i in 1..=3 {
        rig.send(N, &format!("/n/{i}")).await;
    }
    rig.settle().await;
    rig.serve(1, 34).await;

    let order = rig.dispatched();
    let last_n = order
        .iter()
        .rposition(|path| client(path) == 'n')
        .expect("N's requests were dispatched");
    assert!(
        last_n < 9,
        "N waited behind its neighbour's burst inside the same prefix: {order:?}"
    );
}

/// The inner table with `per_outer` inner flows per outer flow.
fn inner_bounded(per_outer: usize) -> FairConfig {
    FairConfig {
        inner_max_per_outer: per_outer,
        ..fair(Duration::from_secs(5))
    }
}

/// Queues A×10, N×5 and M×5, all in one /24, behind a blocker, and drains them.
/// Returns the dispatch order after the blocker.
async fn three_neighbours(per_outer: usize) -> Vec<String> {
    let mut rig = Rig::start(Some(inner_bounded(per_outer)));
    rig.send(Z, "/z/0").await;
    rig.settle().await;
    for i in 1..=10 {
        rig.send(A, &format!("/a/{i}")).await;
    }
    for i in 1..=5 {
        rig.send(N, &format!("/n/{i}")).await;
    }
    for i in 1..=5 {
        rig.send(M, &format!("/m/{i}")).await;
    }
    rig.settle().await;
    rig.serve(1, 21).await;
    rig.dispatched()[1..].to_vec()
}

#[tokio::test(start_paused = true)]
async fn an_inner_table_overflow_shares_one_lane_within_its_prefix() {
    // One inner slot per /24: A has it, so N and M share the overflow inner flow,
    // which serves them first come, first served. M waits until N is done.
    let order = three_neighbours(1).await;
    let last_n = order.iter().rposition(|path| client(path) == 'n').unwrap();
    let first_m = order.iter().position(|path| client(path) == 'm').unwrap();
    assert!(
        first_m > last_n,
        "M did not share the overflow inner flow with N: {order:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn with_room_in_the_inner_table_each_neighbour_gets_its_own_inner_flow() {
    // The accepted twin of the case above: with room for three inner flows, M
    // alternates with N from the start instead of queueing behind it.
    let order = three_neighbours(3).await;
    let last_n = order.iter().rposition(|path| client(path) == 'n').unwrap();
    let first_m = order.iter().position(|path| client(path) == 'm').unwrap();
    assert!(
        first_m < last_n,
        "M waited behind N although each had an inner flow: {order:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn s5_fair_queuing_off_is_fifo_in_arrival_order() {
    let mut rig = Rig::start(None);
    rig.send(A, "/a/0").await;
    rig.settle().await;
    for i in 1..=5 {
        rig.send(A, &format!("/a/{i}")).await;
    }
    for i in 1..=5 {
        rig.send(B, &format!("/b/{i}")).await;
    }
    rig.settle().await;
    rig.serve(1, 11).await;

    let expected: Vec<String> = std::iter::once("/a/0".to_string())
        .chain((1..=5).map(|i| format!("/a/{i}")))
        .chain((1..=5).map(|i| format!("/b/{i}")))
        .collect();
    assert_eq!(
        rig.dispatched(),
        expected,
        "fair queuing off must serve exactly in arrival order"
    );
}

#[tokio::test(start_paused = true)]
async fn s6_clients_beyond_the_outer_table_share_one_overflow_lane() {
    // One outer slot: A holds it, so B's network is the overflow lane. B borrows
    // 30 ms there, and C, which overflowed too, shares that debt.
    let mut rig = Rig::start(Some(FairConfig {
        outer_max: 1,
        ..fair(Duration::from_millis(50))
    }));
    rig.send(A, "/a/0").await;
    rig.settle().await;
    rig.send(B, "/b/1").await;
    rig.send(C, "/c/1").await;
    for i in 1..=20 {
        rig.send(A, &format!("/a/{i}")).await;
    }
    rig.settle().await;
    rig.serve(1, 1).await;
    rig.wait_dispatched(2).await;
    rig.advance(Duration::from_millis(30)).await;
    rig.serve(2, 2).await;
    rig.serve(3, 23).await;

    assert!(
        rig.position("/c/1") > rig.position("/a/20"),
        "C did not share the overflow lane's debt: {:?}",
        rig.dispatched()
    );
}

#[tokio::test(start_paused = true)]
async fn s6_a_request_with_no_readable_address_goes_to_the_overflow_lane() {
    let mut rig = Rig::start(Some(FairConfig {
        outer_max: 1,
        ..fair(Duration::from_millis(50))
    }));
    rig.send(A, "/a/0").await;
    rig.settle().await;
    rig.send(B, "/b/1").await;
    rig.send(UNREADABLE, "/u/1").await;
    for i in 1..=20 {
        rig.send(A, &format!("/a/{i}")).await;
    }
    rig.settle().await;
    rig.serve(1, 1).await;
    rig.wait_dispatched(2).await;
    rig.advance(Duration::from_millis(30)).await;
    rig.serve(2, 2).await;
    rig.serve(3, 23).await;

    assert!(
        rig.position("/u/1") > rig.position("/a/20"),
        "an unreadable address did not join the overflow lane: {:?}",
        rig.dispatched()
    );
}

#[tokio::test(start_paused = true)]
async fn s6_once_a_slot_frees_a_formerly_overflowed_client_gets_its_own_lane() {
    // Two outer slots, held by A and B. C, D and E overflow into one lane. When A
    // and B drain, the table has room again: C's next request takes its own outer
    // flow, which alternates with the overflow backlog of D and E instead of
    // joining it.
    let mut rig = Rig::start(Some(FairConfig {
        outer_max: 2,
        ..fair(Duration::from_secs(5))
    }));
    rig.send(A, "/a/0").await;
    rig.settle().await;
    rig.send(B, "/b/1").await;
    rig.send(C, "/c/1").await;
    for i in 1..=5 {
        rig.send(D, &format!("/d/{i}")).await;
    }
    for i in 1..=5 {
        rig.send(E, &format!("/e/{i}")).await;
    }
    rig.settle().await;
    rig.serve(1, 2).await;
    // The overflow lane serves C's first request now, with A and B gone.
    let c_first = rig.serve_until_held("/c/1", 3).await;
    assert_eq!(
        c_first, 3,
        "C's first request leaves the overflow lane next"
    );
    for i in 2..=6 {
        rig.send(C, &format!("/c/{i}")).await;
    }
    rig.settle().await;
    rig.serve(3, 18).await;

    let queued = &rig.dispatched()[3..];
    let c_in_first_six = queued[..6]
        .iter()
        .filter(|path| client(path) == 'c')
        .count();
    assert_eq!(
        c_in_first_six, 3,
        "C did not alternate with the overflow lane's backlog: {queued:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn header_and_cookie_values_never_reach_the_event_log() {
    let mut rig = Rig::start(Some(fair(Duration::from_secs(5))));
    let mut head = head_from("GET", "/a/1", A, None);
    head.headers.push((
        b"Authorization".to_vec(),
        b"Bearer TOPSECRET-token".to_vec(),
    ));
    head.headers
        .push((b"Cookie".to_vec(), b"sessionid=TOPSECRET-cookie".to_vec()));
    rig.send_head(head).await;
    rig.settle().await;
    rig.serve(1, 1).await;

    assert!(
        !rig.world.requests().is_empty(),
        "the request event must exist for the check to mean anything"
    );
    let leaked: Vec<String> = rig
        .world
        .event_lines()
        .into_iter()
        .filter(|line| line.contains("TOPSECRET"))
        .collect();
    assert!(
        leaked.is_empty(),
        "a header or cookie value was logged: {leaked:?}"
    );
}
