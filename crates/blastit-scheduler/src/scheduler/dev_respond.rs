//! Dev prototype (#614): the scheduler's side of the dev error page.
//!
//! Every method here is reached only on a dev boot (`!SchedulerConfig::production`);
//! a production boot never calls them, so its answers stay byte-identical.

use std::time::SystemTime;

use super::dev_page::{self, Cause, Deferred, Held, PageFacts, PageSeed, MAX_HELD_BYTES};
use super::*;

impl Scheduler {
    /// Answers a `502` or `504` the scheduler owns: the dev page on a dev boot,
    /// the canned body otherwise.
    pub(super) fn respond_5xx(
        &mut self,
        stream_id: u32,
        status: u16,
        reason: &str,
        body: &str,
        retry_after: Option<u64>,
        cause: Cause,
    ) -> Result<(), SchedulerError> {
        if self.cfg.production || !matches!(status, 502 | 504) {
            return self.respond(stream_id, status, reason, body, retry_after);
        }
        let seed = self.dev_seed(stream_id, status, reason, cause);
        self.defer_page(stream_id, seed);
        Ok(())
    }

    /// What the page for a request needs, copied now.
    fn dev_seed(&self, stream_id: u32, status: u16, reason: &str, cause: Cause) -> PageSeed {
        let request = self.requests.get(&stream_id);
        let pid = request.and_then(|request| request.view.map(|(key, _)| key.pid));
        PageSeed {
            status,
            reason: reason.to_string(),
            method: request.map_or_else(String::new, |request| {
                String::from_utf8_lossy(&request.head.method).into_owned()
            }),
            target: request.map_or_else(String::new, |request| {
                String::from_utf8_lossy(&request.head.target).into_owned()
            }),
            route: request
                .and_then(|request| request.route)
                .and_then(|index| self.routes.get(index))
                .map_or_else(|| "(no route)".to_string(), |route| route.name.clone()),
            pid,
            since: request.map_or_else(Instant::now, |request| {
                request.dispatched_at.unwrap_or(request.arrived)
            }),
            cause,
        }
    }

    /// Marks the request answered and queues its page: the bytes go out at the
    /// flush, once the grace for the app's last lines is over.
    fn defer_page(&mut self, stream_id: u32, seed: PageSeed) {
        if let Some(request) = self.requests.get_mut(&stream_id) {
            request.head_sent = true;
            request.status = seed.status;
        }
        self.dev.defer(stream_id, seed);
        self.mark_finished(stream_id);
    }

    /// Writes every page whose grace is over (called from the timer path).
    pub(super) fn flush_dev_pages(&mut self) -> Result<(), SchedulerError> {
        if self.cfg.production {
            return Ok(());
        }
        for Deferred {
            stream_id, seed, ..
        } in self.dev.take_due(Instant::now())
        {
            let html = self.render_seed(&seed);
            self.write_html(stream_id, seed.status, &seed.reason, &html)?;
        }
        Ok(())
    }

    /// The page for a seed, with the app output and exit known by now.
    fn render_seed(&self, seed: &PageSeed) -> String {
        let facts = PageFacts {
            status: seed.status,
            reason: &seed.reason,
            method: &seed.method,
            target: &seed.target,
            route: &seed.route,
            pid: seed.pid,
            exit: seed.pid.and_then(|pid| self.dev.exit_of(pid)),
            cause: seed.cause,
            lines: seed
                .pid
                .map_or_else(Vec::new, |pid| self.dev.window(pid, seed.since)),
            when: SystemTime::now(),
        };
        dev_page::render(&facts)
    }

    /// Writes an HTML body the scheduler built itself, as the whole answer.
    fn write_html(
        &mut self,
        stream_id: u32,
        status: u16,
        reason: &str,
        body: &str,
    ) -> Result<(), SchedulerError> {
        let head = RespHead {
            status,
            reason: reason.as_bytes().to_vec(),
            headers: vec![
                (
                    b"Content-Type".to_vec(),
                    b"text/html; charset=utf-8".to_vec(),
                ),
                (
                    b"Content-Length".to_vec(),
                    body.len().to_string().into_bytes(),
                ),
                (b"Cache-Control".to_vec(), b"no-store".to_vec()),
            ],
        };
        self.http_push(stream_id, Frame::RespHead(head))?;
        self.http_push(stream_id, Frame::RespBody(body.as_bytes().to_vec()))?;
        self.http_push(stream_id, Frame::RespEnd)
    }

