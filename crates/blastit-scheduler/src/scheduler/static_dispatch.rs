//! Admission of a static mount's request (§9.2 steps 1–4): the verdict that
//! runs once the request holds its static slot, and the forward to a view.

use super::response::retry_after_seconds;
use super::*;

impl Scheduler {
    /// Admits one request to a mount (§9.2 steps 1–4).
    ///
    /// This is the one function that takes a static admission slot: it sets
    /// `slots`, `view = None`, `dispatched_at` and `deadline` exactly as
    /// [`Scheduler::dispatch`] does — or `next_deadline` and `expire_requests`
    /// would never fire for it — and then resolves the mount's root to produce
    /// the one verdict §9.2 settles:
    ///
    /// 1. a file answers, through the method/body gate (`405`/`413`);
    /// 2. `Missing` falls through to the view a route matched, if any;
    /// 3. with no view left to try, the mount's declared `fallback` answers a
    ///    `GET`/`HEAD` that declares no body;
    /// 4. `Hidden`/`Refused`/a missing `fallback` is final, and a miss with no
    ///    view and no fallback is a `404` (or the `--learn` fallback).
    pub(super) fn dispatch_static(&mut self, stream_id: u32) -> Result<(), SchedulerError> {
        let Some(request) = self.requests.get_mut(&stream_id) else {
            return Ok(());
        };
        let Some(mount) = request.static_mount else {
            return Ok(());
        };
        let Some(parts) = request.static_parts.take() else {
            return Ok(());
        };
        let method = request.head.method.clone();
        let has_body = request.static_has_body;
        let if_none_match = request.static_if_none_match.take();
        debug_assert!(
            !request.slots,
            "a static request takes exactly one admission slot"
        );
        let now = Instant::now();
        request.queued_since = None;
        request.dispatched_at = Some(now);
        request.deadline = Some(now + self.cfg.request_timeout);
        request.view = None;
        request.static_pending = false;
        request.slots = true;
        self.queue.remove(stream_id);
        self.slots += 1;

        let Some(root) = self.mount_roots.get(mount).cloned() else {
            // A mount with no opened root is a boot-order bug; fail closed
            // rather than answer a file this role never proved it can read.
            return self.refuse_static(stream_id, 404, None);
        };
        let borrowed: Vec<&str> = parts.iter().map(String::as_str).collect();
        // §9.2 step 1 only: `resolve_file` never answers the declared
        // `fallback`, because that is step 3's and would shadow every view.
        let outcome = root.resolve_file(&borrowed);
        match outcome {
            // Step 2: nothing at the path, so the view table is consulted
            // first. A routed request forwards; one no view matched has to
            // answer from the mount itself.
            StaticOutcome::Missing => self.mount_missed(stream_id, mount, &method, has_body),
            // Step 1 and the final refusals: the file/refusal gate.
            other => match decide(other, &method, has_body, false) {
                Rewrite::Serve(file) => self.serve_static(
                    stream_id,
                    root.as_ref(),
                    file,
                    &method,
                    if_none_match.as_deref(),
                ),
                Rewrite::Reject { status, allow } => self.refuse_static(stream_id, status, allow),
                // `Missing` is handled above, so a `Forward` here would mean
                // `decide` served a shape it was not given.
                Rewrite::Forward => {
                    debug_assert!(false, "a non-miss static outcome must not forward");
                    self.refuse_static(stream_id, 404, None)
                }
            },
        }
    }

    /// §9.2 steps 2–4 for a mount that answered no file.
    ///
    /// A request whose path a view also matched forwards to it — the view queue
    /// owns the answer from here, exactly as before. A request no view matched
    /// asks the mount's declared `fallback`, on `GET`/`HEAD` only, and is a
    /// `404` otherwise (or the `--learn` fallback, which is the app).
    pub(super) fn mount_missed(
        &mut self,
        stream_id: u32,
        mount: usize,
        method: &[u8],
        has_body: bool,
    ) -> Result<(), SchedulerError> {
        if self
            .requests
            .get(&stream_id)
            .is_some_and(|request| request.route.is_some())
        {
            return self.forward_static(stream_id);
        }
        // Step 4's `405` is a view rule (§9.2); a method other than `GET`/`HEAD`
        // never reaches the fallback and is a `404` here.
        if method != b"GET" && method != b"HEAD" {
            return self.mount_learn_or_404(stream_id);
        }
        // A `GET`/`HEAD` that declares a body is a `413`, the same rule a file
        // answer uses.
        if has_body {
            return self.refuse_static(stream_id, 413, None);
        }
        let has_fallback = self
            .cfg
            .mounts
            .get(mount)
            .is_some_and(|mount| mount.policy.fallback.is_some());
        let Some(root) = self.mount_roots.get(mount).cloned() else {
            return self.refuse_static(stream_id, 404, None);
        };
        if !has_fallback {
            return self.mount_learn_or_404(stream_id);
        }
        match root.resolve_fallback() {
            StaticOutcome::File(file) => {
                self.serve_static(stream_id, root.as_ref(), file, method, None)
            }
            // A fallback that is missing, a dotfile, a symlink or a PHP source
            // is `404` final.
            _ => self.refuse_static(stream_id, 404, None),
        }
    }

