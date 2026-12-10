//! The Mac's settings the guest follows (see `underlay_proto::Prefs`).
//!
//! The time zone is the system's, set through systemd-timedated as
//! `timedatectl set-timezone` would, so desktops hear of the change.
//!
//! Scrolling belongs to each compositor, which sets libinput's natural
//! scrolling from its own configuration. Every two seconds the agent looks
//! at the compositors running and sets theirs to the Mac's, trackpads and
//! mice alike: Hyprland through its socket (checked each time, so a
//! configuration reload does not undo it), sway through its IPC once per
//! instance, KWin and GNOME through the session bus, as the session's user
//! (`underlay-agent scroll`), once per session bus. Others keep their own
//! setting.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use underlay_proto::Prefs;

const SCAN: Duration = Duration::from_secs(2);
const ZONEINFO: &str = "/usr/share/zoneinfo";
/// Between tries at a session bus with no desktop we know, which may yet
/// start one.
const ASK_AGAIN: Duration = Duration::from_secs(10);

#[derive(Default)]
struct Inner {
    prefs: Option<Prefs>,
    /// sway sockets already told, with what.
    sway: HashMap<PathBuf, bool>,
    /// Session buses already told, with what, by the socket's inode (a new
    /// login makes a new one); or when one with no desktop we know was
    /// last asked.
    buses: HashMap<PathBuf, (u64, bool)>,
    asked: HashMap<PathBuf, Instant>,
}

#[derive(Clone, Default)]
pub struct Follow(Arc<Mutex<Inner>>);

impl Follow {
    pub fn start(&self) {
        let me = self.clone();
        let spawned = std::thread::Builder::new().name("prefs".into()).spawn(move || {
            loop {
                me.scroll();
                std::thread::sleep(SCAN);
            }
        });
        if let Err(e) = spawned {
            eprintln!("starting the prefs thread: {e}");
        }
    }

    pub fn update(&self, p: Prefs) {
        if let Some(tz) = &p.timezone {
            set_timezone(tz);
        }
        self.0.lock().unwrap().prefs = Some(p);
        self.scroll();
    }

    fn scroll(&self) {
        let mut inner = self.0.lock().unwrap();
        let Some(natural) = inner.prefs.as_ref().and_then(|p| p.natural_scroll) else { return };
        for sock in hyprland_sockets() {
            hyprland_scroll(&sock, natural);
        }
        let sway = sway_sockets();
        inner.sway.retain(|s, _| sway.contains(s));
        for sock in sway {
            if inner.sway.get(&sock) != Some(&natural) && sway_scroll(&sock, natural) {
                inner.sway.insert(sock, natural);
            }
        }
        for (bus, uid, inode) in session_buses() {
            if inner.buses.get(&bus) == Some(&(inode, natural))
                || inner.asked.get(&bus).is_some_and(|t| t.elapsed() < ASK_AGAIN)
            {
                continue;
            }
            if bus_scroll(&bus, uid, natural) {
                inner.buses.insert(bus, (inode, natural));
            } else {
                inner.asked.insert(bus, Instant::now());
            }
        }
    }
}

fn set_timezone(tz: &str) {
    if !Prefs::plain_timezone(tz) || !Path::new(ZONEINFO).join(tz).is_file() {
        eprintln!("the host's time zone {tz:?} is not one this guest has");
        return;
    }
    let current = std::fs::read_link("/etc/localtime").ok();
    if current.is_some_and(|l| l.ends_with(tz)) {
        return;
    }
    let set = zbus::blocking::Connection::system().and_then(|bus| {
        bus.call_method(
            Some("org.freedesktop.timedate1"),
            "/org/freedesktop/timedate1",
            Some("org.freedesktop.timedate1"),
            "SetTimezone",
            &(tz, false),
        )
    });
    match set {
        Ok(_) => eprintln!("time zone set to {tz}"),
        Err(e) => eprintln!("setting the time zone to {tz}: {e}"),
    }
}

/// Each running Hyprland's request socket, `/run/user/UID/hypr/SIG/`.
fn hyprland_sockets() -> Vec<PathBuf> {
    let mut out = Vec::new();
    for user in read_dir("/run/user") {
        for inst in read_dir(user.join("hypr")) {
            let sock = inst.join(".socket.sock");
            if sock.exists() {
                out.push(sock);
            }
        }
    }
    out
}

