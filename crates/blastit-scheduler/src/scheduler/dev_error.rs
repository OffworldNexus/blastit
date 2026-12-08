//! A save that does not load, as the scheduler serves it (#643).
//!
//! While `dev_error` is set, a request for a view is answered `500` at once, with the
//! sentence the refused save names. No view is asked and none is spawned for it. The
//! static mounts, the health path and requests a view already holds are untouched.
//! Answering at once is the rule: nothing here waits on a timer, a probe or a hold.

use super::*;

/// The most of a detail the page shows, in bytes: one sentence, not a log.
const DETAIL_CAP: usize = 1024;

/// What a cut detail ends with.
const ELLIPSIS: &str = "…";

/// The line every error page ends with: what the developer does next.
const SAVE_A_FIX: &str = "save a fix to serve the app again";

/// The plain body of a `500` that carries no detail.
const PLAIN_500: &str = "internal server error\n";

impl Scheduler {
    /// `DEV_ERROR`: the save did not load. Every request for a view that is still queued is
    /// answered now, so none waits for a view that is about to be asked for it.
    pub(super) fn dev_error_set(&mut self, detail: &str) -> Result<(), SchedulerError> {
        self.dev_error = Some(sanitize(detail));
        let queued: Vec<u32> = self
            .queue
            .ids()
            .into_iter()
            .filter(|stream_id| self.view_bound(*stream_id))
            .collect();
        for stream_id in queued {
            self.answer_dev_error(stream_id)?;
        }
        Ok(())
    }

    /// Whether `stream_id` is a request for a view: routed, and not one a mount still answers.
    fn view_bound(&self, stream_id: u32) -> bool {
        self.requests
            .get(&stream_id)
            .is_some_and(|request| request.route.is_some())
            && !self.static_pending(stream_id)
    }

    /// Answers one request for a view `500` with the page (`Accept` decides HTML or text, a
    /// `HEAD` gets the headers only), and finishes it the way a refusal is finished.
    pub(super) fn answer_dev_error(&mut self, stream_id: u32) -> Result<(), SchedulerError> {
        let detail = self.dev_error.clone().unwrap_or_default();
        let (head_only, accept_html) = self
            .requests
            .get(&stream_id)
            .and_then(|request| request.raw.as_ref())
            .and_then(|raw| ReqHeadView::parse_prefix(&raw.payload).ok())
            .map_or((false, false), |(head, _)| {
                (head.method() == b"HEAD", accepts_html(&head))
            });
        let (content_type, body) = page(&detail, accept_html);
        // A `HEAD` is framed exactly as its `GET` would be, with no body bytes on the wire.
        let length = body.len();
        let head = RespHead {
            status: 500,
            reason: b"Internal Server Error".to_vec(),
            headers: vec![
                (b"Content-Type".to_vec(), content_type.as_bytes().to_vec()),
                (b"Content-Length".to_vec(), length.to_string().into_bytes()),
                (b"Cache-Control".to_vec(), b"no-store".to_vec()),
            ],
        };
        self.http_push(stream_id, Frame::RespHead(head))?;
        if !head_only {
            self.http_push(stream_id, Frame::RespBody(body.into_bytes()))?;
        }
        self.http_push(stream_id, Frame::RespEnd)?;
        if let Some(request) = self.requests.get_mut(&stream_id) {
            request.head_sent = true;
            request.status = 500;
            request.bytes_out = if head_only { 0 } else { length as u64 };
            // No existing outcome names a refusal the scheduler writes itself at `500`:
            // `ok` is the answer the scheduler completed, and `status` carries the 500.
            request.outcome = Outcome::Ok;
            request.complete = true;
        }
        self.mark_finished(stream_id);
        self.charge(stream_id);
        self.emit_request(stream_id);
        self.release(stream_id);
        Ok(())
    }
}

/// Whether the request's `Accept` names `text/html`. Only then is the page HTML, so a client
/// that sends `*/*` (curl, a script) reads plain text.
fn accepts_html(head: &ReqHeadView<'_>) -> bool {
    head.headers().any(|(name, value)| {
        name.eq_ignore_ascii_case(b"accept")
            && value
                .windows(9)
                .any(|w| w.eq_ignore_ascii_case(b"text/html"))
    })
}

/// The `Content-Type` and body of the `500` for `detail`. An empty detail is the plain answer
/// (no detail at all); otherwise the sentence, escaped for HTML when the request asked for it.
fn page(detail: &str, html: bool) -> (&'static str, String) {
    if detail.is_empty() {
        return ("text/plain; charset=utf-8", PLAIN_500.to_owned());
    }
    if html {
        return (
            "text/html; charset=utf-8",
            format!(
                "<!doctype html>\n<meta charset=\"utf-8\">\n<title>blastit dev: the save did not load</title>\n\
                 <h1>The save did not load</h1>\n<pre>{}</pre>\n<p>{SAVE_A_FIX}</p>\n",
                escape_html(detail)
            ),
        );
    }
    (
        "text/plain; charset=utf-8",
        format!("{detail}\n{SAVE_A_FIX}\n"),
    )
}

/// The detail a `DEV_ERROR` carries, as the page shows it: every control character is a space,
/// runs of whitespace collapse to one, so a sentence is one line. Past [`DETAIL_CAP`] bytes it is
/// cut on a character boundary, the room for [`ELLIPSIS`] kept inside the cap.
fn sanitize(detail: &str) -> String {
    let spaced: String = detail
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let line = spaced.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.len() <= DETAIL_CAP {
        return line;
    }
    let mut end = DETAIL_CAP - ELLIPSIS.len();
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{ELLIPSIS}", &line[..end])
}

/// `text` with the characters that open markup or an attribute replaced by entities.
fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}
