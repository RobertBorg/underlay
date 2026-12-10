//! Pacing the guest from the Mac's display.
//!
//! A guest booted with `virtio_gpu.host_vblank=1` fences each flush of its
//! screen and sends its compositor the page flip event only when that fence
//! signals. libkrun holds the fence while `present_blob` says the frame is
//! pending; this releases it in step with the vsync of the Mac's screen that
//! will show the frame, so the guest draws one frame per vsync of the Mac's
//! instead of on a timer of its own that drifts against it.
//!
//! The app reports each frame it has seen shown, with the vsync's time and
//! the refresh period, from its display link. That gives the screen's vsync
//! timeline, and a timer here releases each frame on it, a little before
//! the vsync that shows it so the guest has most of a period to draw the
//! next. That frame cannot reach the app before the vsync has passed. With
//! no recent timeline (the display link was idle) a frame is released when
//! the app reports it, and one never reported (the window is hidden, the
//! app is gone) after [`DEADLINE`].

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::Duration;

const MAX_SCANOUTS: usize = underlay_proto::MAX_SCANOUTS as usize;

pub const DEADLINE: Duration = Duration::from_millis(50);

/// How long a timeline stays good without a fresh vsync from the app.
const TIMELINE_FRESH_NS: u64 = 250_000_000;

/// A frame must reach the app this long before a vsync to count as shown
/// at it (the Mach message and the layer transaction).
const DEFAULT_LEAD_NS: u64 = 500_000;

/// How long before that vsync the guest is let go. The guest's round trip
/// (interrupt, page flip, compositing through Venus, the blit) takes about
/// 5 ms; released at the vsync, it missed the next one up to 71 times in
/// 30 s. Released 2 ms early its frames land 6–7 ms before their vsync and
/// none missed (NOTES.md, pacing spike).
const DEFAULT_EARLY_NS: u64 = 2_000_000;

/// Now on `CLOCK_UPTIME_RAW`, the clock of Core Animation's timestamps.
pub fn now_ns() -> u64 {
    unsafe extern "C" {
        fn clock_gettime_nsec_np(clock: libc::clockid_t) -> u64;
    }
    // SAFETY: a libSystem call with a valid clock id.
    unsafe { clock_gettime_nsec_np(libc::CLOCK_UPTIME_RAW) }
}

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

#[derive(Clone, Copy)]
struct Pending {
    seq: u64,
    /// When to let the flush go, on `CLOCK_UPTIME_RAW`.
    release_ns: u64,
    /// Released on the timeline rather than on the app's report or the
    /// deadline.
    timed: bool,
}

#[derive(Clone, Copy, Default)]
struct Scanout {
    pending: Option<Pending>,
    /// A recent vsync and the refresh period, in ns.
    vsync: Option<(u64, u64)>,
    /// When the last flush was let go and why (a `RELEASED_*`); the guest's
    /// next frame starts there.
    released: (u64, u32),
}

/// Why a flush was let go: on the vsync timeline, on the app's report that
/// its frame was shown, at the deadline, or because nothing would show it.
pub const RELEASED_TIMED: u32 = 1;
pub const RELEASED_REPORTED: u32 = 2;
pub const RELEASED_DEADLINE: u32 = 3;
pub const RELEASED_UNSHOWN: u32 = 4;

#[derive(Default)]
struct Counts {
    on_time: u64,
    reported: u64,
    deadline: u64,
}

pub struct Presents {
    scanouts: Mutex<([Scanout; MAX_SCANOUTS], Counts)>,
    changed: Condvar,
    shown: AtomicU32,
    lead_ns: u64,
    /// How long before the vsync that shows a frame its flush is let go,
    /// so the guest's next frame has more than what is left of the period.
    early_ns: u64,
    wake_rx: OwnedFd,
    wake_tx: OwnedFd,
}

/// The first vsync at or after `t`, given a vsync at `v` and the period `p`.
fn next_vsync(t: u64, v: u64, p: u64) -> u64 {
    if t <= v { v } else { v + (t - v).div_ceil(p) * p }
}

