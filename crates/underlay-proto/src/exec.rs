//! Running a command in the guest from the Mac's terminal: the `underlay`
//! command and the agent.
//!
//! The agent listens on vsock port [`PORT`]; libkrun gives the host a Unix
//! socket whose connections arrive there, so the command talks to the agent
//! with nothing between. One connection is one command. The host sends
//! [`START`] first; then input and output go as frames until the agent
//! sends [`EXIT`].
//!
//! A frame is `u8 kind, u32 length` (little-endian) and the payload.
//!
//! The other way, the guest's `mac-open` connects to the host on vsock port
//! [`OPEN_PORT`] and sends one [`Open`]; the answer is a line of text,
//! `ok` or what was wrong.

use std::io::{self, Read, Write};

/// The vsock port the agent listens on for commands.
pub const PORT: u32 = 1101;
/// The vsock port the guest connects to, to have the Mac open something.
pub const OPEN_PORT: u32 = 1102;
/// The vsock port the guest's initramfs asks for its disk's key on: a line
/// (`unlock VOLUME ATTEMPT`, or `encrypt VOLUME` for both keys), answered
/// with `none`, or `keys` and a line of hex for each. `progress VOLUME
/// PERCENT`, `opened`, `encrypted` and `failed VOLUME` only tell.
pub const DISK_PORT: u32 = 1103;

/// Host to guest, first: a [`Start`].
pub const START: u8 = 1;
/// Host to guest: bytes for the command's standard input.
pub const STDIN: u8 = 2;
/// Host to guest: the end of standard input.
pub const EOF: u8 = 3;
/// Host to guest: the terminal's new size, `u16 columns, u16 rows`.
pub const RESIZE: u8 = 4;
/// Guest to host: the command's standard output (and, with a terminal,
/// everything it prints).
pub const STDOUT: u8 = 5;
/// Guest to host: its standard error.
pub const STDERR: u8 = 6;
/// Guest to host, last: the exit status, `i32`.
pub const EXIT: u8 = 7;

/// Largest payload of one frame.
pub const MAX: usize = 64 * 1024;

pub fn write_frame(w: &mut impl Write, kind: u8, payload: &[u8]) -> io::Result<()> {
    let mut out = Vec::with_capacity(5 + payload.len());
    out.push(kind);
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
    w.write_all(&out)
}

/// Reads one frame; `None` at the end of the stream.
pub fn read_frame(r: &mut impl Read) -> io::Result<Option<(u8, Vec<u8>)>> {
    let mut head = [0u8; 5];
    match r.read_exact(&mut head) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let len = u32::from_le_bytes([head[1], head[2], head[3], head[4]]) as usize;
    if len > MAX {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "frame too long"));
    }
    let mut payload = vec![0; len];
    r.read_exact(&mut payload)?;
    Ok(Some((head[0], payload)))
}

/// What to run. Fields are NUL-separated text, so nothing needs quoting.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Start {
    /// With a terminal: its size and `TERM`. Without, the command gets
    /// pipes and its standard error comes back apart.
    pub tty: Option<Tty>,
    /// The account to run as; empty for the guest's first.
    pub user: String,
    /// Where to run, a path in the guest; empty for the home directory.
    pub cwd: String,
    /// The command and its arguments; empty for a login shell.
    pub argv: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tty {
    pub cols: u16,
    pub rows: u16,
    pub term: String,
}

impl Start {
    pub fn to_bytes(&self) -> Vec<u8> {
        let tty = match &self.tty {
            Some(t) => format!("{} {} {}", t.cols, t.rows, t.term),
            None => String::new(),
        };
        let mut fields = vec![tty.as_str(), self.user.as_str(), self.cwd.as_str()];
        fields.extend(self.argv.iter().map(String::as_str));
        fields.join("\0").into_bytes()
    }

    pub fn from_bytes(b: &[u8]) -> Option<Start> {
        let text = std::str::from_utf8(b).ok()?;
        let mut fields = text.split('\0');
        let tty = fields.next()?;
        let tty = if tty.is_empty() {
            None
        } else {
            let mut t = tty.splitn(3, ' ');
            Some(Tty {
                cols: t.next()?.parse().ok()?,
                rows: t.next()?.parse().ok()?,
                term: t.next()?.to_string(),
            })
        };
        Some(Start {
            tty,
            user: fields.next()?.to_string(),
            cwd: fields.next()?.to_string(),
            argv: fields.map(str::to_string).collect(),
        })
    }
}

/// What the guest asks the Mac to open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Open {
    /// A web address, for the Mac's browser.
    Url(String),
    /// A file or folder in a folder the Mac shares: the share's name (as
    /// under `/mnt/mac`) and the path within it.
    Shared { share: String, path: String },
    /// One of the Mac's applications the person let Linux open, by its
    /// bundle identifier: started, or brought to the front if it runs.
    /// With an address in a scheme of that application's (`spotify:`), it
    /// is handed the address; empty otherwise.
    App { id: String, url: String },
    /// Which applications those are. The answer, after its `ok` line, is
    /// one [`APP`] frame for each (see [`MacApp`]).
    Apps,
}

