//! Critical: per-flow CPU attribution in a Node view (ADR-0018 point 7, #220).
//!
//! Real `node`, the real shim and the real bootstrap run `tests/fixtures/node-cost/app.mjs`
//! over real `view.chan` frames. A flow is charged the CPU it spends and no other flow's:
//! a spinning flow is charged its own CPU beside quiet flows, the continuations it starts
//! (`await`, timers, `nextTick`, a `net` callback) charge it, a callback of a socket made
//! at startup is unowned, and neither a flow that sends nothing nor a cancelled stream's
//! late callbacks charge a neighbour or the dead stream.

mod common;

use std::time::Duration;

use blastit_frame::{DoneOutcome, Frame};
use common::cost::{self, Step};
use common::{Case, Host, Launched};

const APP: &str = include_str!("fixtures/node-cost/app.mjs");

/// The continuations a flow may start, each of which spins 40 ms inside itself.
const CONTINUATIONS: &[&str] = &[
    "/cont/await",
    "/cont/timeout",
    "/cont/immediate",
    "/cont/tick",
    "/cont/net",
];

/// A quiet flow's charge, however many of them run at once. A quiet flow spends a few
/// hundred microseconds; a charge past this carries another flow's CPU.
const QUIET_CEILING_NS: u64 = 5_000_000;

/// The slack a single flow's charge may exceed its own CPU by: the response itself.
const SLACK_NS: u64 = 10_000_000;

const CASES: &[(&str, Case)] = &[
    (
        "a_spinning_flow_is_charged_its_own_cpu_while_eight_quiet_flows_run",
        a_spinning_flow_is_charged_its_own_cpu_while_eight_quiet_flows_run,
    ),
    (
        "continuations_charge_the_flow_that_started_them",
        continuations_charge_the_flow_that_started_them,
    ),
    (
        "a_callback_of_a_socket_made_at_startup_is_unowned",
        a_callback_of_a_socket_made_at_startup_is_unowned,
    ),
    (
        "a_flow_that_sends_nothing_but_burns_cpu_is_not_charged_to_its_neighbours",
        a_flow_that_sends_nothing_but_burns_cpu_is_not_charged_to_its_neighbours,
    ),
    (
        "a_cancelled_streams_late_callbacks_charge_nothing_after_done",
        a_cancelled_streams_late_callbacks_charge_nothing_after_done,
    ),
];

fn main() {
    match common::host() {
        Ok(host) => common::run(CASES, &host),
        Err(reason) => {
            println!("FAIL host: {reason}");
            std::process::exit(1);
        }
    }
}

/// Stops the view and returns the case's outcome. A failing case names the view's stderr,
/// so a view that exits mid-case says why.
fn conclude(launched: Launched, outcome: Result<(), String>) -> Result<(), String> {
    common::kill_and_reap(launched.pid);
    let stderr = common::stderr_text(launched.stderr);
    outcome.map_err(|err| format!("{err}; the view said: {stderr}"))
}

/// Boots the HTTP app as a fresh project's entry, past its `READY`.
fn boot(host: &Host, name: &str) -> Result<Launched, String> {
    let root = common::scratch(name)?;
    let entry = root.join("app/entry.mjs");
    common::write_file(&entry, APP)?;
    let runtime = common::prepare(host, &entry)?;
    let mut launched = common::launch(&runtime, &root.join("work"), common::swapped_env())?;
    if let Err(err) = launched.wire.ready() {
        common::kill_and_reap(launched.pid);
        let stderr = common::stderr_text(launched.stderr);
        return Err(format!("{err}; the view said: {stderr}"));
    }
    Ok(launched)
}

/// Whether `charged` is within a tenth of `truth`.
fn within_a_tenth(charged: u64, truth: u64) -> bool {
    charged.abs_diff(truth) * 10 <= truth
}

fn a_spinning_flow_is_charged_its_own_cpu_while_eight_quiet_flows_run(
    host: &Host,
) -> Result<(), String> {
    let mut launched = boot(host, "attribution-spin")?;
    let outcome = spin_beside_quiet(&mut launched);
    conclude(launched, outcome)
}

