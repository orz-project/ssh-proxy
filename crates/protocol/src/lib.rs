//! Unversioned framing and payloads shared by every client and relay agent.

mod frame;
mod json;
mod payload;
pub mod speed;

pub use frame::{Frame, Framed, HEADER_LEN, Kind, MAX_PAYLOAD, ProtocolError, Result};
pub use json::{MAX_DEPTH, strict_json};
pub use payload::{
    Bridge, ConnectRegister, Empty, ErrorPayload, HelloAck, KillRequest, KillResult, KillTarget,
    ListResponse, MAX_RECORD, Publish, Ready, Reclaim, SessionRecord, SessionRole, StopPayload,
    StopReason,
};

#[cfg(test)]
mod tests;
