//! The clipboard of every Wayland session in the guest. The agent runs as
//! root, outside any session; for each compositor socket in
//! `/run/user/UID/` it starts `underlay-agent clipboard` as that user (see
//! `clipboard`), hands it the Mac's latest copy, and passes its copies to
//! the host. Found by looking every two seconds, so whatever compositor the
//! user starts, however started, gets one, with nothing to configure.

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use underlay_proto::agent::Msg;
use underlay_proto::{Clip, Error};

const SCAN: Duration = Duration::from_secs(2);
/// Between starts of a helper for the same socket, if it keeps exiting.
const RESTART: Duration = Duration::from_secs(10);

struct Helper {
    child: Child,
    stdin: ChildStdin,
}

#[derive(Default)]
struct Inner {
    helpers: HashMap<PathBuf, Helper>,
    started: HashMap<PathBuf, Instant>,
    /// The Mac's latest copy, in its chunks, for helpers that start later.
    mac: Vec<Clip>,
    /// The host, while connected, for the sessions' copies.
    host: Option<File>,
}

#[derive(Clone, Default)]
pub struct Sessions(Arc<Mutex<Inner>>);

impl Sessions {
    pub fn start(&self) {
        let me = self.clone();
        let spawned = std::thread::Builder::new().name("sessions".into()).spawn(move || {
            loop {
                me.scan();
                std::thread::sleep(SCAN);
            }
        });
        if let Err(e) = spawned {
            eprintln!("starting the sessions thread: {e}");
        }
    }

    pub fn set_host(&self, host: Option<File>) {
        self.0.lock().unwrap().host = host;
    }

    /// A chunk of the Mac's copy: to every session, and kept.
    pub fn mac_copied(&self, c: Clip) {
        let mut inner = self.0.lock().unwrap();
        if c.offset == 0 {
            inner.mac.clear();
        }
        inner.mac.push(c.clone());
        let mut out = Vec::new();
        Msg::Clip(c).encode(&mut out);
        inner.helpers.retain(|path, h| match h.stdin.write_all(&out) {
            Ok(()) => true,
            Err(e) => {
                eprintln!("clipboard of {}: {e}", path.display());
                false
            }
        });
    }

    fn scan(&self) {
        let sockets = wayland_sockets();
        let mut inner = self.0.lock().unwrap();
        // Helpers that exited, or whose compositor went away.
        inner.helpers.retain(|path, h| {
            let alive = matches!(h.child.try_wait(), Ok(None));
            if alive && !sockets.iter().any(|(p, _)| p == path) {
                let _ = h.child.kill();
                let _ = h.child.wait();
                return false;
            }
            if !alive {
                let _ = h.child.wait();
            }
            alive
        });
        for (path, uid) in sockets {
            if inner.helpers.contains_key(&path)
                || inner.started.get(&path).is_some_and(|t| t.elapsed() < RESTART)
            {
                continue;
            }
            inner.started.insert(path.clone(), Instant::now());
            match self.spawn(&path, uid) {
                Ok(mut h) => {
                    let mut out = Vec::new();
                    for c in &inner.mac {
                        Msg::Clip(c.clone()).encode(&mut out);
                    }
                    if h.stdin.write_all(&out).is_ok() {
                        eprintln!("sharing the clipboard of {}", path.display());
                        inner.helpers.insert(path, h);
                    }
                }
                Err(e) => eprintln!("clipboard of {}: {e}", path.display()),
            }
        }
    }

    fn spawn(&self, socket: &std::path::Path, uid: u32) -> std::io::Result<Helper> {
        let runtime = socket.parent().unwrap_or(socket);
        // SAFETY: getpwuid returns a pointer into static storage or null;
        // only gid is read from it, before any other call could reuse it.
        let gid = unsafe {
            let pw = libc::getpwuid(uid);
            if pw.is_null() { uid } else { (*pw).pw_gid }
        };
        let mut child = Command::new("/proc/self/exe")
            .arg("clipboard")
            .env_clear()
            .env("PATH", "/usr/bin")
            .env("XDG_RUNTIME_DIR", runtime)
            .env("WAYLAND_DISPLAY", socket.file_name().unwrap_or_default())
            .uid(uid)
            .gid(gid)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let stdin = child.stdin.take().expect("piped");
        let mut stdout = child.stdout.take().expect("piped");
        let me = self.clone();
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let mut chunk = [0u8; 64 * 1024];
            while let Ok(n) = stdout.read(&mut chunk) {
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..n]);
                loop {
                    match Msg::decode(&buf) {
                        Ok((m, len)) => {
                            buf.drain(..len);
                            if let Msg::Clip(c) = m {
                                me.send_to_host(c);
                            }
                        }
                        Err(Error::Short) => break,
                        Err(e) => {
                            eprintln!("clipboard helper: {e}");
                            return;
                        }
                    }
                }
            }
        });
        Ok(Helper { child, stdin })
    }

    fn send_to_host(&self, c: Clip) {
        let mut out = Vec::new();
        Msg::Clip(c).encode(&mut out);
        let mut inner = self.0.lock().unwrap();
        if let Some(Err(e)) = inner.host.as_mut().map(|h| h.write_all(&out)) {
            eprintln!("sending the clipboard to the host: {e}");
            inner.host = None;
        }
    }
}

/// `/run/user/UID/wayland-N` sockets, with their owners.
fn wayland_sockets() -> Vec<(PathBuf, u32)> {
    let mut found = Vec::new();
    let Ok(users) = std::fs::read_dir("/run/user") else { return found };
    for user in users.flatten() {
        let Ok(entries) = std::fs::read_dir(user.path()) else { continue };
        for e in entries.flatten() {
            let name = e.file_name();
            let name = name.to_string_lossy();
            if !name.starts_with("wayland-") || name.ends_with(".lock") {
                continue;
            }
            if let Ok(m) = e.metadata()
                && m.file_type().is_socket()
                && m.uid() != 0
            {
                found.push((e.path(), m.uid()));
            }
        }
    }
    found
}
