//! Forking, thread counting, `chdir` and a process's kernel CPU total.

use std::ffi::CStr;
use std::io::{self, Write};

use crate::error::Error;
use crate::pid::{Pid, impossible};

/// How many threads the calling process has, from `/proc/self/status`.
///
/// [`fork`] uses this to enforce init's invariant: it is single-threaded at
/// every `fork()` (ARCHITECTURE.md §2.1). A thread that exists for any reason —
/// a tokio runtime, a BLAS pool, a `std::thread::spawn` — makes the check fail.
///
/// **The check is advisory.** It reads a file and then forks, so a thread born
/// in between is not caught, and `/proc` is the only place the number comes
/// from. What it catches is the mistake the invariant is usually broken by —
/// code that starts a runtime, or spawns a thread, and forks afterwards — not a
/// deliberate race. When the count cannot be read at all the answer is
/// [`Error::ThreadCount`], and the C1b binary treats that as fatal: if the
/// invariant cannot be *checked*, init does not fork.
///
/// **It allocates nothing.** The file is read with raw `open`/`read`/`close`
/// into a fixed stack buffer: [`fork`] and [`crate::install`] call this from
/// inside a child of `fork()`, where an allocation can wait forever on a lock
/// another thread held at the instant of the fork.
pub fn thread_count() -> io::Result<usize> {
    // SAFETY: the path is a NUL-terminated literal and neither flag takes an
    // argument.
    let fd = unsafe {
        libc::open(
            c"/proc/self/status".as_ptr(),
            libc::O_RDONLY | libc::O_CLOEXEC,
        )
    };
    if fd == -1 {
        return Err(io::Error::last_os_error());
    }
    let found = scan_threads(fd);
    // SAFETY: `fd` was opened above and nothing else in this process owns it.
    unsafe { libc::close(fd) };
    match found? {
        Some(threads) => Ok(threads),
        None => Err(Error::ThreadCount {
            detail: "/proc/self/status has no Threads: line",
        }
        .into()),
    }
}

/// The `Threads:` value of the `/proc/self/status` behind `fd`, or `None` when
/// the file has no such line.
///
/// Reads in fixed-size chunks and carries its state between them, so the field
/// may straddle a read boundary. Every step is a syscall or arithmetic on this
/// frame — [`thread_count`] runs in a child of `fork()`.
fn scan_threads(fd: libc::c_int) -> io::Result<Option<usize>> {
    /// The field this scan looks for.
    const FIELD: &[u8] = b"Threads:";
    /// How much of the file is read at a time.
    const CHUNK: usize = 512;

    /// What the scan is waiting for next.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Phase {
        /// Matching the `Threads:` prefix.
        Field,
        /// Past the colon, before the first digit (a tab, usually).
        Value,
        /// Reading the digits.
        Digits,
    }

    let mut buffer = [0_u8; CHUNK];
    let mut phase = Phase::Field;
    let mut matched = 0;
    let mut value = 0_usize;
    loop {
        // SAFETY: `buffer` is `CHUNK` bytes of writable storage, which `read`
        // fills at most completely.
        let read = unsafe { libc::read(fd, buffer.as_mut_ptr().cast::<libc::c_void>(), CHUNK) };
        if read == -1 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return Err(err);
        }
        if read == 0 {
            break;
        }
        for &byte in &buffer[..read as usize] {
            match phase {
                Phase::Field => {
                    if byte == FIELD[matched] {
                        matched += 1;
                        if matched == FIELD.len() {
                            phase = Phase::Value;
                        }
                    } else {
                        // Restart, keeping a first byte that could begin again.
                        matched = usize::from(byte == FIELD[0]);
                    }
                }
                Phase::Value => {
                    if byte.is_ascii_digit() {
                        value = usize::from(byte - b'0');
                        phase = Phase::Digits;
                    } else if byte == b'\n' {
                        return Err(not_a_number());
                    }
                }
                Phase::Digits => {
                    if byte.is_ascii_digit() {
                        value = value
                            .checked_mul(10)
                            .and_then(|current| current.checked_add(usize::from(byte - b'0')))
                            .ok_or_else(not_a_number)?;
                    } else {
                        return Ok(Some(value));
                    }
                }
            }
        }
    }
    match phase {
        Phase::Digits => Ok(Some(value)),
        Phase::Value => Err(not_a_number()),
        Phase::Field => Ok(None),
    }
}

/// The `Threads:` line was there but held no number.
fn not_a_number() -> io::Error {
    Error::ThreadCount {
        detail: "the Threads: line of /proc/self/status is not a number",
    }
    .into()
}

/// How many one-millisecond steps [`fork`] waits for a joined thread to leave
/// the count: about a tenth of a second, enough for the kernel to finish
/// `release_task`, and far below any boot's own waits.
const SETTLE_STEPS: u32 = 100;

