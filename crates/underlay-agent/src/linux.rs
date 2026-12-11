use anyhow::{Context, Result, bail};
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{FromRawFd, OwnedFd};
use std::process::Command;
use std::sync::mpsc::{Sender, channel};
use std::time::Duration;
use underlay_proto::Error;
use underlay_proto::agent::{self, Msg};

pub fn main() {
    let (bus, rx) = channel();
    if let Err(e) = std::thread::Builder::new().name("bus".into()).spawn(move || crate::bus::serve(rx)) {
        eprintln!("starting the bus thread: {e}");
    }
    let mut supplies = crate::power::Supplies::default();
    let sessions = crate::sessions::Sessions::default();
    sessions.start();
    let follow = crate::prefs::Follow::default();
    follow.start();
    let suspend = crate::suspend::Suspend::default();
    suspend.start();
    let ports = crate::ports::Ports::default();
    ports.start();
    crate::exec::start();
    let desks = crate::desk::Desks::default();
    desks.start();
    crate::touch::start(desks.clone());
    let mut wait = Duration::from_secs(1);
    loop {
        match connect() {
            Ok(conn) => {
                wait = Duration::from_secs(1);
                match serve(conn, &bus, &mut supplies, &sessions, &follow, &suspend, &ports, &desks) {
                    Ok(()) => eprintln!("the host closed the connection"),
                    Err(e) => eprintln!("{e:#}"),
                }
            }
            // Expected while the host has nothing listening; say so once.
            Err(e) if wait == Duration::from_secs(1) => eprintln!("{e:#}; retrying"),
            Err(_) => {}
        }
        std::thread::sleep(wait);
        wait = (wait * 2).min(Duration::from_secs(10));
    }
}

fn connect() -> Result<File> {
    connect_to(agent::PORT)
}

/// A vsock connection to the host.
pub fn connect_to(port: u32) -> Result<File> {
    // SAFETY: socket(2) with constant arguments; the descriptor is owned
    // right away.
    let fd = unsafe { libc::socket(libc::AF_VSOCK, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error()).context("creating a vsock socket");
    }
    // SAFETY: fd is a new descriptor nothing else owns.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    // SAFETY: a zeroed sockaddr_vm is valid; the fields are set below.
    let mut addr: libc::sockaddr_vm = unsafe { std::mem::zeroed() };
    addr.svm_family = libc::AF_VSOCK as libc::sa_family_t;
    addr.svm_cid = libc::VMADDR_CID_HOST;
    addr.svm_port = port;
    // SAFETY: addr is a sockaddr_vm of the size passed.
    let r = unsafe {
        libc::connect(
            std::os::fd::AsRawFd::as_raw_fd(&fd),
            (&raw const addr).cast(),
            size_of::<libc::sockaddr_vm>() as libc::socklen_t,
        )
    };
    if r != 0 {
        return Err(std::io::Error::last_os_error()).context("connecting to the host");
    }
    Ok(File::from(fd))
}

fn serve(
    mut conn: File,
    bus: &Sender<underlay_proto::Notch>,
    supplies: &mut crate::power::Supplies,
    sessions: &crate::sessions::Sessions,
    follow: &crate::prefs::Follow,
    suspend: &crate::suspend::Suspend,
    ports: &crate::ports::Ports,
    desks: &crate::desk::Desks,
) -> Result<()> {
    let mut out = Vec::new();
    Msg::Hello {
        version: agent::VERSION,
    }
    .encode(&mut out);
    conn.write_all(&out)?;
    let mut buf = Vec::new();
    let version = match read_msg(&mut conn, &mut buf)? {
        // The host answers with the lower of its version and ours.
        Some(Msg::Hello { version }) if (1..=agent::VERSION).contains(&version) => version,
        Some(Msg::Hello { version }) => bail!("the host answered protocol {version}, this is {}", agent::VERSION),
        Some(m) => bail!("the host sent {m:?} before hello"),
        None => return Ok(()),
    };
    eprintln!("connected to the host, protocol {version}");
    crate::account::connected();
    // The Mac's applications the person lets Linux open, for the launcher.
    crate::macapps::sync();
    // A host before protocol 4 takes no clipboard.
    sessions.set_host(conn.try_clone().ok().filter(|_| version >= 4));
    // A host before protocol 7 does not sleep on the guest's word.
    suspend.set_host(conn.try_clone().ok().filter(|_| version >= 7));
    // A host before protocol 8 forwards no ports.
    ports.set_host(conn.try_clone().ok().filter(|_| version >= 8));
    // A host before protocol 9 carries nothing between the app and a desktop.
    desks.set_host(conn.try_clone().ok().filter(|_| version >= 9));
    crate::unlock::report(desks);
    let served = serve_messages(&mut conn, &mut buf, bus, supplies, sessions, follow, suspend, desks);
    desks.set_host(None);
    ports.set_host(None);
    sessions.set_host(None);
    suspend.set_host(None);
    served
}

