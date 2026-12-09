//! Pacing the guest from the Mac's display.
//!
//! A guest booted with `virtio_gpu.host_vblank=1` fences each flush of its
//! screen and sends its compositor the page flip event only when that fence
//! signals. libkrun holds the fence while `present_blob` says the frame is
//! pending; this releases it when the app reports, from its display link,
//! that a vsync has passed since the frame reached its layer. The guest then
//! draws its next frame just after the Mac's vsync instead of on a timer of
//! its own that drifts against it.
//!
//! A frame the app never reports (its window is hidden, the app is gone) is
//! released after [`DEADLINE`], so a guest never waits on a screen nobody is
//! looking at for longer than that.

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

const MAX_SCANOUTS: usize = underlay_proto::MAX_SCANOUTS as usize;

pub const DEADLINE: Duration = Duration::from_millis(50);

/// A non-blocking, close-on-exec pipe: (read end, write end).
pub fn wake_pipe() -> anyhow::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [0; 2];
    // SAFETY: room for the two descriptors pipe() writes.
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    for fd in fds {
        // SAFETY: fcntl on descriptors we just made.
        unsafe {
            libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK);
            libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
        }
    }
    // SAFETY: pipe() gave us these to own.
    Ok(unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) })
}

pub fn wake(fd: &OwnedFd) {
    // SAFETY: a one-byte write to our own non-blocking pipe; a full pipe is
    // already a wakeup.
    unsafe { libc::write(fd.as_raw_fd(), [1u8].as_ptr().cast(), 1) };
}

pub struct Presents {
    /// The frame each scanout is waiting to see shown, and until when.
    pending: Mutex<[Option<(u64, Instant)>; MAX_SCANOUTS]>,
    changed: Condvar,
    shown: AtomicU32,
    timeouts: AtomicU64,
    wake_rx: OwnedFd,
    wake_tx: OwnedFd,
}

impl Presents {
    pub fn new() -> anyhow::Result<&'static Presents> {
        let (wake_rx, wake_tx) = wake_pipe()?;
        let p: &'static Presents = Box::leak(Box::new(Presents {
            pending: Mutex::new([None; MAX_SCANOUTS]),
            changed: Condvar::new(),
            shown: AtomicU32::new(0),
            timeouts: AtomicU64::new(0),
            wake_rx,
            wake_tx,
        }));
        std::thread::Builder::new()
            .name("present deadline".into())
            .spawn(move || p.watchdog())?;
        Ok(p)
    }

    pub fn fd(&self) -> RawFd {
        self.wake_rx.as_raw_fd()
    }

    /// Frame `seq` of `scanout` went to the app; its flush waits for it.
    pub fn pending(&self, scanout: u32, seq: u64) {
        let mut pending = self.pending.lock().unwrap();
        if let Some(p) = pending.get_mut(scanout as usize) {
            *p = Some((seq, Instant::now() + DEADLINE));
            self.changed.notify_one();
        }
    }

    /// The app showed `scanout`'s frames up to `seq`.
    pub fn shown(&self, scanout: u32, seq: u64) {
        let mut pending = self.pending.lock().unwrap();
        if let Some(Some((s, _))) = pending.get(scanout as usize)
            && *s <= seq
        {
            self.release_locked(&mut pending, scanout);
        }
    }

    /// Lets the scanout's flush go whatever became of its frame.
    pub fn release(&self, scanout: u32) {
        let mut pending = self.pending.lock().unwrap();
        if pending.get(scanout as usize).is_some_and(Option::is_some) {
            self.release_locked(&mut pending, scanout);
        }
    }

    /// The scanouts released since the last call, as a bit mask.
    pub fn take(&self) -> u32 {
        self.shown.swap(0, Ordering::AcqRel)
    }

    fn release_locked(&self, pending: &mut [Option<(u64, Instant)>; MAX_SCANOUTS], scanout: u32) {
        pending[scanout as usize] = None;
        self.shown.fetch_or(1 << scanout, Ordering::AcqRel);
        wake(&self.wake_tx);
    }

    fn watchdog(&self) {
        let mut pending = self.pending.lock().unwrap();
        loop {
            let now = Instant::now();
            for id in 0..MAX_SCANOUTS {
                if let Some((seq, deadline)) = pending[id]
                    && deadline <= now
                {
                    let n = self.timeouts.fetch_add(1, Ordering::Relaxed) + 1;
                    if n.is_power_of_two() {
                        log::info!("scanout {id}: frame {seq} not shown in time; {n} released unseen");
                    }
                    self.release_locked(&mut pending, id as u32);
                }
            }
            pending = match pending.iter().flatten().map(|(_, d)| *d).min() {
                Some(d) => {
                    self.changed
                        .wait_timeout(pending, d.saturating_duration_since(now))
                        .unwrap()
                        .0
                }
                None => self.changed.wait(pending).unwrap(),
            };
        }
    }
}
