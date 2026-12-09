//! The agent in the guest. libkrun hands the guest's connections to vsock
//! port [`agent::PORT`] to a Unix socket listened on here; the agent
//! reconnects whenever its connection ends, so there is at most one, and
//! the newest wins.

use anyhow::{Context, Result, bail};
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use underlay_proto::{Error, Notch, Power};
use underlay_proto::agent::{self, Msg};

pub struct Agent {
    pub path: PathBuf,
    stream: Mutex<Option<UnixStream>>,
    /// The latest notch of each scanout, for an agent that connects later.
    notches: Mutex<BTreeMap<u32, Notch>>,
    /// The Mac's latest power state, likewise.
    power: Mutex<Option<Power>>,
    /// The version agreed with the connected agent.
    version: Mutex<u32>,
}

impl Agent {
    /// Listens for the agent at a path of this process's own in the
    /// temporary directory (named so the app's sweep of dead processes'
    /// sockets removes it).
    pub fn listen() -> Result<&'static Agent> {
        let path = std::env::temp_dir().join(format!("underlay-{}-agent.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).with_context(|| format!("listening at {}", path.display()))?;
        let agent: &'static Agent = Box::leak(Box::new(Agent {
            path,
            stream: Mutex::new(None),
            notches: Mutex::new(BTreeMap::new()),
            power: Mutex::new(None),
            version: Mutex::new(0),
        }));
        std::thread::Builder::new()
            .name("agent".into())
            .spawn(move || {
                for conn in listener.incoming() {
                    match conn {
                        Ok(s) => {
                            let spawned = std::thread::Builder::new().name("agent-conn".into()).spawn(move || {
                                if let Err(e) = agent.serve(s) {
                                    log::warn!("agent: {e:#}");
                                }
                            });
                            if let Err(e) = spawned {
                                log::warn!("agent: {e}");
                            }
                        }
                        Err(e) => log::warn!("agent: accept: {e}"),
                    }
                }
            })
            .context("spawning the agent thread")?;
        Ok(agent)
    }

    /// Exchanges hellos, sets the guest's clock and keeps the connection
    /// for [`Agent::send`] until the agent closes it.
    fn serve(&self, mut s: UnixStream) -> Result<()> {
        s.set_read_timeout(Some(Duration::from_secs(5)))?;
        let mut buf = Vec::new();
        let version = match read_msg(&mut s, &mut buf)? {
            Some(Msg::Hello { version }) => version,
            Some(m) => bail!("the agent sent {m:?} before hello"),
            None => return Ok(()),
        };
        if version == 0 {
            bail!("the agent sent version 0");
        }
        // The lower of the two; an older agent then hears its own version.
        let version = version.min(agent::VERSION);
        let mut out = Vec::new();
        Msg::Hello { version }.encode(&mut out);
        s.write_all(&out)?;
        s.set_read_timeout(None)?;
        log::info!("agent: connected, protocol {version}");
        *self.version.lock().unwrap() = version;
        *self.stream.lock().unwrap() = Some(s.try_clone()?);
        self.set_time();
        let notches: Vec<Notch> = self.notches.lock().unwrap().values().copied().collect();
        for n in notches.into_iter().filter(|_| version >= 2) {
            self.send(Msg::Notch(n));
        }
        let power = *self.power.lock().unwrap();
        if let Some(p) = power.filter(|_| version >= 3) {
            self.send(Msg::Power(p));
        }
        // Nothing comes from the agent after hello; reading only notices
        // that it went away.
        let gone = read_msg(&mut s, &mut buf);
        let mut current = self.stream.lock().unwrap();
        if current.as_ref().is_some_and(|c| same(c, &s)) {
            *current = None;
        }
        log::info!("agent: disconnected");
        gone.map(|_| ())
    }

    fn send(&self, m: Msg) -> bool {
        let mut out = Vec::new();
        m.encode(&mut out);
        let mut current = self.stream.lock().unwrap();
        match current.as_mut().map(|s| s.write_all(&out)) {
            Some(Ok(())) => true,
            Some(Err(e)) => {
                log::warn!("agent: sending {m:?}: {e}");
                *current = None;
                false
            }
            None => false,
        }
    }

    /// Asks the guest to power off; false if no agent is connected.
    pub fn power_off(&self) -> bool {
        self.send(Msg::PowerOff)
    }

    /// Tells the guest where a scanout's notch is, now and on reconnecting.
    pub fn notch(&self, n: Notch) {
        self.notches.lock().unwrap().insert(n.scanout, n);
        if *self.version.lock().unwrap() >= 2 && self.send(Msg::Notch(n)) {
            log::info!("agent: scanout {} notch {}x{} at {},{}", n.scanout, n.width, n.height, n.x, n.y);
        }
    }

    /// Tells the guest about the Mac's mains and battery, now and on
    /// reconnecting.
    pub fn power(&self, p: Power) {
        *self.power.lock().unwrap() = Some(p);
        if *self.version.lock().unwrap() >= 3 && self.send(Msg::Power(p)) {
            log::debug!("agent: power {p:?}");
        }
    }

    /// Sets the guest's clock to the Mac's.
    pub fn set_time(&self) {
        let unix_ns = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as u64);
        if self.send(Msg::SetTime { unix_ns }) {
            log::info!("agent: set the guest's clock");
        }
    }
}

fn same(a: &UnixStream, b: &UnixStream) -> bool {
    use std::os::fd::AsRawFd;
    let ino = |s: &UnixStream| {
        // SAFETY: fstat on a descriptor the stream owns, into a zeroed stat.
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        (unsafe { libc::fstat(s.as_raw_fd(), &mut st) } == 0).then_some((st.st_dev, st.st_ino))
    };
    ino(a).is_some() && ino(a) == ino(b)
}

/// Reads one message; `None` at the end of the stream.
fn read_msg(s: &mut UnixStream, buf: &mut Vec<u8>) -> Result<Option<Msg>> {
    let mut chunk = [0u8; 256];
    loop {
        match Msg::decode(buf) {
            Ok((m, len)) => {
                buf.drain(..len);
                return Ok(Some(m));
            }
            Err(Error::Short) => {}
            Err(e) => bail!("bad message from the agent: {e}"),
        }
        let n = s.read(&mut chunk)?;
        if n == 0 {
            return Ok(None);
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}
