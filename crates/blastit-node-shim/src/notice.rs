//! The notice wait: blocks until a descriptor has input, with `poll(2)`.
//!
//! A Node view's report end is a `SOCK_DGRAM` socket, which Node's `net` cannot adopt
//! from a descriptor, so the bootstrap cannot watch it from the event loop. This module
//! is the one place the shim reads a descriptor's readiness; it reads and writes nothing
//! on it. The bootstrap reads the datagrams itself, with `readSync`, after a wake.
//!
//! A peer close is not reported. A datagram socket whose peer closed with nothing queued
//! gives the wait neither input nor a hang-up, so the wait sleeps on until the view exits
//! through its `view.chan`. The `false` result means the descriptor cannot be waited on:
//! `POLLERR` or `POLLNVAL`, a hang-up with no input (`poll` reports that on every call,
//! so a wait armed again would return at once for ever), a negative descriptor, or a
//! `poll` that failed.

#[cfg(feature = "node")]
use std::os::fd::{AsRawFd, BorrowedFd};
use std::os::raw::{c_int, c_short, c_ulong};

#[cfg(feature = "node")]
use napi::Env;
#[cfg(feature = "node")]
use napi::bindgen_prelude::Function;
#[cfg(feature = "node")]
use napi::threadsafe_function::ThreadsafeFunctionCallMode;
#[cfg(feature = "node")]
use napi_derive::napi;

/// `struct pollfd` from `<poll.h>`: the same layout on every Linux libc the shim builds
/// for (glibc and musl).
#[repr(C)]
struct PollFd {
    fd: c_int,
    events: c_short,
    revents: c_short,
}

/// `POLLIN`: data to read.
const POLLIN: c_short = 0x001;

unsafe extern "C" {
    fn poll(fds: *mut PollFd, nfds: c_ulong, timeout: c_int) -> c_int;
}

/// Blocks until `fd` has input to read, then returns `true`.
///
/// Returns `false` when the descriptor cannot be waited on any more: it is negative
/// (`poll` ignores a negative descriptor and would block for ever), it reports `POLLERR`,
/// `POLLNVAL` or a hang-up with no input, or `poll` itself failed. A caller that gets
/// `false` must not wait again on the same descriptor.
pub fn wait_readable(fd: c_int) -> bool {
    if fd < 0 {
        return false;
    }
    let mut watch = PollFd {
        fd,
        events: POLLIN,
        revents: 0,
    };
    loop {
        // SAFETY: `watch` is one initialised `pollfd` that lives across the call, and
        // `nfds` is 1, so the kernel reads and writes exactly that element. The timeout
        // of `-1` blocks until an event or a signal; a signal is retried below.
        let ready = unsafe { poll(&raw mut watch, 1, -1) };
        if ready >= 0 {
            break;
        }
        if std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
            return false;
        }
    }
    watch.revents & POLLIN != 0
}

/// Calls `on_ready(readable)` once, when `fd` has input to read, and then stops.
///
/// The wait runs on a thread the shim starts, so the event loop is never blocked. The
/// callback gets `1` when the descriptor is readable, and `0` when it cannot be waited
/// on any more (see [`wait_readable`]). A peer close is not one of those: the callback
/// is not called for it, and the view leaves through its channel instead.
///
/// Each call arms one wait: a caller that wants the next wake calls again from the
/// callback. The wait holds a duplicate of `fd`, taken here on the event loop, so a
/// later close of `fd` on the JS side can never make the wait poll a reused descriptor.
/// The thread holds no reference on the event loop, so a view waiting here still exits
/// when its channel closes.
///
/// # Errors
///
/// A negative descriptor, a descriptor that cannot be duplicated, or a thread that
/// cannot be started.
#[cfg(feature = "node")]
#[napi]
pub fn watch_readable(env: Env, fd: i32, on_ready: Function<'_, u32, ()>) -> napi::Result<()> {
    if fd < 0 {
        return Err(napi::Error::from_reason("a descriptor is never negative"));
    }
    // SAFETY: the bootstrap passes the report end it holds open for the view's whole
    // life, and the borrow lasts only for this call, on the thread that made it.
    let owned = unsafe { BorrowedFd::borrow_raw(fd) }
        .try_clone_to_owned()
        .map_err(|err| napi::Error::from_reason(err.to_string()))?;
    // A bare `u32`, not a one-element tuple or a `bool`: napi-rs hands a tuple to JS as
    // an array and a `bool` as a boxed value, and the bootstrap compares the number
    // strictly to `1`.
    let mut ready = on_ready
        .build_threadsafe_function::<u32>()
        .build_callback(|ctx| Ok(ctx.value))?;
    // The wait holds no reference on the event loop: the view's own channel keeps the
    // loop alive, and the bootstrap exits on that channel's end.
    #[allow(deprecated)]
    ready.unref(&env)?;
    std::thread::Builder::new()
        .name("blastit-notice".to_owned())
        .spawn(move || {
            let readable = u32::from(wait_readable(owned.as_raw_fd()));
            let _ = ready.call(readable, ThreadsafeFunctionCallMode::NonBlocking);
        })
        .map_err(|err| napi::Error::from_reason(err.to_string()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::os::fd::AsRawFd;
    use std::os::unix::net::UnixDatagram;

    use super::wait_readable;

    #[test]
    fn a_queued_datagram_makes_the_descriptor_readable() -> std::io::Result<()> {
        let (sender, receiver) = UnixDatagram::pair()?;
        sender.send(b"notice")?;
        assert!(wait_readable(receiver.as_raw_fd()));
        Ok(())
    }
}
