//! The JSON line encoder (ARCHITECTURE.md §8.1: `BLASTIT_LOG_FORMAT=json`), and
//! the decoder that reads a line back into an [`Event`].

mod decode;
mod encode;
mod fit;
mod read;
mod restamp;

pub use decode::decode_json;
pub use restamp::restamp_json_into;

use crate::{Event, MAX_EVENT_BYTES};

use self::encode::encode_into_with;
use self::fit::{cut_longest_string, drop_capability, drop_output_proxy, drop_reload_entry};

/// Encode one event as a single JSON object, without a trailing newline.
///
/// The key order is `ts`, `level`, `event`, `component`, `route` and
/// `request_id`, followed by the fields of the event's kind. Optional fields
/// are omitted when unset, except `route` on a `request`, which is `null` when
/// no route matched.
///
/// The result is never longer than [`MAX_EVENT_BYTES`]. When the event does
/// not fit, the longest strings are cut, largest first, on character
/// boundaries and named in a trailing `"truncated"` array. In practice the
/// fields that grow are the free text ones — `sql`, `path`, `line`, `reason`,
/// `message` and `immortalize_reason` — but every string is covered, so the
/// limit holds whatever the caller passes.
///
/// [`Event::with_truncated`] names fields the *caller* already shortened;
/// those names are reported too, whether or not the event needed cutting here.
pub fn encode_json(event: &Event) -> String {
    let mut out = Vec::with_capacity(256);
    encode_json_into(&mut out, event);
    // SAFETY: the encoder writes only ASCII and the UTF-8 bytes of the strings
    // it is handed, so the buffer is always valid UTF-8.
    unsafe { String::from_utf8_unchecked(out) }
}

/// Encode one event as a single JSON object, appended to `out`, without a
/// trailing newline.
///
/// [`encode_json`] is this with a fresh buffer. This form exists for the event
/// sink, which emits one event per request: it clears and reuses a single
/// buffer, so a request costs no allocation for its line. Only the encoded
/// object is appended — whatever `out` already holds is left in front of it —
/// and the bytes are exactly what [`encode_json`] returns for the same event.
pub fn encode_json_into(out: &mut Vec<u8>, event: &Event) {
    let declared = event.truncated_fields();
    let start = out.len();
    encode_into_with(out, event, declared);
    if out.len() - start <= MAX_EVENT_BYTES {
        return;
    }

    // Work on a copy: the caller keeps the complete event.
    let mut truncated: Vec<&'static str> = declared.to_vec();
    let mut event = event.clone();

    // The `dev.reload` arrays grow with the app, and an entry is either whole or
    // gone: drop them from the tail first, so no path or route name is ever
    // half-written (§4.9, §4.10).
    loop {
        out.truncate(start);
        encode_into_with(out, &event, &truncated);
        if out.len() - start <= MAX_EVENT_BYTES {
            break;
        }
        if !drop_reload_entry(&mut event, &mut truncated) {
            break;
        }
    }

    // Cut the long string fields, largest first, until the line fits. Every
    // cut removes at least as many encoded bytes as raw bytes, so this
    // terminates; `false` means every string is already empty.
    loop {
        out.truncate(start);
        encode_into_with(out, &event, &truncated);
        if out.len() - start <= MAX_EVENT_BYTES {
            return;
        }
        let excess = out.len() - start - MAX_EVENT_BYTES;
        if !cut_longest_string(&mut event, excess, &mut truncated) {
            break;
        }
    }

    // The lifecycle `outputs` map is the only structured field that can grow
    // without bound, so if nothing is left to cut, whole proxies are dropped
    // and `outputs` joins `truncated`. The `capabilities` list is bounded in
    // practice (a dozen names the kernel defines), and is dropped the same way
    // so that no caller can break the line limit with it either.
    loop {
        out.truncate(start);
        encode_into_with(out, &event, &truncated);
        if out.len() - start <= MAX_EVENT_BYTES {
            break;
        }
        if !drop_output_proxy(&mut event, &mut truncated)
            && !drop_capability(&mut event, &mut truncated)
        {
            break;
        }
    }

    out.truncate(start);
    encode_into_with(out, &event, &truncated);
}

/// Encode without the encoder's own truncation, but with the fields the caller
/// already declared as shortened. Only used to measure how much room is left.
pub(crate) fn encoded_len(event: &Event) -> usize {
    let mut out = Vec::with_capacity(256);
    encode_into_with(&mut out, event, event.truncated_fields());
    out.len()
}
