//! The control socket to the app: hello, input, display feedback, stop.

use crate::agent::Agent;
use crate::display::Displays;
use crate::input::Inputs;
use crate::pacing::Presents;
use anyhow::{Context, Result, bail};
use std::io::{Read, Write};
use std::os::fd::RawFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use underlay_proto::{Error, Frame, VERSION};

/// How long the guest gets to power off once asked, as long as the app
/// itself waits.
const STOP_GRACE: std::time::Duration = std::time::Duration::from_secs(15);

pub struct Control {
    stream: UnixStream,
}

impl Control {
    /// Connects to the app and exchanges hellos.
    pub fn connect(path: &Path) -> Result<Control> {
        let mut stream = UnixStream::connect(path).with_context(|| format!("connecting to {}", path.display()))?;
        let mut out = Vec::new();
        Frame::Hello {
            version: VERSION,
            pid: std::process::id(),
        }
        .encode(&mut out);
        stream.write_all(&out)?;
        Ok(Control { stream })
    }

    /// A second handle on the socket, for writing to the app from
    /// elsewhere (the agent's thread).
    pub fn writer(&self) -> Result<UnixStream> {
        Ok(self.stream.try_clone()?)
    }

    /// Serves the socket on a thread of its own until the app goes away.
    /// Input goes to `inputs`; a stop request, or the app closing the
    /// socket, powers the guest off: through its agent if it has one, else
    /// by pressing its power button (writing to `shutdown`). The process
    /// exits if the guest has not within `STOP_GRACE`.
    pub fn serve(
        mut self,
        inputs: &'static Inputs,
        displays: &'static Displays,
        presents: Option<&'static Presents>,
        agent: &'static Agent,
        shutdown: RawFd,
    ) {
        std::thread::Builder::new()
            .name("control".into())
            .spawn(move || {
                match self.run(inputs, displays, presents, agent) {
                    Ok(()) => log::info!("control: app asked to stop"),
                    Err(e) => log::warn!("control: {e:#}; stopping the guest"),
                }
                if agent.power_off() {
                    log::info!("control: asked the agent to power off");
                } else {
                    let one = 1u64.to_ne_bytes();
                    // SAFETY: an 8-byte write to libkrun's shutdown eventfd.
                    unsafe { libc::write(shutdown, one.as_ptr().cast(), one.len()) };
                }
                // A guest that ignores the request (one still in its
                // firmware, say) is stopped here, as the app would: the app
                // may be gone, or go after asking, and then nothing would,
                // and the VM would keep its disk.
                std::thread::sleep(STOP_GRACE);
                log::error!("control: the guest did not power off; exiting");
                std::process::exit(1);
            })
            .expect("spawning the control thread");
    }

    fn run(
        &mut self,
        inputs: &'static Inputs,
        displays: &'static Displays,
        presents: Option<&'static Presents>,
        agent: &'static Agent,
    ) -> Result<()> {
        let mut buf = Vec::with_capacity(64 * 1024);
        let mut chunk = [0u8; 16 * 1024];
        let mut hello = false;
        loop {
            let n = self.stream.read(&mut chunk)?;
            if n == 0 {
                bail!("the app closed the control socket");
            }
            buf.extend_from_slice(&chunk[..n]);
            let mut at = 0;
            loop {
                let (frame, len) = match Frame::decode(&buf[at..]) {
                    Ok(f) => f,
                    Err(Error::Short) => break,
                    Err(e) => bail!("bad frame from the app: {e}"),
                };
                at += len;
                match frame {
                    Frame::Hello { version, pid } => {
                        if version != VERSION {
                            bail!("the app speaks protocol {version}, this is {VERSION}");
                        }
                        log::info!("control: app {pid} connected");
                        hello = true;
                    }
                    _ if !hello => bail!("the app sent {:?} before hello", frame.kind()),
                    Frame::Input { device, events } => match inputs.get(device) {
                        Some(d) => d.push(&events),
                        None => log::warn!("control: input for {device:?}, which does not exist"),
                    },
                    Frame::Shown {
                        scanout,
                        period_ns,
                        seq,
                        host_time_ns,
                        ..
                    } => {
                        log::trace!("scanout {scanout}: frame {seq} shown at {host_time_ns}");
                        if let Some(p) = presents {
                            p.shown(scanout, seq, host_time_ns, period_ns);
                        }
                    }
                    Frame::Displays(states) => displays.update(&states),
                    Frame::Wake => agent.set_time(),
                    Frame::Notch(n) => agent.notch(n),
                    Frame::Power(p) => agent.power(p),
                    Frame::Clip(c) => agent.clip(c),
                    Frame::Prefs(p) => agent.prefs(p),
                    Frame::Account(a) => agent.account(a),
                    Frame::Sleep => agent.sleep(),
                    // The disk's keys are the daemon's to pass on, to
                    // an initramfs that has no agent yet.
                    Frame::Bridge(b) if b.topic == "disk-keys" => crate::diskkey::answered(&b),
                    Frame::Bridge(b) => agent.bridge(b),
                    Frame::Suspended | Frame::Stats(_) => log::warn!("control: the app sent a frame that is ours to send"),
                    Frame::Stop => return Ok(()),
                }
            }
            buf.drain(..at);
        }
    }
}
