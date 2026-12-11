//! What a desktop session and the Mac share beyond the clipboard, for every
//! session, whatever desktop it runs. The agent is root, outside any
//! session; for each user's session bus that has a compositor beside it,
//! it starts `underlay-agent desk` as that user, which:
//!
//! - hears every notice a program posts (`org.freedesktop.Notifications`,
//!   by monitoring the bus: the desktop's own notification server keeps the
//!   name and shows them as before) and sends it on, for the Mac to show
//!   while Linux is out of sight;
//! - is a media player on the bus, `org.mpris.MediaPlayer2.underlay`, for
//!   what plays on the Mac: any desktop's media keys, panel or `playerctl`
//!   shows it and drives it. It is there only while the Mac has something
//!   playing or paused.
//!
//! Both travel as [`Bridge`] messages, which the host only carries to the
//! app: `notice` (application, summary, body) and `media-cmd` (play, pause,
//! playpause, next, previous, stop) go up; `media` (state, title, artist,
//! album, length and position in microseconds, the Mac application's name)
//! comes down.

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Write};
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use underlay_proto::agent::Msg;
use underlay_proto::{Bridge, Error};

const SCAN: Duration = Duration::from_secs(2);
const RESTART: Duration = Duration::from_secs(10);

struct Helper {
    child: Child,
    stdin: ChildStdin,
}

#[derive(Default)]
struct Inner {
    helpers: HashMap<u32, Helper>,
    started: HashMap<u32, Instant>,
    /// The latest of each topic from the Mac, for helpers that start later.
    latest: HashMap<String, Bridge>,
    host: Option<File>,
}

/// The agent's side: a helper for each session, and the way to the host.
#[derive(Clone, Default)]
pub struct Desks(Arc<Mutex<Inner>>);

impl Desks {
    pub fn start(&self) {
        let me = self.clone();
        let spawned = std::thread::Builder::new().name("desks".into()).spawn(move || {
            loop {
                me.scan();
                std::thread::sleep(SCAN);
            }
        });
        if let Err(e) = spawned {
            eprintln!("starting the desks thread: {e}");
        }
    }

    /// The host, while connected; `ready` asks the app for what it has.
    pub fn set_host(&self, host: Option<File>) {
        let mut inner = self.0.lock().unwrap();
        inner.host = host;
        if inner.host.is_some() {
            drop(inner);
            self.to_host(Bridge::new("ready", Vec::new()));
        }
    }

    /// From the Mac: to every session, and kept for the next.
    pub fn mac_said(&self, b: Bridge) {
        let mut out = Vec::new();
        Msg::Bridge(b.clone()).encode(&mut out);
        let mut inner = self.0.lock().unwrap();
        inner.latest.insert(b.topic.clone(), b);
        inner.helpers.retain(|_, h| h.stdin.write_all(&out).is_ok());
    }

    /// To the app, from the agent itself. False with no host to carry it.
    pub fn send(&self, b: Bridge) -> bool {
        self.to_host(b)
    }

    fn to_host(&self, b: Bridge) -> bool {
        let mut out = Vec::new();
        Msg::Bridge(b).encode(&mut out);
        let mut inner = self.0.lock().unwrap();
        match inner.host.as_mut().map(|h| h.write_all(&out)) {
            Some(Ok(())) => true,
            Some(Err(e)) => {
                eprintln!("desk: to the host: {e}");
                inner.host = None;
                false
            }
            None => false,
        }
    }

    fn scan(&self) {
        let users = graphical_users();
        let mut inner = self.0.lock().unwrap();
        inner.helpers.retain(|uid, h| {
            let alive = matches!(h.child.try_wait(), Ok(None));
            if alive && !users.contains(uid) {
                let _ = h.child.kill();
                let _ = h.child.wait();
                return false;
            }
            if !alive {
                let _ = h.child.wait();
            }
            alive
        });
        for uid in users {
            if inner.helpers.contains_key(&uid) || inner.started.get(&uid).is_some_and(|t| t.elapsed() < RESTART) {
                continue;
            }
            inner.started.insert(uid, Instant::now());
            match self.spawn(uid) {
                Ok(mut h) => {
                    let mut out = Vec::new();
                    for b in inner.latest.values() {
                        Msg::Bridge(b.clone()).encode(&mut out);
                    }
                    if h.stdin.write_all(&out).is_ok() {
                        eprintln!("desk: with the session of user {uid}");
                        inner.helpers.insert(uid, h);
                    }
                }
                Err(e) => eprintln!("desk of user {uid}: {e}"),
            }
        }
    }