impl Presents {
    pub fn new() -> anyhow::Result<&'static Presents> {
        let (wake_rx, wake_tx) = wake_pipe()?;
        let lead_ns = std::env::var("UNDERLAY_PACE_LEAD_US")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .map_or(DEFAULT_LEAD_NS, |us| us * 1000);
        let early_ns = std::env::var("UNDERLAY_PACE_EARLY_US")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .map_or(DEFAULT_EARLY_NS, |us| us * 1000);
        let p: &'static Presents = Box::leak(Box::new(Presents {
            scanouts: Mutex::new(([Scanout::default(); MAX_SCANOUTS], Counts::default())),
            changed: Condvar::new(),
            shown: AtomicU32::new(0),
            lead_ns,
            early_ns,
            wake_rx,
            wake_tx,
        }));
        std::thread::Builder::new()
            .name("present timer".into())
            .spawn(move || p.timer())?;
        Ok(p)
    }

    pub fn fd(&self) -> RawFd {
        self.wake_rx.as_raw_fd()
    }

    /// Frame `seq` of `scanout` went to the app; its flush waits for it.
    pub fn pending(&self, scanout: u32, seq: u64) {
        let now = now_ns();
        let mut guard = self.scanouts.lock().unwrap();
        let Some(s) = guard.0.get_mut(scanout as usize) else {
            return;
        };
        let pending = match s.vsync {
            Some((v, p)) if now.saturating_sub(v) < TIMELINE_FRESH_NS => Pending {
                seq,
                release_ns: next_vsync(now + self.lead_ns, v, p).saturating_sub(self.early_ns),
                timed: true,
            },
            _ => Pending {
                seq,
                release_ns: now + DEADLINE.as_nanos() as u64,
                timed: false,
            },
        };
        s.pending = Some(pending);
        self.changed.notify_one();
    }

    /// The app saw `scanout`'s frames up to `seq` shown at the vsync at
    /// `vsync_ns`, with `period_ns` between vsyncs.
    pub fn shown(&self, scanout: u32, seq: u64, vsync_ns: u64, period_ns: u32) {
        let mut guard = self.scanouts.lock().unwrap();
        let (scanouts, counts) = &mut *guard;
        let Some(s) = scanouts.get_mut(scanout as usize) else {
            return;
        };
        if (4_000_000..=50_000_000).contains(&period_ns) {
            s.vsync = Some((vsync_ns, period_ns.into()));
        }
        if let Some(p) = s.pending
            && p.seq <= seq
        {
            counts.reported += 1;
            s.pending = None;
            s.released = (now_ns(), RELEASED_REPORTED);
            self.release(scanout);
        }
    }

    /// Lets the scanout's flush go whatever became of its frame.
    pub fn release_now(&self, scanout: u32) {
        let mut guard = self.scanouts.lock().unwrap();
        if let Some(s) = guard.0.get_mut(scanout as usize)
            && s.pending.take().is_some()
        {
            s.released = (now_ns(), RELEASED_UNSHOWN);
            self.release(scanout);
        }
    }

    /// When the scanout's last flush was let go and why; `(0, 0)` before
    /// the first.
    pub fn released(&self, scanout: u32) -> (u64, u32) {
        self.scanouts.lock().unwrap().0.get(scanout as usize).map_or((0, 0), |s| s.released)
    }

    /// The scanouts released since the last call, as a bit mask.
    pub fn take(&self) -> u32 {
        self.shown.swap(0, Ordering::AcqRel)
    }

    fn release(&self, scanout: u32) {
        self.shown.fetch_or(1 << scanout, Ordering::AcqRel);
        wake(&self.wake_tx);
    }

    fn timer(&self) {
        // SAFETY: sets this thread's own QoS class.
        unsafe {
            libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE, 0);
        }
        let mut guard = self.scanouts.lock().unwrap();
        loop {
            let now = now_ns();
            let (scanouts, counts) = &mut *guard;
            for (id, s) in scanouts.iter_mut().enumerate() {
                if let Some(p) = s.pending
                    && p.release_ns <= now
                {
                    s.pending = None;
                    s.released = (now, if p.timed { RELEASED_TIMED } else { RELEASED_DEADLINE });
                    if p.timed {
                        counts.on_time += 1;
                    } else {
                        counts.deadline += 1;
                        if counts.deadline.is_power_of_two() {
                            log::info!(
                                "scanout {id}: frame {} not shown in time; {} so far",
                                p.seq,
                                counts.deadline
                            );
                        }
                    }
                    self.release(id as u32);
                }
            }
            let total = counts.on_time + counts.reported + counts.deadline;
            if total > 0 && total.is_multiple_of(1 << 14) {
                log::info!(
                    "pacing: {} frames released on the vsync timeline, {} on the app's report, {} at the deadline",
                    counts.on_time,
                    counts.reported,
                    counts.deadline
                );
            }
            let next = scanouts.iter().filter_map(|s| s.pending).map(|p| p.release_ns).min();
            guard = match next {
                Some(t) => {
                    let wait = Duration::from_nanos(t.saturating_sub(now_ns()));
                    self.changed.wait_timeout(guard, wait).unwrap().0
                }
                None => self.changed.wait(guard).unwrap(),
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::next_vsync;

    #[test]
    fn next_vsync_rounds_up_to_the_timeline() {
        let p = 8_333_333;
        assert_eq!(next_vsync(100, 100, p), 100);
        assert_eq!(next_vsync(50, 100, p), 100);
        assert_eq!(next_vsync(101, 100, p), 100 + p);
        assert_eq!(next_vsync(100 + 3 * p, 100, p), 100 + 3 * p);
        assert_eq!(next_vsync(100 + 3 * p + 1, 100, p), 100 + 4 * p);
    }
}