/// The thread count [`fork`] acts on: [`thread_count`], re-read for up to
/// `SETTLE_STEPS` milliseconds while it is not 1, so a joined thread the kernel
/// has not released yet is not taken for a live one.
///
/// It returns the last count it read, so a process that really has a second
/// thread is refused with the number it had. It allocates nothing and calls only
/// `nanosleep` and the same `/proc` read as [`thread_count`], so it is as safe as
/// [`fork`]'s own check in a process that is about to fork.
fn settled_thread_count() -> io::Result<usize> {
    let mut threads = thread_count()?;
    let mut steps = 0;
    while threads != 1 && steps < SETTLE_STEPS {
        nap_one_millisecond();
        threads = thread_count()?;
        steps += 1;
    }
    Ok(threads)
}

/// Sleeps for one millisecond with `nanosleep`, which is async-signal-safe. A
/// sleep cut short by a signal returns early, which the settle loop tolerates:
/// it counts steps, not time.
fn nap_one_millisecond() {
    let pause = libc::timespec {
        tv_sec: 0,
        tv_nsec: 1_000_000,
    };
    // SAFETY: `pause` is a valid `timespec` that lives across the call, and a
    // null remainder pointer is allowed when the caller does not need one.
    unsafe { libc::nanosleep(&pause, std::ptr::null_mut()) };
}

/// The result of a successful [`fork`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Fork {
    /// Running in the parent: the pid of the new child.
    Parent(Pid),
    /// Running in the child: everything is a copy of the parent, except the pid.
    Child,
}

impl Fork {
    /// The child's pid, when this is the parent's side of a fork.
    pub fn pid(self) -> Option<Pid> {
        match self {
            Self::Parent(pid) => Some(pid),
            Self::Child => None,
        }
    }
}

/// `fork()`, refusing to run when more than one thread is alive.
///
/// A `fork` in a multi-threaded process copies only the calling thread, so
/// every lock another thread held at that moment stays locked forever in the
/// child; init must therefore be single-threaded whenever it forks (§2.1).
/// This function checks [`thread_count`] first and fails with
/// [`Error::NotSingleThreaded`] instead of forking.
///
/// **A joined thread can still be counted.** `pthread_join` returns once the
/// thread's code has finished, but the kernel drops that thread from the thread
/// group only after the joiner is woken (`release_task`). A `/proc/self/status`
/// read straight after a join can therefore still show it: the stage-1 load
/// watchdog joins its thread and then forks a view. So the count is re-read every
/// millisecond for up to `SETTLE_STEPS` before this refuses. The wait is bounded,
/// and a thread that is really alive is still refused once it has run out.
///
/// On success the child gets `Fork::Child` and the parent gets
/// `Fork::Parent(pid)`. The child must only do async-signal-safe work until it
/// has replaced its address space or restored the state it needs; see the
/// crate-level sequence.
///
/// The one sanctioned exception is [`crate::child::enter`], the view child
/// sequence: it allocates and reads `/proc` by design, which is not
/// async-signal-safe. It is sound only because this fork saw exactly one thread
/// (ARCHITECTURE.md §2.1); see the `child` module documentation.
pub fn fork() -> io::Result<Fork> {
    let threads = settled_thread_count()?;
    if threads != 1 {
        return Err(Error::NotSingleThreaded { threads }.into());
    }
    // SAFETY: `thread_count` just told us that this process has exactly one
    // thread, and the caller is bound by the contract of `fork` in this
    // crate: only async-signal-safe work happens in the child until it
    // execs or returns to the parent's discipline.
    unsafe { fork_unchecked() }
}

/// `fork()`, without the single-threaded check.
///
/// # Safety
///
/// The caller must be sure that forking is safe here. In a process with other
/// threads, the child inherits locked mutexes, half-updated allocator state and
/// no other thread to release them: any non-async-signal-safe call in the child
/// (including allocation in Rust's and glibc's standard library) can deadlock,
/// corrupt memory or read a half-written value. The child must therefore limit
/// itself to async-signal-safe calls until it `execve`s or `_exit`s.
///
/// This exists for the things init does before it is sure — tests that fork a
/// helper process, for instance — and is what [`fork`] uses internally once it
/// has checked the thread count.
pub unsafe fn fork_unchecked() -> io::Result<Fork> {
    // SAFETY: the caller accepts the fork contract documented above; `fork`
    // takes no arguments and touches no memory.
    let pid = unsafe { libc::fork() };
    match pid {
        -1 => Err(io::Error::last_os_error()),
        0 => Ok(Fork::Child),
        raw => match Pid::from_raw(raw) {
            Some(pid) => Ok(Fork::Parent(pid)),
            None => Err(impossible("fork", i64::from(raw))),
        },
    }
}

/// Capacity of the buffer `/proc/<pid>/stat` is named in.
const STAT_PATH_CAP: usize = 32;
/// How much of `/proc/<pid>/stat` is read. The four counters sit within the
/// first few hundred bytes: the `comm` name is at most 16 bytes long.
const STAT_CHUNK: usize = 1024;