fn spin_beside_quiet(launched: &mut Launched) -> Result<(), String> {
    launched
        .wire
        .send(&common::head("GET", "/spin?ms=50", &[]), 1)?;
    for id in 2..=9 {
        launched
            .wire
            .send(&common::head("GET", "/quiet", &[]), id)?;
    }
    let ids: Vec<u32> = (1..=9).collect();
    let replies = cost::replies(&mut launched.wire, &ids)?;
    let spinner = &replies[0];
    if spinner.status != 200 || spinner.done != Some(DoneOutcome::Completed) {
        return Err(format!(
            "the spinning flow answered {} with DONE {:?}",
            spinner.status, spinner.done
        ));
    }
    let truth = cost::spun(spinner)?;
    let excess = i128::from(spinner.cost) - i128::from(truth); // COSTDIAG (remove)
    println!(
        "COSTDIAG spin truth={truth} charged={} excess={excess}",
        spinner.cost
    ); // COSTDIAG (remove)
    let quiet_max = replies
        .iter()
        .skip(1)
        .map(|reply| reply.cost)
        .max()
        .unwrap_or(0); // COSTDIAG (remove)
    println!("COSTDIAG quiet max={quiet_max}"); // COSTDIAG (remove)
    if truth < 50_000_000 {
        return Err(format!(
            "the spin measured {truth} ns, under 50 ms: the case proves nothing"
        ));
    }
    if !within_a_tenth(spinner.cost, truth) {
        return Err(format!(
            "the spinning flow was charged {} ns for {truth} ns of its own CPU",
            spinner.cost
        ));
    }
    for (quiet, id) in replies.iter().zip(&ids).skip(1) {
        if quiet.status != 200 {
            return Err(format!("quiet flow {id} answered {}", quiet.status));
        }
        if quiet.cost > QUIET_CEILING_NS {
            return Err(format!(
                "quiet flow {id} was charged {} ns: it carries another flow's CPU",
                quiet.cost
            ));
        }
    }
    Ok(())
}

fn continuations_charge_the_flow_that_started_them(host: &Host) -> Result<(), String> {
    let mut launched = boot(host, "attribution-continuations")?;
    let outcome = check_continuations(&mut launched);
    conclude(launched, outcome)
}

/// Each continuation spins 40 ms inside itself. The flow that started it must be charged
/// that spin, and not much beyond it.
fn check_continuations(launched: &mut Launched) -> Result<(), String> {
    for (index, path) in CONTINUATIONS.iter().enumerate() {
        let id = u32::try_from(index + 1).map_err(|err| err.to_string())?;
        launched.wire.send(&common::head("GET", path, &[]), id)?;
        let reply = cost::replies(&mut launched.wire, &[id])?.remove(0);
        if reply.status != 200 {
            return Err(format!("{path} answered {}", reply.status));
        }
        let truth = cost::spun(&reply)?;
        let excess = i128::from(reply.cost) - i128::from(truth); // COSTDIAG (remove)
        println!(
            "COSTDIAG cont:{path} truth={truth} charged={} excess={excess}",
            reply.cost
        ); // COSTDIAG (remove)
        if truth < 35_000_000 {
            return Err(format!(
                "{path} spun {truth} ns, under 35 ms: the case proves nothing"
            ));
        }
        if reply.cost.saturating_mul(10) < truth.saturating_mul(9) {
            return Err(format!(
                "{path} spun {truth} ns but was charged {} ns: its continuation's CPU was lost",
                reply.cost
            ));
        }
        if reply.cost > truth + SLACK_NS {
            return Err(format!(
                "{path} was charged {} ns for {truth} ns of its own CPU",
                reply.cost
            ));
        }
    }
    Ok(())
}

fn a_callback_of_a_socket_made_at_startup_is_unowned(host: &Host) -> Result<(), String> {
    let mut launched = boot(host, "attribution-unowned")?;
    let outcome = check_unowned(&mut launched);
    conclude(launched, outcome)
}

/// The startup socket's accepted peer spins 40 ms in its `data` callback, which has no
/// flow. The flow that waited for the answer must not be charged for that spin.
fn check_unowned(launched: &mut Launched) -> Result<(), String> {
    launched
        .wire
        .send(&common::head("GET", "/unowned", &[]), 1)?;
    let reply = cost::replies(&mut launched.wire, &[1])?.remove(0);
    if reply.status != 200 {
        return Err(format!("the waiting flow answered {}", reply.status));
    }
    let spun = cost::spun(&reply)?;
    if spun < 35_000_000 {
        return Err(format!(
            "the startup callback spun {spun} ns, under 35 ms: the case proves nothing"
        ));
    }
    if reply.cost.saturating_mul(4) > spun {
        return Err(format!(
            "the startup callback spun {spun} ns and the flow waiting for it was charged {} ns",
            reply.cost
        ));
    }
    Ok(())
}

