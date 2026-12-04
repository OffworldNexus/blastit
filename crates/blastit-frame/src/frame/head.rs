use crate::error::FrameError;

use super::codes::Scheme;

/// What one request cost the view process that answered it (ARCHITECTURE.md
/// §2.4, D5).
///
/// The view is the only place that can measure this: the scheduler sees when a
/// request was dispatched and when it ended, but not how much of that time the
/// worker spent on it. Both numbers cover the same span — one call of the WSGI
/// callable through `serve_request`, its iterable's `close()` included — and are
/// **untrusted**: a view process is sandboxed and may be compromised. The
/// scheduler never debits `wall_ns`: it charges the CPU in `cpu_ns`, capped at
/// the wall time it observed itself, less what the view's `COST` frames already
/// debited.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, PartialOrd, Ord, Hash)]
pub struct RequestCost {
    /// Wall time of the request in the view process, in nanoseconds.
    pub wall_ns: u64,
    /// The CPU the view runtime measured over the same span, in nanoseconds, or
    /// `None` when it had no clock to read. The Python view reads
    /// `CLOCK_THREAD_CPUTIME_ID`. The PHP view's total is the shim's
    /// `CLOCK_PROCESS_CPUTIME_ID` delta, which equals the thread's for its
    /// single-threaded worker, so this is not thread CPU for every runtime. The
    /// scheduler does not assume which clock a runtime used.
    ///
    /// Absent is not the same as zero: a measurement of zero is a claim about
    /// the request, and an interpreter without `time.thread_time_ns` makes no
    /// claim at all.
    pub cpu_ns: Option<u64>,
}

impl RequestCost {
    /// A cost measured as `wall_ns` of wall time and `cpu_ns` of thread CPU
    /// time (`None` when the view could not measure it).
    pub const fn new(wall_ns: u64, cpu_ns: Option<u64>) -> Self {
        Self { wall_ns, cpu_ns }
    }
}

/// The head of a request, rebuilt into a WSGI `environ` by the view.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct ReqHead {
    /// Request method, verbatim and case-preserved.
    pub method: Vec<u8>,
    /// Request target (origin form, e.g. `/x?y=1`), verbatim.
    pub target: Vec<u8>,
    /// Headers in the order they arrived, names and values as received.
    pub headers: Vec<(Vec<u8>, Vec<u8>)>,
    /// Client address as the front end resolved it (ARCHITECTURE.md §2.4): the
    /// peer, or the address a trusted `BLASTIT_CLIENT_IP_HEADER` chain names.
    pub remote_addr: String,
    /// Scheme, from the load balancer's `X-Forwarded-Proto`.
    pub scheme: Scheme,
    /// Host name.
    pub server_name: String,
    /// Host port.
    pub server_port: u16,
    /// The address of the socket the request actually arrived on, `ip:port`,
    /// exactly as [`std::net::TcpStream::peer_addr`] reported it.
    ///
    /// This is never a header's value, so it cannot be forged by a client, and
    /// it is what the trust decision for `remote_addr` and for the fair
    /// scheduler's flows is made on (ARCHITECTURE.md §2.4). Empty when the peer
    /// address could not be read at all.
    pub peer_addr: String,
}

/// The body credit each stream starts with, in each direction (see `WINDOW`).
pub const INITIAL_WINDOW: u32 = 1024 * 1024;

/// Lowest response status this crate accepts; below it, a "status" is not a
/// response status at all (interim `1xx` answers are perfectly valid).
pub const MIN_STATUS: u16 = 100;

/// Highest response status this crate accepts.
///
/// HTTP's own registry stops at `511`, but nothing stops an application from
/// having its own code in the `5xx` block, so the ceiling is the last
/// three-digit status.
pub const MAX_STATUS: u16 = 999;

/// The head of a response, sent by the view before any body frame.
#[derive(Clone, PartialEq, Eq)]
pub struct RespHead {
    /// HTTP status code, in `100..=999`.
    pub status: u16,
    /// Reason phrase; may be empty, in which case the front end picks one.
    pub reason: Vec<u8>,
    /// Response headers, in the order the app produced them.
    pub headers: Vec<(Vec<u8>, Vec<u8>)>,
}

impl Default for RespHead {
    /// A `200` head with no reason and no headers.
    ///
    /// Deliberately not derived: a default `0` status could never be encoded or
    /// decoded, so [`RespHead::default`] produces a valid one.
    fn default() -> Self {
        Self {
            status: 200,
            reason: Vec::new(),
            headers: Vec::new(),
        }
    }
}

impl RespHead {
    /// Reject a status outside the range a response may carry.
    ///
    /// # Errors
    ///
    /// [`FrameError::BadStatus`] for anything outside `100..=999`.
    pub const fn validated(&self) -> Result<(), FrameError> {
        if self.status < MIN_STATUS || self.status > MAX_STATUS {
            return Err(FrameError::BadStatus {
                status: self.status,
            });
        }
        Ok(())
    }
}
