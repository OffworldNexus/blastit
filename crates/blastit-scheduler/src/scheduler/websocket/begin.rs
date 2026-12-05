//! Routing an upgrade: `WS_CONNECT` is admitted like a request, and the
//! subprotocols it offers are kept for the accept (ADR-0018 point 8).

use super::super::*;

impl Scheduler {
    /// Admits an upgrade. Its raw frame goes to the view as it arrived, so the
    /// view decodes the head and the subprotocols itself.
    pub(in crate::scheduler) fn begin_ws(
        &mut self,
        stream_id: u32,
        raw: RawFrame,
    ) -> Result<(), SchedulerError> {
        let Frame::WsConnect { subprotocols, .. } = raw.decode().map_err(SchedulerError::Frame)?
        else {
            return Err(SchedulerError::protocol(
                "a WS_CONNECT payload did not decode as WS_CONNECT",
            ));
        };
        self.admit_raw(stream_id, raw, Some(subprotocols))
    }
}