/// The frame kind of one application in the answer to [`Open::Apps`].
pub const APP: u8 = 16;

/// An application of the Mac's that Linux may open.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MacApp {
    /// The bundle identifier: letters, digits, `.`, `-` and `_`.
    pub id: String,
    pub name: String,
    /// The address schemes it takes (`spotify`), without the colon.
    pub schemes: Vec<String>,
    /// Its icon, a PNG; empty when it has none.
    pub icon: Vec<u8>,
}

impl MacApp {
    /// Whether `id` can be a bundle identifier, and so a file name.
    pub fn valid_id(id: &str) -> bool {
        !id.is_empty()
            && id.len() <= 155
            && !id.starts_with('.')
            && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut b = format!("{}\0{}\0{}\0", self.id, self.name, self.schemes.join(",")).into_bytes();
        b.extend_from_slice(&self.icon);
        b
    }

    pub fn from_bytes(b: &[u8]) -> Option<MacApp> {
        let mut parts = b.splitn(4, |&c| c == 0);
        let mut text = || Some(std::str::from_utf8(parts.next()?).ok()?.to_string());
        let (id, name, schemes) = (text()?, text()?, text()?);
        let icon = parts.next()?.to_vec();
        Self::valid_id(&id).then(|| MacApp {
            id,
            name,
            schemes: schemes.split(',').filter(|s| !s.is_empty()).map(str::to_string).collect(),
            icon,
        })
    }
}

impl Open {
    pub fn to_bytes(&self) -> Vec<u8> {
        match self {
            Open::Url(u) => format!("url\0{u}"),
            Open::Shared { share, path } => format!("shared\0{share}\0{path}"),
            Open::App { id, url } => format!("app\0{id}\0{url}"),
            Open::Apps => "apps".to_string(),
        }
        .into_bytes()
    }

    pub fn from_bytes(b: &[u8]) -> Option<Open> {
        let f: Vec<&str> = std::str::from_utf8(b).ok()?.split('\0').collect();
        match f[..] {
            ["url", u] => Some(Open::Url(u.to_string())),
            ["shared", share, path] => Some(Open::Shared {
                share: share.to_string(),
                path: path.to_string(),
            }),
            ["app", id, url] => Some(Open::App {
                id: id.to_string(),
                url: url.to_string(),
            }),
            ["apps"] => Some(Open::Apps),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_round_trips() {
        for s in [
            Start::default(),
            Start {
                tty: Some(Tty {
                    cols: 120,
                    rows: 40,
                    term: "xterm-256color".into(),
                }),
                user: "ada".into(),
                cwd: "/mnt/mac/null/a b".into(),
                argv: vec!["sh".into(), "-c".into(), "echo  'x y'".into(), String::new()],
            },
        ] {
            assert_eq!(Start::from_bytes(&s.to_bytes()), Some(s));
        }
    }

    #[test]
    fn frames_round_trip() {
        let mut buf = Vec::new();
        write_frame(&mut buf, STDOUT, b"hello").unwrap();
        write_frame(&mut buf, EOF, b"").unwrap();
        let mut r = &buf[..];
        assert_eq!(read_frame(&mut r).unwrap(), Some((STDOUT, b"hello".to_vec())));
        assert_eq!(read_frame(&mut r).unwrap(), Some((EOF, Vec::new())));
        assert_eq!(read_frame(&mut r).unwrap(), None);
    }

    #[test]
    fn open_round_trips() {
        for o in [
            Open::Url("https://example.org/a?b=c".into()),
            Open::Shared {
                share: "null".into(),
                path: "src/a b".into(),
            },
            Open::Shared {
                share: "null".into(),
                path: String::new(),
            },
            Open::App {
                id: "com.spotify.client".into(),
                url: "spotify:track:1".into(),
            },
            Open::App {
                id: "com.apple.Music".into(),
                url: String::new(),
            },
            Open::Apps,
        ] {
            assert_eq!(Open::from_bytes(&o.to_bytes()), Some(o));
        }
        assert_eq!(Open::from_bytes(b"exec\0rm"), None);
    }

    #[test]
    fn mac_app_round_trips() {
        let app = MacApp {
            id: "com.spotify.client".into(),
            name: "Spotify".into(),
            schemes: vec!["spotify".into()],
            icon: vec![0x89, b'P', 0, 0, 7],
        };
        assert_eq!(MacApp::from_bytes(&app.to_bytes()), Some(app));
        let plain = MacApp {
            id: "a.b".into(),
            name: "B".into(),
            ..Default::default()
        };
        assert_eq!(MacApp::from_bytes(&plain.to_bytes()), Some(plain));
        assert_eq!(MacApp::from_bytes(b"../x\0X\0\0"), None);
        assert!(!MacApp::valid_id(".hidden"));
        assert!(!MacApp::valid_id("a/b"));
    }
}