    fn spawn(&self, uid: u32) -> std::io::Result<Helper> {
        let runtime = format!("/run/user/{uid}");
        // SAFETY: getpwuid returns a pointer into static storage or null;
        // only gid is read from it, before any other call could reuse it.
        let gid = unsafe {
            let pw = libc::getpwuid(uid);
            if pw.is_null() { uid } else { (*pw).pw_gid }
        };
        let mut child = Command::new("/proc/self/exe")
            .arg("desk")
            .env_clear()
            .env("PATH", "/usr/bin")
            .env("XDG_RUNTIME_DIR", &runtime)
            .env("DBUS_SESSION_BUS_ADDRESS", format!("unix:path={runtime}/bus"))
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
            let mut chunk = [0u8; 16 * 1024];
            while let Ok(n) = stdout.read(&mut chunk) {
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..n]);
                loop {
                    match Msg::decode(&buf) {
                        Ok((m, len)) => {
                            buf.drain(..len);
                            // Only what a session may say to the Mac.
                            if let Msg::Bridge(b) = m
                                && matches!(b.topic.as_str(), "notice" | "media-cmd")
                            {
                                me.to_host(b);
                            }
                        }
                        Err(Error::Short) => break,
                        Err(e) => {
                            eprintln!("desk helper: {e}");
                            return;
                        }
                    }
                }
            }
        });
        Ok(Helper { child, stdin })
    }
}

/// Users with a session bus and a Wayland compositor beside it.
fn graphical_users() -> Vec<u32> {
    let mut found = Vec::new();
    let Ok(users) = std::fs::read_dir("/run/user") else { return found };
    for user in users.flatten() {
        let dir: PathBuf = user.path();
        let Ok(meta) = std::fs::metadata(&dir) else { continue };
        if meta.uid() == 0 || !dir.join("bus").exists() || !has_compositor(&dir) {
            continue;
        }
        found.push(meta.uid());
    }
    found
}

fn has_compositor(runtime: &Path) -> bool {
    std::fs::read_dir(runtime).is_ok_and(|d| {
        d.flatten().any(|e| {
            let name = e.file_name();
            let name = name.to_string_lossy();
            name.starts_with("wayland-") && !name.ends_with(".lock")
        })
    })
}

// The helper, as the session's user.

use std::sync::mpsc::{Sender, channel};
use zbus::blocking::Connection;
use zbus::interface;
use zbus::zvariant::{ObjectPath, OwnedValue, Value};

const PLAYER_NAME: &str = "org.mpris.MediaPlayer2.underlay";
const PLAYER_PATH: &str = "/org/mpris/MediaPlayer2";
const PLAYER_IFACE: &str = "org.mpris.MediaPlayer2.Player";

/// What plays on the Mac, as the app last said.
#[derive(Clone, Default, PartialEq)]
struct Media {
    playing: bool,
    title: String,
    artist: String,
    album: String,
    length_us: i64,
    position_us: i64,
    app: String,
    /// When `position_us` was true.
    at: Option<Instant>,
}

impl Media {
    fn from(b: &Bridge) -> Option<Media> {
        let f = b.fields();
        let state = *f.first()?;
        if state != "playing" && state != "paused" {
            return None;
        }
        let text = |i: usize| f.get(i).copied().unwrap_or("").to_string();
        let number = |i: usize| f.get(i).and_then(|s| s.parse::<i64>().ok()).unwrap_or(0).max(0);
        Some(Media {
            playing: state == "playing",
            title: text(1),
            artist: text(2),
            album: text(3),
            length_us: number(4),
            position_us: number(5),
            app: text(6),
            at: Some(Instant::now()),
        })
    }

