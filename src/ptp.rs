//! PTP, the standard USB protocol for cameras: numbered commands, an optional
//! block of data in one direction, and a response code.

use std::time::Duration;

use crate::usb::Transport;
use crate::{Error, Result};

pub(crate) const OK: u16 = 0x2001;
pub(crate) const NOT_SUPPORTED: u16 = 0x2005;
pub(crate) const DEVICE_BUSY: u16 = 0x2019;
const SESSION_ALREADY_OPEN: u16 = 0x201e;
/// Canon: asked too early, for example for the first live view frame.
pub(crate) const NOT_READY: u16 = 0xa102;

const OPEN_SESSION: u16 = 0x1002;
const CLOSE_SESSION: u16 = 0x1003;

const COMMAND: u16 = 1;
const DATA: u16 = 2;
const RESPONSE: u16 = 3;
const HEADER: usize = 12;
/// No message from this camera comes near this. It protects against garbage.
const MAX_MESSAGE: usize = 64 * 1024 * 1024;

pub(crate) fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(data.get(at..at + 2)?.try_into().ok()?))
}

pub(crate) fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

pub(crate) fn response_name(code: u16) -> &'static str {
    match code {
        0x2002 => "general error",
        0x2003 => "session not open",
        0x2005 => "not supported",
        0x2006 => "parameter not supported",
        0x2009 => "invalid object",
        0x200a => "setting not supported",
        0x200c => "no space",
        0x200f => "access denied",
        0x2019 => "busy",
        0x201b | 0x201c => "invalid value",
        0x201d => "invalid parameter",
        0xa005 => "operation refused",
        0xa101 => "battery low",
        0xa102 => "not ready",
        _ => "unknown reason",
    }
}

struct Message {
    kind: u16,
    code: u16,
    transaction: u32,
    payload: Vec<u8>,
}

/// An open PTP session.
pub(crate) struct Ptp<T> {
    transport: T,
    transaction: u32,
    /// Bytes received but not used yet.
    pending: Vec<u8>,
}

impl<T: Transport> Ptp<T> {
    pub fn open(transport: T) -> Result<Self> {
        let mut ptp = Ptp {
            transport,
            transaction: 0,
            pending: Vec::new(),
        };
        match ptp.start_session() {
            Ok(()) => Ok(ptp),
            Err(Error::Disconnected) => Err(Error::Disconnected),
            Err(_) => {
                // A program that was killed can leave half a message behind.
                ptp.transport.reset()?;
                ptp.pending.clear();
                ptp.start_session()?;
                Ok(ptp)
            }
        }
    }

    fn start_session(&mut self) -> Result<()> {
        for _ in 0..2 {
            self.transaction = 0;
            let (response, _) = self.exchange(OPEN_SESSION, &[1], None, Duration::from_secs(3))?;
            match response {
                OK => {
                    self.transaction = 1;
                    return Ok(());
                }
                SESSION_ALREADY_OPEN => {
                    let _ = self.exchange(CLOSE_SESSION, &[], None, Duration::from_secs(3))?;
                }
                response => {
                    return Err(Error::Refused {
                        operation: OPEN_SESSION,
                        response,
                    })
                }
            }
        }
        Err(Error::Refused {
            operation: OPEN_SESSION,
            response: SESSION_ALREADY_OPEN,
        })
    }

    pub fn close(&mut self) -> Result<()> {
        self.command(CLOSE_SESSION, &[])
    }

    /// Sends a command and returns the data that comes back, if any.
    pub fn request(&mut self, operation: u16, params: &[u32]) -> Result<Vec<u8>> {
        // Some commands answer only when the lens has finished moving.
        match self.exchange(operation, params, None, Duration::from_secs(15))? {
            (OK, data) => Ok(data),
            (response, _) => Err(Error::Refused {
                operation,
                response,
            }),
        }
    }

    pub fn command(&mut self, operation: u16, params: &[u32]) -> Result<()> {
        self.request(operation, params).map(drop)
    }

    pub fn send(&mut self, operation: u16, data: &[u8]) -> Result<()> {
        match self.exchange(operation, &[], Some(data), Duration::from_secs(15))? {
            (OK, _) => Ok(()),
            (response, _) => Err(Error::Refused {
                operation,
                response,
            }),
        }
    }

    fn exchange(
        &mut self,
        operation: u16,
        params: &[u32],
        data: Option<&[u8]>,
        timeout: Duration,
    ) -> Result<(u16, Vec<u8>)> {
        let id = self.transaction;
        self.transaction = match id {
            0 => 0,
            0xffff_fffe => 1,
            n => n + 1,
        };
        let params: Vec<u8> = params.iter().flat_map(|p| p.to_le_bytes()).collect();
        self.transport
            .send(&message(COMMAND, operation, id, &params))?;
        if let Some(data) = data {
            self.transport.send(&message(DATA, operation, id, data))?;
        }
        let mut received = Vec::new();
        // Leftovers of an earlier, interrupted command are skipped.
        for _ in 0..16 {
            let m = self.next_message(timeout)?;
            match m.kind {
                DATA if m.transaction == id => received = m.payload,
                RESPONSE if m.transaction == id => return Ok((m.code, received)),
                DATA | RESPONSE => continue,
                kind => return Err(Error::Protocol(format!("message type {kind}"))),
            }
        }
        Err(Error::Protocol("no answer to the last command".into()))
    }

    fn next_message(&mut self, timeout: Duration) -> Result<Message> {
        self.fill(HEADER, timeout)?;
        let length = u32_at(&self.pending, 0).unwrap_or(0) as usize;
        if !(HEADER..=MAX_MESSAGE).contains(&length) {
            return Err(Error::Protocol(format!("message of {length} bytes")));
        }
        self.fill(length, timeout)?;
        let rest = self.pending.split_off(length);
        let mut payload = std::mem::replace(&mut self.pending, rest);
        let kind = u16_at(&payload, 4).unwrap_or(0);
        let code = u16_at(&payload, 6).unwrap_or(0);
        let transaction = u32_at(&payload, 8).unwrap_or(0);
        payload.drain(..HEADER);
        Ok(Message {
            kind,
            code,
            transaction,
            payload,
        })
    }

    /// Receives until at least `length` bytes are waiting.
    fn fill(&mut self, length: usize, timeout: Duration) -> Result<()> {
        let mut empty = 0;
        while self.pending.len() < length {
            let block = self.transport.receive(timeout)?;
            if block.is_empty() {
                // Normal after a message that ends on a packet boundary.
                empty += 1;
                if empty > 4 {
                    return Err(Error::Protocol("only empty packets".into()));
                }
            } else if self.pending.is_empty() {
                self.pending = block;
            } else {
                self.pending.extend_from_slice(&block);
            }
        }
        Ok(())
    }
}

fn message(kind: u16, code: u16, transaction: u32, payload: &[u8]) -> Vec<u8> {
    let mut m = Vec::with_capacity(HEADER + payload.len());
    m.extend_from_slice(&((HEADER + payload.len()) as u32).to_le_bytes());
    m.extend_from_slice(&kind.to_le_bytes());
    m.extend_from_slice(&code.to_le_bytes());
    m.extend_from_slice(&transaction.to_le_bytes());
    m.extend_from_slice(payload);
    m
}