fn serve_messages(
    conn: &mut File,
    buf: &mut Vec<u8>,
    bus: &Sender<underlay_proto::Notch>,
    supplies: &mut crate::power::Supplies,
    sessions: &crate::sessions::Sessions,
    follow: &crate::prefs::Follow,
    suspend: &crate::suspend::Suspend,
    desks: &crate::desk::Desks,
) -> Result<()> {
    while let Some(m) = read_msg(conn, buf)? {
        match m {
            Msg::PowerOff => power_off(),
            Msg::SetTime { unix_ns } => {
                set_time(unix_ns);
                suspend.woke();
            }
            Msg::Sleep => suspend.mac_sleeping(),
            Msg::Suspended | Msg::Ports(_) => bail!("the host sent a message that is the guest's to send"),
            Msg::Notch(n) => {
                let _ = bus.send(n);
            }
            Msg::Power(p) => supplies.update(p),
            Msg::Clip(c) => sessions.mac_copied(c),
            Msg::Prefs(p) => follow.update(p),
            Msg::Account(a) => crate::account::received(&a),
            Msg::Bridge(b) => {
                if !crate::touch::from_mac(&b) && !crate::unlock::from_mac(&b, desks) {
                    desks.mac_said(b);
                }
            }
            Msg::Hello { .. } => bail!("a second hello from the host"),
        }
    }
    Ok(())
}

/// The host is about to stop the VM: power off now, past any inhibitor,
/// as the power key would if nothing had taken it over. Inhibitors are
/// logind's, and logind refuses to override them for want of polkit, so
/// this asks systemd itself for the job `systemctl poweroff` would queue.
fn power_off() {
    eprintln!("powering off, as the host asked");
    match Command::new("systemctl")
        .args([
            "start",
            "poweroff.target",
            "--job-mode=replace-irreversibly",
            "--no-block",
        ])
        .status()
    {
        Ok(s) if s.success() => {}
        Ok(s) => eprintln!("systemctl poweroff: {s}"),
        Err(e) => eprintln!("systemctl poweroff: {e}"),
    }
}

fn set_time(unix_ns: u64) {
    let ts = libc::timespec {
        tv_sec: (unix_ns / 1_000_000_000) as libc::time_t,
        tv_nsec: (unix_ns % 1_000_000_000) as libc::c_long,
    };
    let mut before: libc::timespec = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: clock_gettime and clock_settime with valid timespecs.
    let r = unsafe {
        libc::clock_gettime(libc::CLOCK_REALTIME, &mut before);
        libc::clock_settime(libc::CLOCK_REALTIME, &ts)
    };
    if r != 0 {
        eprintln!("setting the clock: {}", std::io::Error::last_os_error());
        return;
    }
    let step = (ts.tv_sec - before.tv_sec) as f64 + (ts.tv_nsec - before.tv_nsec) as f64 / 1e9;
    if step.abs() >= 0.5 {
        eprintln!("set the clock from the host's, {step:+.1} s");
    }
}

/// Reads one message; `None` at the end of the stream.
fn read_msg(conn: &mut File, buf: &mut Vec<u8>) -> Result<Option<Msg>> {
    let mut chunk = [0u8; 256];
    loop {
        match Msg::decode(buf) {
            Ok((m, len)) => {
                buf.drain(..len);
                return Ok(Some(m));
            }
            Err(Error::Short) => {}
            Err(e) => bail!("bad message from the host: {e}"),
        }
        let n = conn.read(&mut chunk)?;
        if n == 0 {
            return Ok(None);
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}
