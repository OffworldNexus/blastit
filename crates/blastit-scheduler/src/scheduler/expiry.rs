//! Timeouts: queued requests that waited too long, and dispatched requests
//! past their deadline.

use super::response::retry_after_seconds;
use super::*;

impl Scheduler {
    /// Rejects queued requests whose wait exceeded `BLASTIT_QUEUE_TIMEOUT`.
    pub(super) fn expire_queue(&mut self) -> Result<(), SchedulerError> {
        let now = Instant::now();
        let timeout = self.cfg.queue_timeout;
        let retry_after = retry_after_seconds(timeout);
        let expired: Vec<u32> = self
            .queue
            .ids()
            .into_iter()
            .filter(|stream_id| {
                self.requests
                    .get(stream_id)
                    .and_then(|request| request.queued_since)
                    .map(|since| now.duration_since(since) >= timeout)
                    .unwrap_or(false)
            })
            .collect();
        for stream_id in expired {
            self.queue.remove(stream_id);
            self.reject(
                stream_id,
                503,
                "Service Unavailable",
                "queue timeout\n",
                Outcome::QueueTimeout,
                Some(retry_after),
            )?;
        }
        // A structured body that never completes, and an unrouted `--learn`
        // request that never gets the single fallback slot, are bounded by the
        // same queue timeout.
        let mut waiting: Vec<u32> = self
            .requests
            .values()
            .filter(|request| {
                !request.body_ready
                    && request
                        .queued_since
                        .is_some_and(|since| now.duration_since(since) >= timeout)
                    && request.view.is_none()
            })
            .map(|request| request.stream_id)
            .collect();
        waiting.extend(
            self.learn_fallback_queue
                .iter()
                .copied()
                .filter(|stream_id| {
                    self.requests
                        .get(stream_id)
                        .and_then(|request| request.queued_since)
                        .is_some_and(|since| now.duration_since(since) >= timeout)
                }),
        );
        for stream_id in waiting {
            self.learn_fallback_queue
                .retain(|queued| *queued != stream_id);
            self.queue.remove(stream_id);
            self.reject(
                stream_id,
                503,
                "Service Unavailable",
                "queue timeout\n",
                Outcome::QueueTimeout,
                Some(retry_after),
            )?;
        }
        Ok(())
    }

    /// Gives a `504` to every dispatched request past its timeout, and recycles
    /// a view with too many overdue threads (§2.4).
    ///
    /// A request whose response is already over — answered or cancelled — is
    /// only *marked* overdue: its answer has been sent, its outcome is final,
    /// and writing another frame for it would corrupt the stream. It still
    /// counts towards the view's stuck threads, because its thread is still
    /// alive.
    pub(super) fn expire_requests(&mut self) -> Result<(), SchedulerError> {
        let now = Instant::now();
        let expired: Vec<(u32, Option<(ViewKey, u32)>)> = self
            .requests
            .values()
            .filter_map(|request| {
                if !request.slots || request.timed_out {
                    return None;
                }
                if now < request.deadline? {
                    return None;
                }
                Some((request.stream_id, request.view))
            })
            .collect();
        let mut affected: Vec<ViewKey> = Vec::new();
        for (stream_id, view) in expired {
            let (complete, head_sent) = match self.requests.get(&stream_id) {
                Some(request) => (request.complete, request.head_sent),
                None => continue,
            };
            if let Some(request) = self.requests.get_mut(&stream_id) {
                request.timed_out = true;
            }
            if let Some((key, _)) = view {
                affected.push(key);
            }
            if complete {
                continue;
            }
            if head_sent {
                self.http_push(
                    stream_id,
                    Frame::RespAbort {
                        reason: "request timeout".to_string(),
                    },
                )?;
            } else {
                self.respond(stream_id, 504, "Gateway Timeout", "gateway timeout\n", None)?;
            }
            if let Some(request) = self.requests.get_mut(&stream_id) {
                request.complete = true;
                request.outcome = Outcome::Timeout;
            }
            self.mark_finished(stream_id);
            // The timeout answer is final now, so its charge must precede its
            // event: `emit_request` reports `charged_ns`, and the
            // request never pays the queue wait it spent before dispatch.
            self.charge(stream_id);
            self.emit_request(stream_id);
            if let Some((key, id)) = view {
                self.view_push(key, id, Frame::Cancel)?;
            } else {
                // A view-less request has no `DONE` coming. Its static slot is
                // handed back here, unless a read is parked on it: that read
                // cannot be cancelled, so its result releases the slot and the
                // descriptor (design §4.6).
                if self.static_read_parked(stream_id) {
                    continue;
                }
                self.release_static_slot(stream_id);
                self.release(stream_id);
            }
        }
        for key in affected {
            let overdue = self
                .requests
                .values()
                .filter(|request| {
                    request.view.map(|(view, _)| view) == Some(key) && request.timed_out
                })
                .count() as u32;
            if overdue > self.cfg.stuck_threads {
                self.retire(key, RetireReason::StuckThreads)?;
            }
        }
        Ok(())
    }
}
