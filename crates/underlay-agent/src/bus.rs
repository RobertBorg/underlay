//! `org.underlay.Host` on the system bus: what the host tells the agent that
//! a desktop may want and Linux has no device for. For now the notch.
//!
//!   service   org.underlay.Host
//!   object    /org/underlay/Host
//!   interface org.underlay.Host1
//!     property Notches a(uuuuu), read, emits PropertiesChanged
//!
//! Each notch is (scanout, x, y, width, height) in that scanout's pixels,
//! origin top left; scanout n is the output the guest calls Virtual-(n+1).
//! A screen without a notch is left out. Read it with
//!
//!   busctl get-property org.underlay.Host /org/underlay/Host \
//!       org.underlay.Host1 Notches
//!
//! The bus is a nicety: power-off and the clock never wait for it, and the
//! service comes back, with what it had, at the next update after the bus
//! restarts.

use std::collections::BTreeMap;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use underlay_proto::Notch;
use zbus::blocking::connection::Builder;
use zbus::interface;

const NAME: &str = "org.underlay.Host";
const PATH: &str = "/org/underlay/Host";

struct Host {
    notches: BTreeMap<u32, Notch>,
}

#[interface(name = "org.underlay.Host1")]
impl Host {
    /// (scanout, x, y, width, height) of each screen's notch, in the
    /// scanout's pixels, origin top left.
    #[zbus(property)]
    fn notches(&self) -> Vec<(u32, u32, u32, u32, u32)> {
        self.notches
            .values()
            .filter(|n| n.width > 0 && n.height > 0)
            .map(|n| (n.scanout, n.x, n.y, n.width, n.height))
            .collect()
    }
}

/// Serves the bus until the process ends, taking updates from `rx`.
pub fn serve(rx: Receiver<Notch>) {
    let mut notches = BTreeMap::new();
    let mut said = false;
    loop {
        let conn = Builder::system()
            .and_then(|b| b.name(NAME))
            .and_then(|b| b.serve_at(PATH, Host { notches: notches.clone() }))
            .and_then(|b| b.build());
        let conn = match conn {
            Ok(c) => {
                eprintln!("serving {NAME} on the system bus");
                said = false;
                c
            }
            Err(e) => {
                if !said {
                    eprintln!("the system bus: {e}; retrying");
                    said = true;
                }
                // Keep up with updates while there is no bus.
                while let Ok(n) = rx.recv_timeout(Duration::from_secs(5)) {
                    notches.insert(n.scanout, n);
                }
                continue;
            }
        };
        // A bus that went away shows up as the next update failing.
        loop {
            let Ok(n) = rx.recv() else { return };
            notches.insert(n.scanout, n);
            if let Err(e) = publish(&conn, n) {
                eprintln!("{NAME}: {e}");
                break;
            }
        }
    }
}

fn publish(conn: &zbus::blocking::Connection, n: Notch) -> zbus::Result<()> {
    let iface = conn.object_server().interface::<_, Host>(PATH)?;
    iface.get_mut().notches.insert(n.scanout, n);
    zbus::block_on(iface.get().notches_changed(iface.signal_emitter()))
}
