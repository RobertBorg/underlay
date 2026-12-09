//! `underlay-agent`: runs in the guest, as root, and does what the host asks
//! that no device can carry (see `underlay_proto::agent`): power off,
//! whatever holds the power key, and set the clock after the Mac slept.
//!
//! It connects to the host over vsock, and connects again whenever the
//! connection ends or cannot be made.

#[cfg(target_os = "linux")]
mod linux;

fn main() {
    #[cfg(target_os = "linux")]
    linux::main();
    #[cfg(not(target_os = "linux"))]
    {
        eprintln!("underlay-agent runs in the guest, on Linux");
        std::process::exit(1);
    }
}