fn a_flow_that_sends_nothing_but_burns_cpu_is_not_charged_to_its_neighbours(
    host: &Host,
) -> Result<(), String> {
    let mut launched = boot(host, "attribution-silent")?;
    let outcome = check_silent_burn(&mut launched);
    conclude(launched, outcome)
}

/// Stream 1 burns 100 ms and never sends. Stream 2 is quiet: it must not carry that burn.
/// Cancelled at last, stream 1 pays its own 100 ms in the COST before its DONE.
fn check_silent_burn(launched: &mut Launched) -> Result<(), String> {
    launched
        .wire
        .send(&common::head("GET", "/silent-burn?ms=100", &[]), 1)?;
    launched.wire.send(&common::head("GET", "/quiet", &[]), 2)?;
    let neighbour = cost::replies(&mut launched.wire, &[2])?.remove(0);
    if neighbour.status != 200 {
        return Err(format!("the neighbour answered {}", neighbour.status));
    }
    if neighbour.cost > QUIET_CEILING_NS {
        return Err(format!(
            "the neighbour was charged {} ns for stream 1's burn",
            neighbour.cost
        ));
    }
    launched.wire.send(&Frame::Cancel, 1)?;
    let burner = cost::replies(&mut launched.wire, &[1])?.remove(0);
    if burner.done != Some(DoneOutcome::Aborted) {
        return Err(format!(
            "the cancelled burner closed with {:?}",
            burner.done
        ));
    }
    if burner.cost < 90_000_000 {
        return Err(format!(
            "the burn was charged {} ns at its close, not the 100 ms it spent",
            burner.cost
        ));
    }
    Ok(())
}

fn a_cancelled_streams_late_callbacks_charge_nothing_after_done(host: &Host) -> Result<(), String> {
    let mut launched = boot(host, "attribution-late")?;
    let outcome = check_late(&mut launched);
    conclude(launched, outcome)
}

/// Two cancelled streams whose handler runs late: `/late` fires 40 ms after its DONE and
/// burns 60 ms, and `/late-head` writes its head 40 ms after its DONE. Nothing may be sent
/// for a dead stream (no RESP_HEAD, no COST, no RESP_END), and a later flow must not carry
/// the 60 ms.
fn check_late(launched: &mut Launched) -> Result<(), String> {
    for (cancelled, later, path) in [(1, 2, "/late"), (3, 4, "/late-head")] {
        cancel_then_late(launched, path, cancelled, later)?;
    }
    Ok(())
}

/// Cancels stream `cancelled` on `path`, then watches the 300 ms in which its late callback
/// would answer: a frame in that window, a RESP_HEAD or a COST among them, fails the case.
/// Then a quiet flow `later` must not carry the late CPU.
fn cancel_then_late(
    launched: &mut Launched,
    path: &str,
    cancelled: u32,
    later: u32,
) -> Result<(), String> {
    launched
        .wire
        .send(&common::head("GET", path, &[]), cancelled)?;
    launched.wire.send(&Frame::Cancel, cancelled)?;
    let stream = cost::replies(&mut launched.wire, &[cancelled])?.remove(0);
    if stream.done != Some(DoneOutcome::Aborted) {
        return Err(format!(
            "{path}: the cancelled stream closed with {:?}",
            stream.done
        ));
    }
    if stream
        .steps
        .iter()
        .any(|step| matches!(step, Step::Frame("RESP_END")))
    {
        return Err(format!("{path}: a cancelled stream sent RESP_END"));
    }
    launched
        .wire
        .quiet_for(Duration::from_millis(300))
        .map_err(|err| format!("{path}: a frame followed the DONE: {err}"))?;
    launched
        .wire
        .send(&common::head("GET", "/quiet", &[]), later)?;
    let after = cost::replies(&mut launched.wire, &[later])?.remove(0);
    if after.cost > QUIET_CEILING_NS {
        return Err(format!(
            "{path}: a later flow was charged {} ns of the cancelled stream's late CPU",
            after.cost
        ));
    }
    Ok(())
}