/// Each running sway's IPC socket, `/run/user/UID/sway-ipc.UID.PID.sock`.
fn sway_sockets() -> Vec<PathBuf> {
    read_dir("/run/user")
        .into_iter()
        .flat_map(read_dir)
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("sway-ipc.")))
        .collect()
}

/// Each user's session bus, `/run/user/UID/bus`, with the user and the
/// socket's inode.
fn session_buses() -> Vec<(PathBuf, u32, u64)> {
    read_dir("/run/user")
        .into_iter()
        .filter_map(|dir| {
            let uid = dir.file_name()?.to_str()?.parse().ok()?;
            let bus = dir.join("bus");
            let inode = std::fs::metadata(&bus).ok()?.ino();
            Some((bus, uid, inode))
        })
        .collect()
}

/// KWin and GNOME, told as the session's user; false when the session has
/// neither (yet), or could not be asked.
fn bus_scroll(bus: &Path, uid: u32, natural: bool) -> bool {
    let Some(runtime) = bus.parent() else { return false };
    // SAFETY: getpwuid returns a pointer into static storage or null; only
    // the gid is read from it, before any other call could reuse it.
    let gid = unsafe {
        let pw = libc::getpwuid(uid);
        if pw.is_null() { uid } else { (*pw).pw_gid }
    };
    // A session that does not answer must not hold up the rest.
    let status = Command::new("timeout")
        .args(["5", "/usr/lib/underlay/underlay-agent", "scroll", if natural { "true" } else { "false" }])
        .env_clear()
        .env("PATH", "/usr/bin")
        .env("XDG_RUNTIME_DIR", runtime)
        .env("DBUS_SESSION_BUS_ADDRESS", format!("unix:path={}", bus.display()))
        .uid(uid)
        .gid(gid)
        .status();
    let told = status.is_ok_and(|s| s.success());
    if told {
        eprintln!("natural scrolling {natural} in the desktop at {}", bus.display());
    }
    told
}

fn read_dir(dir: impl AsRef<Path>) -> Vec<PathBuf> {
    std::fs::read_dir(dir).map_or_else(|_| Vec::new(), |d| d.flatten().map(|e| e.path()).collect())
}

/// One request on a Hyprland socket, which answers and closes.
fn hyprland(sock: &Path, req: &str) -> Option<String> {
    let mut s = UnixStream::connect(sock).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(1))).ok()?;
    s.write_all(req.as_bytes()).ok()?;
    let mut out = String::new();
    s.read_to_string(&mut out).ok()?;
    Some(out)
}

fn hyprland_scroll(sock: &Path, natural: bool) {
    // "bool: true" from Lua configuration, "int: 1" from the older.
    let want = [format!("bool: {natural}"), format!("int: {}", natural as u8)];
    let options = ["input:touchpad:natural_scroll", "input:natural_scroll"];
    let set = |o: &str| {
        hyprland(sock, &format!("getoption {o}")).is_some_and(|r| r.lines().next().is_some_and(|l| want.iter().any(|w| w == l)))
    };
    if options.iter().all(|o| set(o)) {
        return;
    }
    // Lua configuration (0.55 and later) takes eval; the older keyword.
    let lua = format!("eval hl.config({{ input = {{ natural_scroll = {natural}, touchpad = {{ natural_scroll = {natural} }} }} }})");
    if hyprland(sock, &lua).as_deref() != Some("ok") {
        for o in options {
            hyprland(sock, &format!("keyword {o} {natural}"));
        }
    }
    eprintln!("natural scrolling {natural} in Hyprland at {}", sock.display());
}

/// sway's IPC: "i3-ipc", u32 length, u32 type, payload; RUN_COMMAND is 0.
fn sway_scroll(sock: &Path, natural: bool) -> bool {
    let state = if natural { "enabled" } else { "disabled" };
    let cmd = format!("input type:touchpad natural_scroll {state}; input type:pointer natural_scroll {state}");
    let mut msg = b"i3-ipc".to_vec();
    msg.extend_from_slice(&(cmd.len() as u32).to_ne_bytes());
    msg.extend_from_slice(&0u32.to_ne_bytes());
    msg.extend_from_slice(cmd.as_bytes());
    let told = UnixStream::connect(sock).and_then(|mut s| {
        s.set_read_timeout(Some(Duration::from_secs(1)))?;
        s.write_all(&msg)?;
        let mut header = [0; 14];
        s.read_exact(&mut header)
    });
    match told {
        Ok(()) => {
            eprintln!("natural scrolling {natural} in sway at {}", sock.display());
            true
        }
        Err(_) => false,
    }
}
