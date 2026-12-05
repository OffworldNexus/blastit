//! Close frames: the status code and the reason (RFC 6455 §5.5.1, §7.4).

use crate::cause::{Cause, Error};
use crate::event::Event;

/// The longest reason a close may carry, in bytes.
///
/// A control frame's payload is at most 125 bytes (RFC 6455 §5.5), and the close
/// code takes two of them.
pub const WS_CLOSE_REASON_MAX: usize = 123;

/// Whether a close frame may carry `code` (RFC 6455 §7.4).
///
/// `1000` to `1003`, `1007` to `1014` (the registered service codes; the scheduler
/// sends `1013`) and the registered and private `3000` to `4999` are carried. `1004`,
/// `1005`, `1006` and `1015` are never sent, and `0` to `999`, `1016` to `2999` and
/// `5000` upward are not defined.
#[must_use]
pub const fn is_valid_close_code(code: u16) -> bool {
    matches!(code, 1000..=1003 | 1007..=1014 | 3000..=4999)
}

/// A close frame's payload: none, or a status code and a UTF-8 reason.
pub(crate) fn close_event(payload: &[u8]) -> Result<Event, Error> {
    match payload {
        [] => Ok(Event::Close {
            code: None,
            reason: String::new(),
        }),
        [_] => Err(Error::Refused(Cause::CloseOneByte)),
        [hi, lo, reason @ ..] => {
            let code = u16::from_be_bytes([*hi, *lo]);
            if !is_valid_close_code(code) {
                return Err(Error::Refused(Cause::CloseCode));
            }
            let reason = String::from_utf8(reason.to_vec())
                .map_err(|_| Error::Refused(Cause::InvalidUtf8Reason))?;
            Ok(Event::Close {
                code: Some(code),
                reason,
            })
        }
    }
}
