//! The Node-API surface the bootstrap calls: a thin glue over [`crate::codec`].
//!
//! Each function returns the bytes to write to `view.chan`, or throws with the
//! codec's one-line reason. None of them reads a descriptor or a clock.

use blastit_frame::{Frame, Scheme};
use napi::bindgen_prelude::Buffer;
use napi_derive::napi;

use crate::codec::{self, Channel};

/// One scheduler frame as the bootstrap reads it. `kind` is the wire name, and
/// the other fields are set for the kinds that carry them.
#[napi(object)]
pub struct InFrame {
    /// The frame's wire name: `REQ_HEAD`, `REQ_BODY`, `REQ_END`, `CANCEL` or `WINDOW`.
    pub kind: String,
    /// The stream the frame belongs to.
    pub id: u32,
    /// Request method (`REQ_HEAD`).
    pub method: Option<String>,
    /// Request target, query included (`REQ_HEAD`).
    pub target: Option<String>,
    /// Headers as a flat `name, value, name, value, …` list (`REQ_HEAD`).
    pub headers: Option<Vec<String>>,
    /// The client address the front end resolved (`REQ_HEAD`).
    pub remote_addr: Option<String>,
    /// `http` or `https` (`REQ_HEAD`).
    pub scheme: Option<String>,
    /// The `Host` value (`REQ_HEAD`).
    pub server_name: Option<String>,
    /// The `Host` port (`REQ_HEAD`).
    pub server_port: Option<u32>,
    /// The address of the socket the request arrived on (`REQ_HEAD`).
    pub peer_addr: Option<String>,
    /// A body chunk (`REQ_BODY`).
    pub body: Option<Buffer>,
    /// Credit granted (`WINDOW`).
    pub bytes: Option<u32>,
}

impl InFrame {
    fn bare(kind: &str, id: u32) -> Self {
        Self {
            kind: kind.to_owned(),
            id,
            method: None,
            target: None,
            headers: None,
            remote_addr: None,
            scheme: None,
            server_name: None,
            server_port: None,
            peer_addr: None,
            body: None,
            bytes: None,
        }
    }

    fn from_frame(id: u32, frame: Frame) -> Self {
        match frame {
            Frame::ReqHead(head) => Self {
                method: Some(String::from_utf8_lossy(&head.method).into_owned()),
                target: Some(String::from_utf8_lossy(&head.target).into_owned()),
                headers: Some(
                    head.headers
                        .iter()
                        .flat_map(|(name, value)| {
                            [
                                String::from_utf8_lossy(name).into_owned(),
                                String::from_utf8_lossy(value).into_owned(),
                            ]
                        })
                        .collect(),
                ),
                remote_addr: Some(head.remote_addr),
                scheme: Some(
                    match head.scheme {
                        Scheme::Http => "http",
                        Scheme::Https => "https",
                    }
                    .to_owned(),
                ),
                server_name: Some(head.server_name),
                server_port: Some(u32::from(head.server_port)),
                peer_addr: Some(head.peer_addr),
                ..Self::bare("REQ_HEAD", id)
            },
            Frame::ReqBody(body) => Self {
                body: Some(Buffer::from(body)),
                ..Self::bare("REQ_BODY", id)
            },
            Frame::Window { bytes } => Self {
                bytes: Some(bytes),
                ..Self::bare("WINDOW", id)
            },
            Frame::Cancel => Self::bare("CANCEL", id),
            _ => Self::bare("REQ_END", id),
        }
    }
}

/// The inbound half of `view.chan`: bytes in, scheduler frames out.
#[napi]
pub struct Codec {
    channel: Channel,
}

impl Default for Codec {
    fn default() -> Self {
        Self {
            channel: Channel::new(),
        }
    }
}

#[napi]
impl Codec {
    /// A codec with the default 1 MiB frame ceiling.
    #[napi(constructor)]
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends bytes read from the channel.
    #[napi]
    pub fn feed(&mut self, data: Buffer) {
        self.channel.feed(data.as_ref());
    }

    /// Every complete frame buffered so far, in arrival order.
    ///
    /// # Errors
    ///
    /// A strict decode failure, or a frame a view never receives. The message
    /// names the failure only, never a payload.
    #[napi]
    pub fn drain(&mut self) -> napi::Result<Vec<InFrame>> {
        let mut frames = Vec::new();
        while let Some((id, frame)) = self.channel.next_inbound().map_err(fail)? {
            frames.push(InFrame::from_frame(id, frame));
        }
        Ok(frames)
    }
}

/// `READY` (`view.chan`, stream id 0): the bootstrap has imported the entry.
///
/// # Errors
///
/// Never in practice; the signature keeps every encoder uniform.
#[napi]
pub fn encode_ready() -> napi::Result<Buffer> {
    encode(&Frame::Ready, 0)
}

/// `RESP_HEAD`: the status, the reason and a flat `name, value, …` header list.
///
/// # Errors
///
/// A status outside `100..=999`, an odd header list, or a field too large.
#[napi]
pub fn encode_resp_head(
    id: u32,
    status: u32,
    reason: String,
    headers: Vec<String>,
) -> napi::Result<Buffer> {
    encode(
        &codec::resp_head(status, &reason, &headers).map_err(fail)?,
        id,
    )
}

/// `RESP_BODY`: one chunk of the response body.
///
/// # Errors
///
/// A chunk over the frame ceiling.
#[napi]
pub fn encode_resp_body(id: u32, body: Buffer) -> napi::Result<Buffer> {
    encode(&Frame::RespBody(body.to_vec()), id)
}

/// `RESP_END`: the response is complete.
///
/// # Errors
///
/// Never in practice.
#[napi]
pub fn encode_resp_end(id: u32) -> napi::Result<Buffer> {
    encode(&Frame::RespEnd, id)
}

/// `RESP_ABORT`: the response broke off after its head went out. `reason` is for
/// the scheduler's log and never reaches the client.
///
/// # Errors
///
/// Never in practice.
#[napi]
pub fn encode_resp_abort(id: u32, reason: Option<String>) -> napi::Result<Buffer> {
    encode(
        &Frame::RespAbort {
            reason: reason.unwrap_or_else(|| "the handler failed after the head".to_owned()),
        },
        id,
    )
}

/// `DONE`: the stream's slot is released. `outcome` is `0` completed, `1`
/// aborted, `2` errored, `3` bailed.
///
/// # Errors
///
/// An outcome outside `0..=3`.
#[napi]
pub fn encode_done(id: u32, outcome: u32) -> napi::Result<Buffer> {
    encode(
        &Frame::Done {
            outcome: codec::done_outcome(outcome).map_err(fail)?,
        },
        id,
    )
}

/// `WINDOW`: `bytes` of request body the view has consumed, so the scheduler may
/// send that much more on stream `id`.
///
/// # Errors
///
/// Never in practice.
#[napi]
pub fn encode_window(id: u32, bytes: u32) -> napi::Result<Buffer> {
    encode(&Frame::Window { bytes }, id)
}

fn encode(frame: &Frame, id: u32) -> napi::Result<Buffer> {
    codec::encode(frame, id).map(Buffer::from).map_err(fail)
}

fn fail(message: impl Into<String>) -> napi::Error {
    napi::Error::from_reason(message)
}