    fn position(&self) -> i64 {
        let moved = match (self.playing, self.at) {
            (true, Some(at)) => at.elapsed().as_micros() as i64,
            _ => 0,
        };
        let p = self.position_us + moved;
        if self.length_us > 0 { p.min(self.length_us) } else { p }
    }

    fn status(&self) -> &'static str {
        if self.playing { "Playing" } else { "Paused" }
    }

    fn metadata(&self) -> HashMap<String, OwnedValue> {
        let mut m: HashMap<String, Value> = HashMap::new();
        let track = ObjectPath::from_static_str_unchecked("/org/underlay/mac/track");
        m.insert("mpris:trackid".into(), Value::from(track));
        m.insert("xesam:title".into(), Value::from(self.title.clone()));
        if !self.artist.is_empty() {
            m.insert("xesam:artist".into(), Value::from(vec![self.artist.clone()]));
        }
        if !self.album.is_empty() {
            m.insert("xesam:album".into(), Value::from(self.album.clone()));
        }
        if self.length_us > 0 {
            m.insert("mpris:length".into(), Value::from(self.length_us));
        }
        m.into_iter().filter_map(|(k, v)| Some((k, OwnedValue::try_from(v).ok()?))).collect()
    }
}

type Shared = Arc<Mutex<Media>>;

struct Root {
    media: Shared,
}

