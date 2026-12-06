//! Critical: the Node shim's per-flow CPU surface (ADR-0018 point 7).
//!
//! The real addon, loaded by the real `node`, answers `threadCpuNs()` and
//! `encodeCost(id, cpuNs)`. The bytes it returns are decoded by the canonical
//! `blastit-frame` decoder and compared with the codec's own encoding, so a `COST` the
//! bootstrap writes is the frame the scheduler reads. Allowed paths (the clock advances
//! over work and not over a sleep; a cost keeps its stream id and its exact count up to
//! the largest a `Number` holds) and refused paths (an id or a count a `Number` cannot
//! carry exactly, and a value of the wrong type) are both checked.

mod common;

use std::process::Command;

use blastit_frame::{Decoder, Frame, Limits};
use common::{Case, Host};

/// `2^53 - 1`: the largest count a JavaScript `Number` holds exactly.
const MAX_EXACT: u64 = (1 << 53) - 1;

/// A busy loop must advance the thread's CPU clock by at least this much.
const WORK_FLOOR_NS: u64 = 20_000_000;

/// A 200 ms sleep must not advance the thread CPU clock by more than this. A sleep
/// spends wall time, not CPU, so a reading near 200 ms would mean the clock is wall time.
const SLEEP_CEILING_NS: u64 = 50_000_000;

const CASES: &[(&str, Case)] = &[
    (
        "encode_cost_is_the_canonical_cost_frame",
        encode_cost_is_the_canonical_cost_frame,
    ),
    (
        "encode_cost_keeps_the_largest_stream_id_and_exact_count",
        encode_cost_keeps_the_largest_stream_id_and_exact_count,
    ),
    (
        "encode_cost_refuses_what_a_number_cannot_carry",
        encode_cost_refuses_what_a_number_cannot_carry,
    ),
    (
        "thread_cpu_ns_advances_over_work_and_not_over_a_sleep",
        thread_cpu_ns_advances_over_work_and_not_over_a_sleep,
    ),
];

const ONE_COST: &str = "const shim = require(process.argv[2]);\n\
process.stdout.write(Buffer.from(shim.encodeCost(7, 123456789)).toString('hex'));\n";

const EDGES: &str = "const shim = require(process.argv[2]);\n\
const hex = (buf) => Buffer.from(buf).toString('hex');\n\
console.log(hex(shim.encodeCost(4294967295, 2 ** 53 - 1)));\n\
console.log(hex(shim.encodeCost(0, 0)));\n";

const REFUSALS: &str = r#"const shim = require(process.argv[2]);
const attempts = [
  () => shim.encodeCost(4294967296, 1),
  () => shim.encodeCost(-1, 1),
  () => shim.encodeCost(1.5, 1),
  () => shim.encodeCost(1, 2 ** 53),
  () => shim.encodeCost(1, -5),
  () => shim.encodeCost(1, NaN),
  () => shim.encodeCost(1, Infinity),
  () => shim.encodeCost(1, '5'),
  () => shim.encodeCost(1),
  () => shim.encodeCost(1, 42),
];
for (const attempt of attempts) {
  try {
    attempt();
    console.log('ok');
  } catch (err) {
    console.log('err ' + String(err.message).split('\n')[0]);
  }
}
"#;

const CLOCK: &str = r#"const shim = require(process.argv[2]);
const first = shim.threadCpuNs();
const readings = [first];
let sink = 0;
while (readings[readings.length - 1] - first < 20000000 && readings.length < 5000) {
  for (let i = 0; i < 50000; i++) sink += i;
  readings.push(shim.threadCpuNs());
}
const before = shim.threadCpuNs();
Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 200);
const after = shim.threadCpuNs();
console.log(readings.join('\n'));
console.log('slept ' + (after - before));
console.log('sink ' + sink);
"#;

fn main() {
    match common::host() {
        Ok(host) => common::run(CASES, &host),
        Err(reason) => {
            println!("FAIL host: {reason}");
            std::process::exit(1);
        }
    }
}

