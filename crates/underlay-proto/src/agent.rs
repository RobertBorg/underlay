//! The agent channel: `underlayd` and `underlay-agent` in the guest.
//!
//! What the guest cannot be told through a device: to power off whatever
//! holds the power key, and the time after the Mac slept (the guest's
//! counter stops while the Mac sleeps). The agent connects to the host on
//! vsock port [`PORT`]; libkrun hands the connection to a Unix socket
//! `underlayd` listens on. Each side sends [`Msg::Hello`] first. The agent
//! reconnects whenever the connection ends.
//!
//! Messages share the control channel's header: `u32` payload length,
//! `u16` kind, two reserved bytes; little-endian.

use crate::{Error, HEADER_LEN, MAX_PAYLOAD, Notch};

/// The vsock port the agent connects to on the host (CID 2).
pub const PORT: u32 = 1100;

/// Bumped whenever a message is added. Each side sends its own in its hello;
/// the host answers with the lower of the two, and both then speak that
/// version, so an older agent in an existing guest keeps working with a
/// newer host (and the other way round). Version 2 added [`Msg::Notch`].
pub const VERSION: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Msg {
    /// Both ways, first: `u32 version`.
    Hello { version: u32 },
    /// Host to guest: power off now, inhibitors or not. No payload.
    PowerOff,
    /// Host to guest: set the clock. `u64` nanoseconds since the Unix epoch.
    SetTime { unix_ns: u64 },
    /// Host to guest: the notch of one scanout's screen (see [`Notch`]);
    /// sent on connecting and whenever it changes.
    Notch(Notch),
}

const HELLO: u16 = 1;
const POWER_OFF: u16 = 2;
const SET_TIME: u16 = 3;
const NOTCH: u16 = 4;

impl Msg {
    /// Appends the encoded message to `out`.
    pub fn encode(&self, out: &mut Vec<u8>) {
        let notch;
        let (kind, payload): (u16, &[u8]) = match self {
            Msg::Hello { version } => (HELLO, &version.to_le_bytes()),
            Msg::PowerOff => (POWER_OFF, &[]),
            Msg::SetTime { unix_ns } => (SET_TIME, &unix_ns.to_le_bytes()),
            Msg::Notch(n) => {
                notch = n.to_bytes();
                (NOTCH, &notch)
            }
        };
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(&kind.to_le_bytes());
        out.extend_from_slice(&[0, 0]);
        out.extend_from_slice(payload);
    }

    /// Decodes one message from the front of `buf`, returning it and the
    /// number of bytes it took. [`Error::Short`] means read more.
    pub fn decode(buf: &[u8]) -> Result<(Msg, usize), Error> {
        if buf.len() < HEADER_LEN {
            return Err(Error::Short);
        }
        let len = u32::from_le_bytes(buf[0..4].try_into().unwrap()) as usize;
        if len > MAX_PAYLOAD {
            return Err(Error::TooLong(len));
        }
        if buf.len() < HEADER_LEN + len {
            return Err(Error::Short);
        }
        let kind = u16::from_le_bytes([buf[4], buf[5]]);
        let p = &buf[HEADER_LEN..HEADER_LEN + len];
        let msg = match (kind, p.len()) {
            (HELLO, 4) => Msg::Hello {
                version: u32::from_le_bytes(p.try_into().unwrap()),
            },
            (POWER_OFF, 0) => Msg::PowerOff,
            (SET_TIME, 8) => Msg::SetTime {
                unix_ns: u64::from_le_bytes(p.try_into().unwrap()),
            },
            (NOTCH, _) if Notch::from_bytes(p).is_some() => Msg::Notch(Notch::from_bytes(p).unwrap()),
            (HELLO | POWER_OFF | SET_TIME | NOTCH, _) => return Err(Error::BadAgentPayload(kind)),
            _ => return Err(Error::UnknownKind(kind)),
        };
        Ok((msg, HEADER_LEN + len))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        for m in [
            Msg::Hello { version: VERSION },
            Msg::PowerOff,
            Msg::SetTime {
                unix_ns: 1_796_822_000_123_456_789,
            },
            Msg::Notch(Notch {
                scanout: 0,
                x: 1312,
                y: 0,
                width: 400,
                height: 74,
            }),
        ] {
            let mut buf = Vec::new();
            m.encode(&mut buf);
            buf.extend_from_slice(&[9, 9]);
            assert_eq!(Msg::decode(&buf), Ok((m, buf.len() - 2)));
            assert_eq!(Msg::decode(&buf[..buf.len() - 3]), Err(Error::Short));
        }
    }

    #[test]
    fn rejects_a_bad_payload() {
        let mut buf = Vec::new();
        Msg::PowerOff.encode(&mut buf);
        buf[0] = 1;
        buf.push(0);
        assert_eq!(Msg::decode(&buf), Err(Error::BadAgentPayload(POWER_OFF)));
    }
}
