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
use underlay_proto::{Account, Clip, Error, Frame, Notch, Power, Prefs};
use underlay_proto::agent::{self, Msg};

pub struct Agent {
    pub path: PathBuf,
    stream: Mutex<Option<UnixStream>>,
    /// The latest notch of each scanout, for an agent that connects later.
    notches: Mutex<BTreeMap<u32, Notch>>,
    /// The Mac's latest power state, likewise.
    power: Mutex<Option<Power>>,
    /// The Mac's settings the guest follows, likewise.
    prefs: Mutex<Option<Prefs>>,
    /// The first account, until an agent has it; never logged.
    account: Mutex<Option<Account>>,
    /// The Mac's latest copy, in its chunks, likewise: the app sends it
    /// when the user comes to the guest, which at launch is before the
    /// guest has booted.
    clip: Mutex<Vec<Clip>>,
    /// The version agreed with the connected agent.
    version: Mutex<u32>,
    /// The app, for what the guest sends it (its clipboard).
    app: Mutex<Option<UnixStream>>,
    /// The Mac's localhost forwarded to the guest's ports, where asked for.
    forward: Mutex<Option<crate::forward::Forward>>,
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
            prefs: Mutex::new(None),
            account: Mutex::new(None),
            clip: Mutex::new(Vec::new()),
            version: Mutex::new(0),
            app: Mutex::new(None),
            forward: Mutex::new(None),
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
        let prefs = self.prefs.lock().unwrap().clone();
        if let Some(p) = prefs.filter(|_| version >= 5) {
            self.send(Msg::Prefs(p));
        }
        if version >= 6 {
            self.send_account();
        }
        let clip = self.clip.lock().unwrap().clone();
        for c in clip.into_iter().filter(|_| version >= 4) {
            self.send(Msg::Clip(c));
        }
        // After hello the agent sends its clipboard, for the app, that it
        // is suspended, and its listening ports.
        let gone = loop {
            match read_msg(&mut s, &mut buf) {
                Ok(Some(Msg::Clip(c))) => self.to_app(Frame::Clip(c)),
                Ok(Some(Msg::Suspended)) => {
                    log::info!("agent: the guest is suspended");
                    self.to_app(Frame::Suspended);
                }
                Ok(Some(Msg::Ports(p))) => {
                    if let Some(f) = self.forward.lock().unwrap().as_ref() {
                        f.update(&p);
                    }
                }
                Ok(Some(Msg::Bridge(b))) => self.to_app(Frame::Bridge(b)),
                Ok(Some(m)) => log::warn!("agent: ignoring {m:?}"),
                other => break other,
            }
        };
        let mut current = self.stream.lock().unwrap();
        if current.as_ref().is_some_and(|c| same(c, &s)) {
            *current = None;
        }
        log::info!("agent: disconnected");
        gone.map(|_| ())
    }

    /// Forwards the Mac's localhost to the guest's listening ports through
    /// gvproxy's API socket at `api`.
    pub fn set_forward(&self, api: PathBuf) {
        *self.forward.lock().unwrap() = Some(crate::forward::Forward::new(api));
    }

    /// Where what the guest sends the app goes: a second handle on the
    /// control socket.
    pub fn set_app(&self, s: UnixStream) {
        *self.app.lock().unwrap() = Some(s);
    }

    /// The GPU driver's compile counters, for the app's frame statistics.
    pub fn stats(&self, s: underlay_proto::Stats) {
        self.to_app(Frame::Stats(s));
    }

    /// From the daemon itself, for the app.
    pub fn to_app_bridge(&self, b: underlay_proto::Bridge) {
        self.to_app(Frame::Bridge(b));
    }

    fn to_app(&self, f: Frame) {
        let mut out = Vec::new();
        f.encode(&mut out);
        let mut app = self.app.lock().unwrap();
        if let Some(Err(e)) = app.as_mut().map(|s| s.write_all(&out)) {
            log::warn!("agent: to the app: {e}");
            *app = None;
        }
    }

    /// A chunk of the Mac's latest copy, for the guest's clipboard; kept
    /// for an agent that connects later.
    pub fn clip(&self, c: Clip) {
        {
            let mut kept = self.clip.lock().unwrap();
            if c.offset == 0 {
                kept.clear();
            }
            kept.push(c.clone());
        }
        if *self.version.lock().unwrap() >= 4 {
            self.send(Msg::Clip(c));
        }
    }

    /// From the app, for the guest's agent, as it is.
    pub fn bridge(&self, b: underlay_proto::Bridge) {
        if *self.version.lock().unwrap() >= 9 {
            self.send(Msg::Bridge(b));
        }
    }

    fn send(&self, m: Msg) -> bool {
        let mut out = Vec::new();
        m.encode(&mut out);
        let mut current = self.stream.lock().unwrap();
        match current.as_mut().map(|s| s.write_all(&out)) {
            Some(Ok(())) => true,
            Some(Err(e)) => {
                log::warn!("agent: sending {:?}: {e}", underlay_proto::agent::Msg::kind_name(&m));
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

    /// Tells the guest the Mac's settings it follows, now and on
    /// reconnecting.
    pub fn prefs(&self, p: Prefs) {
        *self.prefs.lock().unwrap() = Some(p.clone());
        if *self.version.lock().unwrap() >= 5 && self.send(Msg::Prefs(p.clone())) {
            log::info!("agent: time zone {:?}, natural scrolling {:?}", p.timezone, p.natural_scroll);
        }
    }

    /// The account to make on a new guest's first boot, sent now or when
    /// the agent connects, then forgotten.
    pub fn account(&self, a: Account) {
        *self.account.lock().unwrap() = Some(a);
        if *self.version.lock().unwrap() >= 6 {
            self.send_account();
        }
    }

    fn send_account(&self) {
        let mut account = self.account.lock().unwrap();
        if let Some(a) = account.take() {
            if self.send(Msg::Account(a.clone())) {
                log::info!("agent: gave the guest its first account, {}", a.name);
            } else {
                *account = Some(a);
            }
        }
    }

    /// The Mac is about to sleep: the guest suspends first, so its desktop
    /// locks as on a laptop whose lid closed. A guest that cannot be told
    /// counts as suspended at once.
    pub fn sleep(&self) {
        if *self.version.lock().unwrap() < 7 || !self.send(Msg::Sleep) {
            self.to_app(Frame::Suspended);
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
