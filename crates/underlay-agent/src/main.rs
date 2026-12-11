//! `underlay-agent`: runs in the guest, as root, and does what the host asks
//! that no device can carry (see `underlay_proto::agent`): power off,
//! whatever holds the power key, set the clock after the Mac slept, and
//! keep the guest's battery the Mac's (see `power`), and share the clipboard
//! of every Wayland session with the Mac's (see `sessions`), and follow the
//! Mac's time zone and scrolling direction (see `prefs`), and tell the host
//! which ports are listened on (see `ports`), and run the commands the
//! Mac's `underlay` asks for (see `exec`). What a desktop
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
mod desk;
#[cfg(target_os = "linux")]
mod exec;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
mod macapps;
#[cfg(target_os = "linux")]
mod open;
#[cfg(target_os = "linux")]
mod ports;
#[cfg(target_os = "linux")]
mod power;
#[cfg(target_os = "linux")]
mod prefs;
#[cfg(target_os = "linux")]
mod scroll;
#[cfg(target_os = "linux")]
mod sessions;
#[cfg(target_os = "linux")]
mod touch;
#[cfg(target_os = "linux")]
mod unlock;
#[cfg(target_os = "linux")]
mod suspend;

fn main() {
    // `underlay-agent clipboard` is one session's clipboard, started by the
    // agent as that session's user.
    #[cfg(target_os = "linux")]
    let args: Vec<String> = std::env::args().collect();
    // As `mac-open`, a link to this program: the guest's command that has
    // the Mac open something.
    #[cfg(target_os = "linux")]
    if args.first().is_some_and(|a| a.ends_with("mac-open")) {
        open::main(&args[1..]);
    }
    #[cfg(target_os = "linux")]
    match args.get(1).map(String::as_str) {
        Some("clipboard") => clipboard::main(),
        // One session's notices and its player for what plays on the Mac.
        Some("desk") => desk::main(),
        // Run by PAM: the Mac's Touch ID in place of typing the password.
        Some("touch") => touch::main(),
        // From the initramfs: the Mac's key for an encrypted disk.
        Some("unlock") => unlock::main(&args[2..]),
        // What the app's "Encrypt" does, by hand.
        Some("disk-prepare") => match unlock::prepare(args.get(2).map(String::as_str).unwrap_or("")) {
            Ok(()) => println!("the next start encrypts the disk"),
            Err(e) => {
                eprintln!("underlay-agent: {e}");
                std::process::exit(1);
            }
        },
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