    /// Whether a view's `5xx` head is being held for this request.
    pub(super) fn has_held(&self, stream_id: u32) -> bool {
        self.requests
            .get(&stream_id)
            .is_some_and(|request| request.held.is_some())
    }

    /// Forgets a held `5xx`, so the answer that replaces it starts clean.
    pub(super) fn drop_held(&mut self, stream_id: u32) {
        if let Some(request) = self.requests.get_mut(&stream_id) {
            request.held = None;
        }
    }

    /// Holds a view's `5xx` head (dev only): nothing is sent until its end.
    pub(super) fn hold_head(&mut self, stream_id: u32, head: RespHead) {
        if let Some(request) = self.requests.get_mut(&stream_id) {
            request.status = head.status;
            request.view_answered = true;
            request.held = Some(Held {
                head,
                body: Vec::new(),
            });
        }
    }

    /// Keeps one body piece of a held response. Past [`MAX_HELD_BYTES`] the
    /// held answer is spilled unreplaced, and the rest streams as usual.
    pub(super) fn hold_body(
        &mut self,
        stream_id: u32,
        body: Vec<u8>,
    ) -> Result<(), SchedulerError> {
        let spill = {
            let Some(request) = self.requests.get_mut(&stream_id) else {
                return Ok(());
            };
            let Some(held) = request.held.as_mut() else {
                return Ok(());
            };
            if held.body.len() + body.len() <= MAX_HELD_BYTES {
                held.body.extend_from_slice(&body);
                return Ok(());
            }
            request.held.take().map(|mut held| {
                held.body.extend_from_slice(&body);
                held
            })
        };
        let Some(Held { head, body }) = spill else {
            return Ok(());
        };
        eprintln!(
            "blastit dev: a {} body over {MAX_HELD_BYTES} bytes streamed unreplaced",
            head.status
        );
        if let Some(request) = self.requests.get_mut(&stream_id) {
            request.head_sent = true;
        }
        self.http_push(stream_id, Frame::RespHead(head))?;
        self.http_push(stream_id, Frame::RespBody(body))
    }

    /// Completes a held response at the view's end, or at its `DONE`: the dev
    /// page replaces a generic body, and anything else goes out as the view sent it.
    pub(super) fn finish_held(&mut self, stream_id: u32) -> Result<(), SchedulerError> {
        let held = self
            .requests
            .get_mut(&stream_id)
            .and_then(|request| request.held.take());
        let Some(Held { head, body }) = held else {
            return Ok(());
        };
        if dev_page::replaceable(&body) {
            let reason = String::from_utf8_lossy(&head.reason).into_owned();
            let seed = self.dev_seed(stream_id, head.status, &reason, Cause::ViewAnswered);
            self.defer_page(stream_id, seed);
        } else {
            self.http_push(stream_id, Frame::RespHead(head))?;
            if !body.is_empty() {
                self.http_push(stream_id, Frame::RespBody(body))?;
            }
            self.http_push(stream_id, Frame::RespEnd)?;
            if let Some(request) = self.requests.get_mut(&stream_id) {
                request.head_sent = true;
            }
            self.mark_finished(stream_id);
        }
        if let Some(request) = self.requests.get_mut(&stream_id) {
            request.complete = true;
        }
        Ok(())
    }

    /// Says, once per request, that a response already started and cannot be replaced.
    pub(super) fn note_started_unreplaceable(&self, stream_id: u32) {
        if !self.cfg.production {
            eprintln!(
                "blastit dev: request {stream_id}: the response had already started; the dev page cannot replace it"
            );
        }
    }

    /// Records one line a view printed (`Ctl::Output`, dev boots only).
    pub(super) fn note_dev_line(&mut self, pid: u32, stream: u32, line: String) {
        if !self.cfg.production {
            self.dev.push_line(pid, stream, line);
        }
    }

    /// Records how a view exited (`Ctl::Exited`, dev boots only).
    pub(super) fn note_dev_exit(&mut self, pid: u32, status: blastit_frame::ExitStatus) {
        if !self.cfg.production {
            self.dev.note_exit(pid, status);
        }
    }
}
