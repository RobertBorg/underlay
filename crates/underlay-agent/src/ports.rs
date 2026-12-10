//! The guest's listening TCP ports, for the host to forward the Mac's
//! localhost to: a server started in Linux answers at `localhost:PORT` in
//! the Mac's browser with nothing to set up.
//!
//! Found by reading `/proc/net/tcp` and `tcp6` every second. A program that
//! listens on every address is reached at the guest's own; one that listens
//! on the guest's localhost alone (most development servers) is not, so the
//! agent relays for it, from a port of its own at the guest's address.
//! Ports below 1024 stay in the guest: the Mac would not let the app have
//! them.

use std::collections::{BTreeSet, HashMap};
use std::fs::File;
use std::io::Write;
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream, UdpSocket};
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use underlay_proto::agent::{self, Msg};

const SCAN: Duration = Duration::from_secs(1);
/// More than this many are not a developer's servers.
const MOST: usize = 128;

/// Ports the system itself listens on, which are nobody's server: name
/// resolution on the local network (systemd-resolved's LLMNR).
const QUIET: [u16; 1] = [5355];

struct Relay {
    addr: Ipv4Addr,
    port: u16,
    stop: Arc<AtomicBool>,
}

#[derive(Default)]
struct Inner {
    host: Option<File>,
    sent: Option<agent::Ports>,
    relays: HashMap<u16, Relay>,
}

#[derive(Clone, Default)]
pub struct Ports(Arc<Mutex<Inner>>);

impl Ports {
    pub fn start(&self) {
        let me = self.clone();
        let spawned = std::thread::Builder::new().name("ports".into()).spawn(move || {
            loop {
                me.scan();
                std::thread::sleep(SCAN);
            }
        });
        if let Err(e) = spawned {
            eprintln!("starting the ports thread: {e}");
        }
    }

    /// The host, while connected; a new one is told everything.
    pub fn set_host(&self, host: Option<File>) {
        let mut inner = self.0.lock().unwrap();
        inner.host = host;
        inner.sent = None;
    }

    fn scan(&self) {
        let Some(addr) = address() else { return };
        let (any, local) = listeners();
        let mut inner = self.0.lock().unwrap();
        // Relays for what listens on localhost alone, and none for what
        // no longer does.
        inner.relays.retain(|port, r| {
            let keep = r.addr == addr && local.contains(port) && !any.contains(port);
            if !keep {
                r.stop.store(true, Ordering::Relaxed);
            }
            keep
        });
        for &port in local.difference(&any) {
            if !inner.relays.contains_key(&port) && inner.relays.len() < MOST {
                match relay(addr, port) {
                    Ok(r) => drop(inner.relays.insert(port, r)),
                    Err(e) => eprintln!("relaying port {port}: {e}"),
                }
            }
        }
        let mut ports: Vec<(u16, u16)> = any.iter().map(|&p| (p, p)).collect();
        ports.extend(inner.relays.iter().map(|(&p, r)| (p, r.port)));
        ports.sort_unstable();
        ports.truncate(MOST);
        let now = agent::Ports {
            addr: addr.octets(),
            ports,
        };
        if inner.sent.as_ref() == Some(&now) {
            return;
        }
        let mut out = Vec::new();
        Msg::Ports(now.clone()).encode(&mut out);
        if let Some(Err(e)) = inner.host.as_mut().map(|h| h.write_all(&out)) {
            eprintln!("telling the host the ports: {e}");
            inner.host = None;
            return;
        }
        if inner.host.is_some() {
            inner.sent = Some(now);
        }
    }
}

/// The guest's address on the way out, which is where the host reaches it.
fn address() -> Option<Ipv4Addr> {
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    // Nothing is sent: connecting a datagram socket only picks the route.
    s.connect("192.0.2.1:9").ok()?;
    match s.local_addr().ok()?.ip() {
        std::net::IpAddr::V4(a) if !a.is_loopback() && !a.is_unspecified() => Some(a),
        _ => None,
    }
}