/// Runs `script` under the host's `node`, with the shim's path as its argument and an
/// empty environment, and returns its stdout. A non-zero exit is an error that names
/// the status and stderr.
fn run_node(host: &Host, name: &str, script: &str) -> Result<String, String> {
    let file = common::scratch(name)?.join("probe.cjs");
    common::write_file(&file, script)?;
    let output = Command::new(&host.node)
        .arg(&file)
        .arg(&host.shim)
        .env_clear()
        .output()
        .map_err(|err| format!("run node: {err}"))?;
    if !output.status.success() {
        return Err(format!(
            "node exited {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// The one frame in `wire`, with its stream id. Bytes beyond that frame are an error.
fn only_frame(wire: &[u8]) -> Result<(u32, Frame), String> {
    let mut decoder = Decoder::new(Limits::default());
    decoder.push(wire);
    let first = decoder
        .next_frame()
        .map_err(|err| err.to_string())?
        .ok_or_else(|| "no complete frame".to_owned())?;
    match decoder.next_frame() {
        Ok(None) => Ok(first),
        Ok(Some(_)) => Err("more than one frame".to_owned()),
        Err(err) => Err(err.to_string()),
    }
}

/// Decodes the lowercase hex `node` printed.
fn unhex(text: &str) -> Result<Vec<u8>, String> {
    if !text.len().is_multiple_of(2) {
        return Err("the node output is not whole bytes".to_owned());
    }
    text.as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            std::str::from_utf8(pair)
                .ok()
                .and_then(|digits| u8::from_str_radix(digits, 16).ok())
                .ok_or_else(|| "the node output is not hex".to_owned())
        })
        .collect()
}

/// The canonical `blastit-frame` encoding of `COST(cpu_ns)` on stream `id`.
fn canonical(cpu_ns: u64, id: u32) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    Limits::default()
        .encode(&Frame::Cost { cpu_ns }, id, &mut bytes)
        .map_err(|err| err.to_string())?;
    Ok(bytes)
}

fn encode_cost_is_the_canonical_cost_frame(host: &Host) -> Result<(), String> {
    let wire = unhex(run_node(host, "cost-frame", ONE_COST)?.trim())?;
    let (id, frame) = only_frame(&wire)?;
    if id != 7
        || !matches!(
            frame,
            Frame::Cost {
                cpu_ns: 123_456_789
            }
        )
    {
        return Err(format!(
            "decoded stream {id} as {frame:?}, not COST 123456789 on stream 7"
        ));
    }
    if wire != canonical(123_456_789, 7)? {
        return Err("the addon's bytes differ from the canonical encoding".to_owned());
    }
    Ok(())
}

fn encode_cost_keeps_the_largest_stream_id_and_exact_count(host: &Host) -> Result<(), String> {
    let text = run_node(host, "cost-edges", EDGES)?;
    let mut lines = text.lines();
    let top = lines.next().ok_or_else(|| "no top-edge frame".to_owned())?;
    let zero = lines
        .next()
        .ok_or_else(|| "no zero-edge frame".to_owned())?;
    let (top_id, top_frame) = only_frame(&unhex(top)?)?;
    if top_id != u32::MAX || !matches!(top_frame, Frame::Cost { cpu_ns } if cpu_ns == MAX_EXACT) {
        return Err(format!(
            "the largest edge decoded as stream {top_id}, {top_frame:?}"
        ));
    }
    let (zero_id, zero_frame) = only_frame(&unhex(zero)?)?;
    if zero_id != 0 || !matches!(zero_frame, Frame::Cost { cpu_ns: 0 }) {
        return Err(format!(
            "the zero edge decoded as stream {zero_id}, {zero_frame:?}"
        ));
    }
    Ok(())
}

fn encode_cost_refuses_what_a_number_cannot_carry(host: &Host) -> Result<(), String> {
    let text = run_node(host, "cost-refusals", REFUSALS)?;
    let outcomes: Vec<&str> = text.lines().collect();
    if outcomes.len() != 10 {
        return Err(format!(
            "expected 10 outcomes, got {}: {text}",
            outcomes.len()
        ));
    }
    for (index, outcome) in outcomes[..9].iter().enumerate() {
        match outcome.strip_prefix("err ") {
            Some(reason) if !reason.is_empty() => {}
            _ => return Err(format!("attempt {index} was accepted: {outcome}")),
        }
    }
    if outcomes[9] != "ok" {
        return Err(format!("the control attempt was refused: {}", outcomes[9]));
    }
    Ok(())
}

fn parse_ns(text: &str) -> Result<u64, String> {
    text.trim()
        .parse::<u64>()
        .map_err(|err| format!("a clock reading {text:?}: {err}"))
}

fn thread_cpu_ns_advances_over_work_and_not_over_a_sleep(host: &Host) -> Result<(), String> {
    let text = run_node(host, "cost-clock", CLOCK)?;
    let mut readings = Vec::new();
    let mut slept = None;
    for line in text.lines() {
        if let Some(ns) = line.strip_prefix("slept ") {
            slept = Some(parse_ns(ns)?);
        } else if !line.starts_with("sink ") {
            readings.push(parse_ns(line)?);
        }
    }
    let (Some(first), Some(last)) = (readings.first().copied(), readings.last().copied()) else {
        return Err("the clock was never read".to_owned());
    };
    if readings.len() < 2 || first == 0 {
        return Err(format!("the clock gave {readings:?}, not a running count"));
    }
    if readings.windows(2).any(|pair| pair[0] > pair[1]) {
        return Err("the thread CPU clock went backwards".to_owned());
    }
    if readings.iter().any(|reading| *reading > MAX_EXACT) {
        return Err("a reading is past 2^53 - 1 and would not be exact".to_owned());
    }
    if last - first < WORK_FLOOR_NS {
        return Err(format!(
            "a busy loop advanced the clock {} ns, under {WORK_FLOOR_NS} ns",
            last - first
        ));
    }
    let slept = slept.ok_or_else(|| "the sleep was not measured".to_owned())?;
    if slept > SLEEP_CEILING_NS {
        return Err(format!(
            "a 200 ms sleep advanced the CPU clock {slept} ns: it is not CPU time"
        ));
    }
    Ok(())
}
