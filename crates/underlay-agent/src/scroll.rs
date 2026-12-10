//! `underlay-agent scroll true|false`: the Mac's scrolling direction for the
//! desktops that keep it behind the session bus, run by the agent as the
//! session's user (see `prefs`).
//!
//! KWin has an object per input device with a `naturalScroll` property,
//! which it also writes to the user's configuration; GNOME keeps it in
//! GSettings, for touchpads and mice apart. Exits 0 when a desktop was
//! told, 3 when the session has neither.

use std::process::Command;
use zbus::blocking::{Connection, Proxy};

const NEITHER: i32 = 3;

pub fn main() -> ! {
    let natural = std::env::args().nth(2).as_deref() == Some("true");
    let code = match run(natural) {
        Ok(true) => 0,
        Ok(false) => NEITHER,
        Err(e) => {
            eprintln!("scrolling: {e}");
            1
        }
    };
    std::process::exit(code)
}

fn run(natural: bool) -> zbus::Result<bool> {
    let bus = Connection::session()?;
    let dbus = Proxy::new(&bus, "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus")?;
    let has = |name: &str| dbus.call::<_, _, bool>("NameHasOwner", &(name,));
    let mut told = false;
    if has("org.kde.KWin")? {
        kwin(&bus, natural)?;
        told = true;
    }
    if has("org.gnome.Shell")? {
        for device in ["touchpad", "mouse"] {
            let schema = format!("org.gnome.desktop.peripherals.{device}");
            let _ = Command::new("gsettings")
                .args(["set", &schema, "natural-scroll", if natural { "true" } else { "false" }])
                .status();
        }
        told = true;
    }
    Ok(told)
}

fn kwin(bus: &Connection, natural: bool) -> zbus::Result<()> {
    const ROOT: &str = "/org/kde/KWin/InputDevice";
    let manager = Proxy::new(bus, "org.kde.KWin", ROOT, "org.kde.KWin.InputDeviceManager")?;
    for name in manager.get_property::<Vec<String>>("devicesSysNames")? {
        let device = Proxy::new(bus, "org.kde.KWin", format!("{ROOT}/{name}"), "org.kde.KWin.InputDevice")?;
        if device.get_property::<bool>("supportsNaturalScroll").unwrap_or(false)
            && device.get_property::<bool>("naturalScroll").ok() != Some(natural)
        {
            device.set_property("naturalScroll", natural).map_err(zbus::Error::from)?;
        }
    }
    Ok(())
}