/// One process's kernel CPU counters, from a single read of `/proc/<pid>/stat`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcCpu {
    /// `utime + stime + cutime + cstime` in nanoseconds: the kernel's CPU total
    /// for the process (ADR-0018 point 7, `R19`'s kernel floor), converted from
    /// clock ticks with `_SC_CLK_TCK`.
    pub cpu_ns: u64,
    /// `starttime`, field 22, in clock ticks since boot. It is fixed for the
    /// life of one process, so two reads of one pid that differ in it were not
    /// the same process: a reaped pid that was handed to a new process.
    pub start_ticks: u64,
}

/// The kernel's CPU counters for process `pid` (see `ProcCpu`).
///
/// `utime` and `stime` count every thread of the process, exited ones
/// included; `cutime` and `cstime` count the children it has already reaped. A
/// live child that nobody has reaped is not in the total, so this is a floor
/// for the process, not for its whole process group.
///
/// It reads into a fixed stack buffer with raw syscalls, the way
/// [`thread_count`] does, so the success path allocates nothing. It fails
/// rather than guesses: a process that is gone, a line that does not parse,
/// and a tick rate the system does not report are all errors, and the caller
/// then has no kernel total and must fail closed. No error names a path.
pub fn process_cpu(pid: u32) -> io::Result<ProcCpu> {
    let mut path = [0_u8; STAT_PATH_CAP];
    let len = {
        let mut cursor = io::Cursor::new(&mut path[..]);
        write!(cursor, "/proc/{pid}/stat\0")
            .map_err(|_| stat_error(pid, "the path does not fit its buffer"))?;
        usize::try_from(cursor.position()).unwrap_or(STAT_PATH_CAP)
    };
    let name = CStr::from_bytes_with_nul(&path[..len])
        .map_err(|_| stat_error(pid, "the path is malformed"))?;
    let mut buffer = [0_u8; STAT_CHUNK];
    let read = read_file(name, &mut buffer)?;
    let (ticks, start_ticks) = cpu_ticks(&buffer[..read])
        .ok_or_else(|| stat_error(pid, "the CPU fields are missing or not numbers"))?;
    let per_second = clock_ticks_per_second()?;
    let total = ticks
        .iter()
        .fold(0_u64, |sum, tick| sum.saturating_add(*tick));
    let nanos = u128::from(total) * 1_000_000_000 / u128::from(per_second);
    Ok(ProcCpu {
        cpu_ns: u64::try_from(nanos).unwrap_or(u64::MAX),
        start_ticks,
    })
}

/// The error a failed [`process_cpu`] reports for `pid`.
fn stat_error(pid: u32, detail: &'static str) -> io::Error {
    Error::ProcCpu { pid, detail }.into()
}

/// Reads up to `buffer.len()` bytes of the file `name`, with raw syscalls.
fn read_file(name: &CStr, buffer: &mut [u8]) -> io::Result<usize> {
    // SAFETY: `name` is NUL-terminated, and the flags take no argument.
    let fd = unsafe { libc::open(name.as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC) };
    if fd == -1 {
        return Err(io::Error::last_os_error());
    }
    let result = read_all(fd, buffer);
    // SAFETY: `fd` was opened above and nothing else in this process owns it.
    unsafe { libc::close(fd) };
    result
}

/// Fills `buffer` from `fd` until it is full or the file ends.
fn read_all(fd: libc::c_int, buffer: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buffer.len() {
        let room = buffer.len() - filled;
        // SAFETY: `buffer[filled..]` is writable for `room` bytes.
        let read = unsafe {
            libc::read(
                fd,
                buffer[filled..].as_mut_ptr().cast::<libc::c_void>(),
                room,
            )
        };
        match read {
            -1 => {
                let err = io::Error::last_os_error();
                if err.raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                return Err(err);
            }
            0 => break,
            read => filled += read as usize,
        }
    }
    Ok(filled)
}

/// The four CPU counters of one `/proc/<pid>/stat` line, in clock ticks
/// (`utime`, `stime`, `cutime` and `cstime`, fields 14 to 17), and its
/// `starttime` (field 22).
fn cpu_ticks(stat: &[u8]) -> Option<([u64; 4], u64)> {
    // The `comm` name may hold spaces and parentheses, so the fields are
    // counted from its closing parenthesis, the last one on the line.
    let end = stat.iter().rposition(|byte| *byte == b')')?;
    let rest = std::str::from_utf8(stat.get(end + 1..)?).ok()?;
    // Fields 3 to 13 come first, eleven of them, so the counters are next.
    let mut fields = rest.split_ascii_whitespace().skip(11);
    let mut ticks = [0_u64; 4];
    for tick in &mut ticks {
        *tick = fields.next()?.parse().ok()?;
    }
    // Fields 18 to 21 sit between the counters and `starttime`: skip four.
    let start = fields.nth(4)?.parse().ok()?;
    Some((ticks, start))
}

/// The kernel's clock tick rate, `sysconf(_SC_CLK_TCK)`.
fn clock_ticks_per_second() -> io::Result<u64> {
    // SAFETY: `sysconf` takes one integer name and touches no memory.
    let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    match u64::try_from(ticks) {
        Ok(per_second) if per_second > 0 => Ok(per_second),
        _ => Err(io::Error::other("the kernel reports no clock tick rate")),
    }
}
