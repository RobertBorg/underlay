//! `underlay-agent`: runs in the guest, as root, and does what the host asks
//! that no device can carry (see `underlay_proto::agent`): power off,
//! whatever holds the power key, set the clock after the Mac slept, and
//! keep the guest's battery the Mac's (see `power`), and share the clipboard
//! of every Wayland session with the Mac's (see `sessions`), and follow the
//! Mac's time zone and scrolling direction (see `prefs`). What a desktop
//! may want from the host (the notch) it publishes on the system bus as
//! `org.underlay.Host`.
//!
//! It connects to the host over vsock, and connects again whenever the
//! connection ends or cannot be made.

#[cfg(target_os = "linux")]
mod account;
#[cfg(target_os = "linux")]
mod bus;
#[cfg(target_os = "linux")]
mod clipboard;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
mod power;
#[cfg(target_os = "linux")]
mod prefs;
#[cfg(target_os = "linux")]
mod scroll;
#[cfg(target_os = "linux")]
mod sessions;
#[cfg(target_os = "linux")]
mod suspend;

fn main() {
    // `underlay-agent clipboard` is one session's clipboard, started by the
    // agent as that session's user.
    #[cfg(target_os = "linux")]
    match std::env::args().nth(1).as_deref() {
        Some("clipboard") => clipboard::main(),
        // One session's scrolling direction, as that session's user.
        Some("scroll") => scroll::main(),
        // In place of the sleep systemd-suspend.service would do.
        Some("suspend") => suspend::main(),
        _ => linux::main(),
    }
    #[cfg(not(target_os = "linux"))]
    {
        eprintln!("underlay-agent runs in the guest, on Linux");
        std::process::exit(1);
    }
}