/// The ports listened on at every address, and at localhost.
fn listeners() -> (BTreeSet<u16>, BTreeSet<u16>) {
    let (mut any, mut local) = (BTreeSet::new(), BTreeSet::new());
    for file in ["/proc/net/tcp", "/proc/net/tcp6"] {
        let Ok(text) = std::fs::read_to_string(file) else { continue };
        for line in text.lines().skip(1) {
            let mut f = line.split_ascii_whitespace();
            let (Some(at), Some(state)) = (f.nth(1), f.nth(1)) else { continue };
            // TCP_LISTEN.
            if state != "0A" {
                continue;
            }
            let Some((ip, port)) = at.split_once(':') else { continue };
            let Ok(port) = u16::from_str_radix(port, 16) else { continue };
            if port < 1024 || QUIET.contains(&port) {
                continue;
            }
            match scope(ip) {
                Some(Scope::Any) => drop(any.insert(port)),
                Some(Scope::Local) => drop(local.insert(port)),
                None => {}
            }
        }
    }
    (any, local)
}

enum Scope {
    Any,
    Local,
}

/// An address as /proc/net/tcp writes it: 32-bit words in hexadecimal, each
/// as the machine holds it.
fn scope(ip: &str) -> Option<Scope> {
    let words: Vec<[u8; 4]> = ip
        .as_bytes()
        .chunks(8)
        .map(|c| Some(u32::from_str_radix(std::str::from_utf8(c).ok()?, 16).ok()?.to_ne_bytes()))
        .collect::<Option<_>>()?;
    let v4 = |w: [u8; 4]| match w {
        [0, 0, 0, 0] => Some(Scope::Any),
        [127, ..] => Some(Scope::Local),
        _ => None,
    };
    match words[..] {
        [w] => v4(w),
        [[0, 0, 0, 0], [0, 0, 0, 0], [0, 0, 0, 0], [0, 0, 0, 0]] => Some(Scope::Any),
        [[0, 0, 0, 0], [0, 0, 0, 0], [0, 0, 0, 0], [0, 0, 0, 1]] => Some(Scope::Local),
        // An IPv4 address in IPv6's clothes.
        [[0, 0, 0, 0], [0, 0, 0, 0], [0, 0, 0xff, 0xff], w] => v4(w),
        _ => None,
    }
}

/// Listens at the guest's address, on a port the system picks, and passes
/// each connection to `port` on localhost.
fn relay(addr: Ipv4Addr, port: u16) -> std::io::Result<Relay> {
    let listener = TcpListener::bind((addr, 0))?;
    let at = listener.local_addr()?.port();
    let stop = Arc::new(AtomicBool::new(false));
    let stopped = stop.clone();
    std::thread::Builder::new().name(format!("relay-{port}")).spawn(move || {
        while !stopped.load(Ordering::Relaxed) {
            let mut fd = libc::pollfd {
                fd: listener.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: one pollfd, for a descriptor the listener owns.
            if unsafe { libc::poll(&mut fd, 1, 500) } <= 0 {
                continue;
            }
            let Ok((from, _)) = listener.accept() else { continue };
            let _ = std::thread::Builder::new().name(format!("relay-{port}")).spawn(move || pass(from, port));
        }
    })?;
    Ok(Relay { addr, port: at, stop })
}

fn pass(from: TcpStream, port: u16) {
    let to = TcpStream::connect(("127.0.0.1", port)).or_else(|_| TcpStream::connect(("::1", port)));
    let Ok(to) = to else { return };
    let (Ok(mut from2), Ok(mut to2)) = (from.try_clone(), to.try_clone()) else { return };
    let (mut from, mut to) = (from, to);
    let back = std::thread::spawn(move || {
        let _ = std::io::copy(&mut to2, &mut from2);
        let _ = from2.shutdown(Shutdown::Write);
    });
    let _ = std::io::copy(&mut from, &mut to);
    let _ = to.shutdown(Shutdown::Write);
    let _ = back.join();
}
