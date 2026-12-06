//! The notice wait: blocks until a descriptor has input, with `poll(2)`.
//!
//! A Node view's report end is a `SOCK_DGRAM` socket, which Node's `net` cannot adopt
//! from a descriptor, so the bootstrap cannot watch it from the event loop. This module
//! is the one place the shim reads a descriptor's readiness; it reads and writes nothing
//! on it. The bootstrap reads the datagrams itself, with `readSync`, after a wake.

use std::os::raw::{c_int, c_short, c_ulong};

/// `struct pollfd` from `<poll.h>`: the same layout on every Linux libc the shim builds
/// for (glibc and musl).
#[repr(C)]
struct PollFd {
    fd: c_int,
    events: c_short,
    revents: c_short,
}

/// `POLLIN`: data to read. `POLLERR`, `POLLHUP` and `POLLNVAL` are reported in
/// `revents` whether asked for or not, and mean the descriptor cannot be read any more.
const POLLIN: c_short = 0x001;

unsafe extern "C" {
    fn poll(fds: *mut PollFd, nfds: c_ulong, timeout: c_int) -> c_int;
}

/// Blocks until `fd` has input to read, then returns `true`.
///
/// Returns `false` when the descriptor cannot be waited on: it is negative (`poll`
/// ignores a negative descriptor and would block for ever), it hung up with nothing
/// queued, it is not open, or `poll` itself failed. A caller that gets `false` must not
/// wait again on the same descriptor.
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

    #[test]
    fn a_negative_descriptor_is_refused_without_blocking() {
        assert!(!wait_readable(-1));
    }
}
