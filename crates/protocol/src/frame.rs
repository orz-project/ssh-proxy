use crate::json::strict_object;
use serde::{Serialize, de::DeserializeOwned};
use std::{fmt, io};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const HEADER_LEN: usize = 10;
pub const MAX_PAYLOAD: usize = 65_536;

#[derive(Debug, thiserror::Error)]
pub enum ProtocolError {
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("invalid protocol: {0}")]
    Invalid(String),
    #[error("invalid JSON: {0}")]
    Json(#[from] serde_json::Error),
}

pub type Result<T> = std::result::Result<T, ProtocolError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u16)]
pub enum Kind {
    Hello = 1,
    HelloAck = 2,
    Publish = 10,
    ConnectRegister = 11,
    Ready = 12,
    List = 20,
    ListResult = 21,
    Kill = 22,
    KillResult = 23,
    Reclaim = 24,
    Stop = 25,
    Ack = 26,
    Error = 27,
    Ping = 30,
    Pong = 31,
    Stopped = 32,
    StartSpeed = 40,
    StartBridge = 41,
}

impl TryFrom<u16> for Kind {
    type Error = ProtocolError;

    fn try_from(value: u16) -> Result<Self> {
        Ok(match value {
            1 => Self::Hello,
            2 => Self::HelloAck,
            10 => Self::Publish,
            11 => Self::ConnectRegister,
            12 => Self::Ready,
            20 => Self::List,
            21 => Self::ListResult,
            22 => Self::Kill,
            23 => Self::KillResult,
            24 => Self::Reclaim,
            25 => Self::Stop,
            26 => Self::Ack,
            27 => Self::Error,
            30 => Self::Ping,
            31 => Self::Pong,
            32 => Self::Stopped,
            40 => Self::StartSpeed,
            41 => Self::StartBridge,
            _ => {
                return Err(ProtocolError::Invalid(format!(
                    "unknown message type {value}"
                )));
            }
        })
    }
}

#[derive(Clone)]
pub struct Frame {
    pub kind: Kind,
    pub request_id: u32,
    pub payload: Vec<u8>,
}

impl fmt::Debug for Frame {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Frame")
            .field("kind", &self.kind)
            .field("request_id", &self.request_id)
            .field("payload_len", &self.payload.len())
            .finish()
    }
}

impl Frame {
    pub fn decode<T: DeserializeOwned>(&self) -> Result<T> {
        strict_object(&self.payload)?;
        Ok(serde_json::from_slice(&self.payload)?)
    }
}

pub struct Framed<S> {
    stream: S,
    header: [u8; HEADER_LEN],
    header_read: usize,
    payload: Vec<u8>,
    payload_read: usize,
    incoming: Option<(Kind, u32)>,
}

impl<S> Framed<S> {
    pub fn new(stream: S) -> Self {
        Self {
            stream,
            header: [0; HEADER_LEN],
            header_read: 0,
            payload: Vec::new(),
            payload_read: 0,
            incoming: None,
        }
    }

    pub fn into_inner(self) -> S {
        self.stream
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> Framed<S> {
    pub async fn send<T: Serialize>(
        &mut self,
        kind: Kind,
        request_id: u32,
        value: &T,
    ) -> Result<()> {
        let payload = serde_json::to_vec(value)?;
        if payload.len() > MAX_PAYLOAD {
            return Err(ProtocolError::Invalid("payload exceeds 64 KiB".into()));
        }
        let mut header = [0_u8; HEADER_LEN];
        header[0..2].copy_from_slice(&(kind as u16).to_be_bytes());
        header[2..6].copy_from_slice(&request_id.to_be_bytes());
        header[6..10].copy_from_slice(&(payload.len() as u32).to_be_bytes());
        self.stream.write_all(&header).await?;
        self.stream.write_all(&payload).await?;
        self.stream.flush().await?;
        Ok(())
    }

    pub async fn recv(&mut self) -> Result<Frame> {
        while self.header_read < HEADER_LEN {
            let amount = self
                .stream
                .read(&mut self.header[self.header_read..])
                .await?;
            if amount == 0 {
                return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
            }
            self.header_read += amount;
        }
        let header = self.header;
        if self.incoming.is_none() {
            let kind = Kind::try_from(u16::from_be_bytes(header[0..2].try_into().unwrap()))?;
            let request_id = u32::from_be_bytes(header[2..6].try_into().unwrap());
            let length = u32::from_be_bytes(header[6..10].try_into().unwrap()) as usize;
            if length > MAX_PAYLOAD {
                return Err(ProtocolError::Invalid("payload exceeds 64 KiB".into()));
            }
            self.payload.resize(length, 0);
            self.incoming = Some((kind, request_id));
        }
        while self.payload_read < self.payload.len() {
            let amount = self
                .stream
                .read(&mut self.payload[self.payload_read..])
                .await?;
            if amount == 0 {
                return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
            }
            self.payload_read += amount;
        }
        let (kind, request_id) = self.incoming.take().unwrap();
        let payload = std::mem::take(&mut self.payload);
        self.header_read = 0;
        self.payload_read = 0;
        Ok(Frame {
            kind,
            request_id,
            payload,
        })
    }
}