    /// §9.2 step 4's final miss: the `--learn` fallback in learn mode, else a
    /// `404`.
    ///
    /// The static slot is released first: a learn request is served by the
    /// app's ordinary view path, which takes its own slot.
    pub(super) fn mount_learn_or_404(&mut self, stream_id: u32) -> Result<(), SchedulerError> {
        if !self.cfg.learn_mode {
            return self.refuse_static(stream_id, 404, None);
        }
        self.release_static_slot(stream_id);
        self.queue.remove(stream_id);
        if let Some(request) = self.requests.get_mut(&stream_id) {
            request.static_pending = false;
            request.dispatched_at = None;
            request.deadline = None;
            request.queued_since = Some(Instant::now());
        }
        self.learn_fallback_queue.push_back(stream_id);
        self.pump_learn_fallback()
    }

    /// Hands the slot back and re-enters the ordinary path (design §4.6).
    ///
    /// A `Forward` is the only verdict that reaches the app, and it must release
    /// its static slot first: the view path takes its own, from its own queue
    /// dispatch. That is the only way a front controller's *first* request can
    /// spawn its view — a slot-holder that never entered the queue could not.
    ///
    /// A miss does **not** hand the head to a view just because the mount could
    /// not answer it: `R12` is the route's rule, and it is decided here exactly
    /// as in [`Scheduler::begin_raw`]. Only a `raw` route (`StreamPassthrough`)
    /// is admitted at its head; a `Buffer` body is collected and transcoded, and
    /// an `AllowEmptyOnly` one is proved empty by its `REQ_END` and nothing
    /// else. Without that, a front controller's view would get `REQ_HEAD` for a
    /// request whose first body byte is a `413` — the very race that the
    /// head-time refusal in `plan_request_body` (`mounts.rs`) exists to close,
    /// on the one path a mount fronts.
    pub(super) fn forward_static(&mut self, stream_id: u32) -> Result<(), SchedulerError> {
        self.release_static_slot(stream_id);
        let (error, waiting, buffered) = match self.requests.get_mut(&stream_id) {
            Some(request) => {
                request.static_pending = false;
                // The view queue measures its own timeout from its own
                // dispatch, so this request carries neither of these any more.
                request.dispatched_at = None;
                request.deadline = None;
                (
                    request.body_plan_error.take(),
                    // Only a body that has not ended is waited for: a `REQ_END`
                    // that landed while the request was queued has already
                    // proved the body complete (and, for `Buffer`, transcoded
                    // it), so there is nothing left to wait for and the request
                    // must fall through to `admit_ready` — otherwise nothing
                    // would ever re-drive it and the queue timeout would answer
                    // a request that was ready.
                    !request.end_seen && !matches!(request.body_plan, BodyPlan::StreamPassthrough),
                    matches!(request.body_plan, BodyPlan::Buffer { .. }),
                )
            }
            None => return Ok(()),
        };
        self.queue.remove(stream_id);
        if let Some(status) = error {
            // The stored codec error is the app path's own answer, exactly as
            // before this route gained a policy (design §4.4).
            return self.refuse_body(stream_id, status);
        }
        if waiting {
            // `expire_queue` bounds a client that never ends the body, and the
            // static slot was handed back above. The count of waiting bodies a
            // route may hold is the app path's own bound, so a static front
            // controller cannot admit more of them than any other route: that
            // path ([`Scheduler::begin_raw`]) marks the request
            // `body_ready = false` *before* it asks the count, so the request
            // being admitted counts itself and `queue_size = N` means `N - 1`
            // others. Asking first and clearing after would admit one more here
            // than on any other route.
            if let Some(request) = self.requests.get_mut(&stream_id) {
                request.body_ready = false;
            }
            let at_capacity = if buffered {
                // A structured body is collected and transcoded before the view
                // sees a byte.
                self.buffering_count() >= self.cfg.queue_size
            } else {
                // An empty-only one holds no bytes, but it holds its stream.
                self.awaiting_end_count() >= self.cfg.queue_size
            };
            if at_capacity {
                return self.reject(
                    stream_id,
                    503,
                    "Service Unavailable",
                    "queue full\n",
                    Outcome::QueueFull,
                    Some(retry_after_seconds(self.cfg.queue_timeout)),
                );
            }
            if let Some(request) = self.requests.get_mut(&stream_id) {
                request.queued_since = Some(Instant::now());
            }
            return Ok(());
        }
        self.admit_ready(stream_id)
    }
}