#[interface(name = "org.mpris.MediaPlayer2")]
impl Root {
    fn raise(&self) {}
    fn quit(&self) {}
    #[zbus(property)]
    fn can_quit(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn can_raise(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn has_track_list(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn identity(&self) -> String {
        let app = self.media.lock().unwrap().app.clone();
        if app.is_empty() { "The Mac".to_string() } else { format!("{app} on the Mac") }
    }
    #[zbus(property)]
    fn supported_uri_schemes(&self) -> Vec<String> {
        Vec::new()
    }
    #[zbus(property)]
    fn supported_mime_types(&self) -> Vec<String> {
        Vec::new()
    }
}

struct Player {
    media: Shared,
    up: Sender<&'static str>,
}

#[interface(name = "org.mpris.MediaPlayer2.Player")]
impl Player {
    fn next(&self) {
        let _ = self.up.send("next");
    }
    fn previous(&self) {
        let _ = self.up.send("previous");
    }
    fn pause(&self) {
        let _ = self.up.send("pause");
    }
    fn play_pause(&self) {
        let _ = self.up.send("playpause");
    }
    fn stop(&self) {
        let _ = self.up.send("stop");
    }
    fn play(&self) {
        let _ = self.up.send("play");
    }
    fn seek(&self, _offset: i64) {}
    fn set_position(&self, _track: ObjectPath<'_>, _position: i64) {}
    fn open_uri(&self, _uri: &str) {}

    #[zbus(property)]
    fn playback_status(&self) -> String {
        self.media.lock().unwrap().status().to_string()
    }
    #[zbus(property)]
    fn rate(&self) -> f64 {
        1.0
    }
    #[zbus(property)]
    fn metadata(&self) -> HashMap<String, OwnedValue> {
        self.media.lock().unwrap().metadata()
    }
    #[zbus(property)]
    fn volume(&self) -> f64 {
        1.0
    }
    #[zbus(property(emits_changed_signal = "false"))]
    fn position(&self) -> i64 {
        self.media.lock().unwrap().position()
    }
    #[zbus(property)]
    fn minimum_rate(&self) -> f64 {
        1.0
    }
    #[zbus(property)]
    fn maximum_rate(&self) -> f64 {
        1.0
    }
    #[zbus(property)]
    fn can_go_next(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn can_go_previous(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn can_play(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn can_pause(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn can_seek(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn can_control(&self) -> bool {
        true
    }
}

fn say(b: Bridge) {
    let mut out = Vec::new();
    Msg::Bridge(b).encode(&mut out);
    let mut stdout = std::io::stdout().lock();
    if stdout.write_all(&out).and_then(|()| stdout.flush()).is_err() {
        // The agent is gone; so is the reason to run.
        std::process::exit(0);
    }
}

/// Hears each `Notify` call on the session bus and passes it up.
fn notices() -> zbus::Result<()> {
    let conn = Connection::session()?;
    let rules = ["type='method_call',interface='org.freedesktop.Notifications',member='Notify',path='/org/freedesktop/Notifications'"];
    conn.call_method(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        Some("org.freedesktop.DBus.Monitoring"),
        "BecomeMonitor",
        &(&rules[..], 0u32),
    )?;
    type Notify = (String, u32, String, String, String, Vec<String>, HashMap<String, OwnedValue>, i32);
    for message in zbus::blocking::MessageIterator::from(conn) {
        let message = message?;
        if message.header().member().map(|m| m.as_str()) != Some("Notify") {
            continue;
        }
        let Ok((app, _, _, summary, body, _, hints, _)) = message.body().deserialize::<Notify>() else { continue };
        // What says of itself that it is not worth keeping is not worth
        // carrying to another screen either (a volume bar, say).
        let transient = hints.get("transient").is_some_and(|v| bool::try_from(v).unwrap_or(false));
        if transient || (summary.is_empty() && body.is_empty()) {
            continue;
        }
        let clip = |s: &str, n: usize| s.chars().filter(|c| *c != '\0').take(n).collect::<String>();
        say(Bridge::new("notice", format!("{}\0{}\0{}", clip(&app, 64), clip(&summary, 200), clip(&body, 600))));
    }
    Ok(())
}

fn changed(conn: &Connection, media: &Media) -> zbus::Result<()> {
    let mut props: HashMap<&str, Value> = HashMap::new();
    props.insert("PlaybackStatus", Value::from(media.status()));
    props.insert("Metadata", Value::from(media.metadata()));
    conn.emit_signal(
        None::<&str>,
        PLAYER_PATH,
        "org.freedesktop.DBus.Properties",
        "PropertiesChanged",
        &(PLAYER_IFACE, props, Vec::<&str>::new()),
    )
}

/// The player on the bus, following what the agent hands in on stdin.
fn player() -> zbus::Result<()> {
    let media: Shared = Arc::default();
    let (up, commands) = channel::<&'static str>();
    std::thread::spawn(move || {
        for command in commands {
            say(Bridge::new("media-cmd", command));
        }
    });
    let conn = zbus::blocking::connection::Builder::session()?
        .serve_at(PLAYER_PATH, Root { media: media.clone() })?
        .serve_at(PLAYER_PATH, Player { media: media.clone(), up })?
        .build()?;
    let mut named = false;
    let mut stdin = std::io::stdin().lock();
    let mut buf = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    loop {
        let n = stdin.read(&mut chunk).unwrap_or(0);
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&chunk[..n]);
        loop {
            let b = match Msg::decode(&buf) {
                Ok((m, len)) => {
                    buf.drain(..len);
                    let Msg::Bridge(b) = m else { continue };
                    b
                }
                Err(Error::Short) => break,
                Err(_) => return Ok(()),
            };
            if b.topic != "media" {
                continue;
            }
            match Media::from(&b) {
                Some(now) => {
                    *media.lock().unwrap() = now.clone();
                    if !named {
                        conn.request_name(PLAYER_NAME)?;
                        named = true;
                    }
                    changed(&conn, &now)?;
                }
                None if named => {
                    conn.release_name(PLAYER_NAME)?;
                    named = false;
                    *media.lock().unwrap() = Media::default();
                }
                None => {}
            }
        }
    }
}

pub fn main() -> ! {
    std::thread::spawn(|| {
        if let Err(e) = notices() {
            eprintln!("desk: notices: {e}");
        }
    });
    let code = match player() {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("desk: the player: {e}");
            1
        }
    };
    std::process::exit(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_reads_the_macs_fields() {
        let b = Bridge::new("media", "playing\0Song\0Band\0Album\0200000000\05000000\0Spotify");
        let m = Media::from(&b).unwrap();
        assert!(m.playing && m.title == "Song" && m.artist == "Band" && m.length_us == 200_000_000);
        assert!(m.position() >= 5_000_000 && m.position() <= 200_000_000);
        assert_eq!(m.status(), "Playing");
        assert!(m.metadata().contains_key("xesam:artist"));
        assert!(Media::from(&Bridge::new("media", "none")).is_none());
        assert!(Media::from(&Bridge::new("media", "")).is_none());
    }
}
