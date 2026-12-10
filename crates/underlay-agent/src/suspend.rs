//! Sleep. The guest has no sleep of its own: when the Mac sleeps its vCPUs
//! stop, and they run again when it wakes. But a desktop expects the steps
//! around a suspend: logind tells lockers and idle daemons to prepare, the
//! machine sleeps, and on resume they ask for the password. So suspending
//! stays logind's, and only the sleep itself is replaced: underlay-guest
//! makes `systemd-suspend.service` run `underlay-agent suspend`, which asks
//! this agent, over a socket in /run, to tell the host the guest is
//! suspended, and returns when the host says the Mac woke (it sets the
//! clock then).
//!
//! Both directions end there. `systemctl suspend`, or an idle daemon's,
//! reaches the host as [`Msg::Suspended`] and the app puts the Mac to
//! sleep. The Mac going to sleep by itself (the lid, the menu) arrives as
//! [`Msg::Sleep`]; the agent asks logind to suspend, and the same
//! [`Msg::Suspended`] lets the Mac go on.

use std::fs::File;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use underlay_proto::agent::Msg;

const SOCKET: &str = "/run/underlay/suspend.sock";

#[derive(Default)]
struct Inner {
    host: Option<File>,
    /// `underlay-agent suspend` processes waiting for the Mac to wake.
    waiting: Vec<UnixStream>,
}

#[derive(Clone, Default)]
pub struct Suspend(Arc<Mutex<Inner>>);

impl Suspend {
    pub fn start(&self) {
        let _ = std::fs::create_dir_all("/run/underlay");
        let _ = std::fs::remove_file(SOCKET);
        let listener = match UnixListener::bind(SOCKET) {
            Ok(l) => l,
            Err(e) => return eprintln!("listening on {SOCKET}: {e}"),
        };
        let _ = std::fs::set_permissions(SOCKET, std::fs::Permissions::from_mode(0o600));
        let me = self.clone();
        let spawned = std::thread::Builder::new().name("suspend".into()).spawn(move || {
            for s in listener.incoming().flatten() {
                me.suspended(s);
            }
        });
        if let Err(e) = spawned {
            eprintln!("starting the suspend thread: {e}");
        }
    }

    pub fn set_host(&self, host: Option<File>) {
        let mut inner = self.0.lock().unwrap();
        inner.host = host;
        if inner.host.is_none() {
            // Nobody is left to say the Mac woke.
            inner.waiting.clear();
        }
    }

    /// systemd reached the sleep itself: tell the host, and keep the
    /// caller waiting. Without a host it returns at once.
    fn suspended(&self, caller: UnixStream) {
        let mut inner = self.0.lock().unwrap();
        if tell(&mut inner.host) {
            eprintln!("suspended; waiting for the Mac to wake");
            inner.waiting.push(caller);
        } else {
            eprintln!("no host to sleep; the suspend ends at once");
        }
    }

    /// The Mac woke (the host set the clock): suspends end.
    pub fn woke(&self) {
        let mut inner = self.0.lock().unwrap();
        if !inner.waiting.is_empty() {
            eprintln!("the Mac woke; resuming");
            inner.waiting.clear();
        }
    }

    /// The Mac is about to sleep: suspend as the desktop sees it. If
    /// logind will not (an inhibitor, sleep turned off), the Mac is not
    /// kept waiting.
    pub fn mac_sleeping(&self) {
        let me = self.clone();
        let _ = std::thread::Builder::new().name("mac-sleeping".into()).spawn(move || {
            let asked = Command::new("systemctl").args(["suspend", "--no-block"]).status();
            if !asked.is_ok_and(|s| s.success()) {
                eprintln!("the Mac is sleeping and systemd would not suspend; letting it go");
                tell(&mut me.0.lock().unwrap().host);
            }
        });
    }
}

fn tell(host: &mut Option<File>) -> bool {
    let mut out = Vec::new();
    Msg::Suspended.encode(&mut out);
    match host.as_mut().map(|h| h.write_all(&out)) {
        Some(Ok(())) => true,
        Some(Err(e)) => {
            eprintln!("telling the host of the suspend: {e}");
            *host = None;
            false
        }
        None => false,
    }
}

/// `underlay-agent suspend`, in place of systemd-sleep: returns when the
/// Mac has slept and woken, or at once when there is no agent or host. The
/// guest's clocks stop while the Mac sleeps, so the two minutes are time
/// awake, waiting for a sleep that did not come.
pub fn main() {
    let Ok(mut s) = UnixStream::connect(SOCKET) else {
        eprintln!("no agent at {SOCKET}; nothing sleeps");
        return;
    };
    let _ = s.set_read_timeout(Some(Duration::from_secs(120)));
    let _ = s.read(&mut [0u8; 1]);
}
