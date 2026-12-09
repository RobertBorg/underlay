//! The `frames` suite: the cadence the user actually sees. The app records,
//! while asked to, when each guest frame reached a layer and every vsync of
//! the screen showing it (see the app's FrameTrace); this suite turns that on
//! around a workload and works out, vsync by vsync, which guest frame was on
//! screen.
//!
//! A frame counts as shown at the first vsync after its layer transaction was
//! committed. Core Animation puts it on the glass a fixed time later, which
//! moves every number by the same amount and changes no interval.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, bail};
use serde::Serialize;

use crate::idle::{Check, find_target};
use crate::meta::{self, Meta};
use crate::stats::{Summary, summarize};

pub struct Options {
    pub duration_s: u32,
    pub label: String,
    pub app: String,
    pub workload: Option<String>,
    pub warmup_s: u32,
    /// Analyse this trace instead of recording one.
    pub trace: Option<PathBuf>,
}

#[derive(Debug, Serialize)]
pub struct Result_ {
    pub suite: &'static str,
    pub schema: u32,
    pub label: String,
    pub meta: Meta,
    pub duration_s: u32,
    pub workload: Option<String>,
    /// A run counts for a gate only with a workload and at least a minute.
    pub official: bool,
    pub trace: String,
    pub scanouts: Vec<Scanout>,
    pub checks: Vec<Check>,
}

#[derive(Debug, Serialize)]
pub struct Scanout {
    pub scanout: u32,
    pub refresh_hz: f64,
    pub window_s: f64,
    /// Guest frames that reached the app.
    pub frames: usize,
    /// Of those, frames that were on screen for at least one vsync.
    pub shown: usize,
    /// Frames replaced before any vsync showed them.
    pub superseded: usize,
    /// Guest frames underlayd had no free surface for.
    pub dropped: u64,
    /// Frames underlayd sent that never reached the app (the channel was
    /// full), from gaps in their sequence numbers.
    pub lost: u64,
    /// Vsyncs that showed the same frame as the one before.
    pub repeats: usize,
    pub vsyncs: usize,
    pub shown_fps: f64,
    /// Time between vsyncs that brought a new frame, in ms.
    pub frame_time_ms: Summary,
    /// Time between frames reaching the app, in ms.
    pub delivery_interval_ms: Summary,
    /// Guest flush to the app receiving the frame (underlayd's blit and the
    /// Mach message), in ms.
    pub flush_to_app_ms: Summary,
    /// Guest flush to the vsync that first showed the frame, in ms.
    pub flush_to_vsync_ms: Summary,
}

struct Frame {
    seq: u64,
    dropped: u32,
    flush: u64,
    recv: u64,
    applied: u64,
}

fn spawn(cmd: &str) -> Result<Child> {
    Command::new("/bin/sh")
        .args(["-c", cmd])
        .stdin(Stdio::null())
        .spawn()
        .with_context(|| format!("starting {cmd}"))
}

pub(crate) fn signal(pid: u32) -> Result<()> {
    // SAFETY: kill(2) with a pid we looked up.
    if unsafe { libc_kill(pid as i32, 31) } != 0 {
        bail!("SIGUSR2 to {pid}: {}", std::io::Error::last_os_error());
    }
    Ok(())
}

unsafe extern "C" {
    #[link_name = "kill"]
    fn libc_kill(pid: i32, sig: i32) -> i32;
}

/// Records a trace from the running app.
fn record(o: &Options) -> Result<PathBuf> {
    let app = find_target(&o.app)?;
    let path = std::env::temp_dir().join(format!("underlay-frames-{}.csv", app.pid));
    let mut workload = o.workload.as_deref().map(spawn).transpose()?;
    std::thread::sleep(Duration::from_secs(o.warmup_s.into()));
    let started = SystemTime::now();
    signal(app.pid)?;
    std::thread::sleep(Duration::from_secs(o.duration_s.into()));
    signal(app.pid)?;
    if let Some(w) = &mut workload {
        let _ = w.kill();
        let _ = w.wait();
    }
    for _ in 0..100 {
        let fresh = std::fs::metadata(&path)
            .and_then(|m| m.modified())
            .is_ok_and(|t| t > started);
        if fresh {
            return Ok(path);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    bail!("{} did not write {}", app.name, path.display())
}

type Trace = (BTreeMap<u32, Vec<Frame>>, BTreeMap<u32, Vec<u64>>);

fn parse(path: &Path) -> Result<Trace> {
    let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let (mut frames, mut vsyncs) = (BTreeMap::<u32, Vec<Frame>>::new(), BTreeMap::<u32, Vec<u64>>::new());
    for (n, line) in text.lines().enumerate() {
        let f: Vec<&str> = line.split(',').collect();
        let num = |i: usize| -> Result<u64> {
            f.get(i)
                .and_then(|v| v.parse().ok())
                .with_context(|| format!("{}:{}: bad field {i}", path.display(), n + 1))
        };
        match f[0] {
            "f" => frames.entry(num(1)? as u32).or_default().push(Frame {
                seq: num(2)?,
                dropped: num(3)? as u32,
                flush: num(4)?,
                recv: num(5)?,
                applied: num(6)?,
            }),
            "v" => vsyncs.entry(num(1)? as u32).or_default().push(num(2)?),
            // Input, cursor and post rows are the latency suite's.
            "i" | "c" | "p" => {}
            _ => bail!("{}:{}: unknown row", path.display(), n + 1),
        }
    }
    Ok((frames, vsyncs))
}

const MS: f64 = 1e6;

fn analyse(id: u32, mut frames: Vec<Frame>, mut vsyncs: Vec<u64>) -> Option<Scanout> {
    frames.sort_by_key(|f| f.applied);
    vsyncs.sort_unstable();
    vsyncs.dedup();
    if frames.len() < 2 || vsyncs.len() < 2 {
        return None;
    }
    let mut periods: Vec<u64> = vsyncs.windows(2).map(|w| w[1] - w[0]).collect();
    periods.sort_unstable();
    let period = periods[periods.len() / 2] as f64;

    // Only vsyncs while frames were coming count: from the one that shows
    // the first frame to the one that shows the last.
    let (start, end) = (frames[0].applied, frames.last().unwrap().applied);
    let last = vsyncs.iter().copied().find(|&v| v >= end).unwrap_or(end);
    let window: Vec<u64> = vsyncs.iter().copied().filter(|&v| v > start && v <= last).collect();

    // For every vsync, the newest frame applied before it.
    let mut on_screen = Vec::with_capacity(window.len());
    let mut first_shown = BTreeMap::new();
    let mut k = 0;
    for &v in &window {
        while k + 1 < frames.len() && frames[k + 1].applied <= v {
            k += 1;
        }
        on_screen.push(k);
        first_shown.entry(k).or_insert(v);
    }
    let mut repeats = 0;
    let mut new_at = Vec::new();
    for (i, &v) in window.iter().enumerate() {
        if i > 0 && on_screen[i] == on_screen[i - 1] {
            repeats += 1;
        } else {
            new_at.push(v);
        }
    }
    let frame_times: Vec<f64> = new_at.windows(2).map(|w| (w[1] - w[0]) as f64 / MS).collect();
    let delivery: Vec<f64> = frames
        .windows(2)
        .map(|w| (w[1].applied - w[0].applied) as f64 / MS)
        .collect();
    let to_app: Vec<f64> = frames
        .iter()
        .filter(|f| f.flush > 0 && f.recv >= f.flush)
        .map(|f| (f.recv - f.flush) as f64 / MS)
        .collect();
    let to_vsync: Vec<f64> = first_shown
        .iter()
        .filter(|(k, _)| frames[**k].flush > 0)
        .map(|(k, v)| v.saturating_sub(frames[*k].flush) as f64 / MS)
        .collect();
    let window_s = (end - start) as f64 / 1e9;
    Some(Scanout {
        scanout: id,
        refresh_hz: 1e9 / period,
        window_s,
        frames: frames.len(),
        shown: first_shown.len(),
        superseded: frames.len() - first_shown.len(),
        dropped: u64::from(frames.last().unwrap().dropped.wrapping_sub(frames[0].dropped)),
        lost: {
            let (lo, hi) = frames
                .iter()
                .fold((u64::MAX, 0), |(lo, hi), f| (lo.min(f.seq), hi.max(f.seq)));
            (hi - lo + 1).saturating_sub(frames.len() as u64)
        },
        repeats,
        vsyncs: window.len(),
        shown_fps: first_shown.len() as f64 / window_s,
        frame_time_ms: summarize(&frame_times),
        delivery_interval_ms: summarize(&delivery),
        flush_to_app_ms: summarize(&to_app),
        flush_to_vsync_ms: summarize(&to_vsync),
    })
}

pub fn run(o: Options) -> Result<(Result_, PathBuf)> {
    let meta = meta::collect(None);
    let trace = match &o.trace {
        Some(p) => p.clone(),
        None => record(&o)?,
    };
    let (mut frames, mut vsyncs) = parse(&trace)?;
    let ids: Vec<u32> = frames.keys().copied().collect();
    let scanouts: Vec<Scanout> = ids
        .into_iter()
        .filter_map(|id| analyse(id, frames.remove(&id)?, vsyncs.remove(&id).unwrap_or_default()))
        .collect();

    let mut checks = Vec::new();
    for s in &scanouts {
        // A frame for every vsync; one missed in a hundred would still pass
        // the p99 check, so the rate is checked too.
        let fps_target = s.refresh_hz.round() - 1.0;
        checks.push(Check {
            name: "shown fps",
            target: format!("scanout {}: >= {fps_target:.0}", s.scanout),
            value: Some(s.shown_fps),
            pass: Some(s.shown_fps >= fps_target),
        });
        checks.push(Check {
            name: "frame time p99",
            target: format!("scanout {}: < 9.5 ms", s.scanout),
            value: Some(s.frame_time_ms.p99),
            pass: Some(s.frame_time_ms.p99 < 9.5),
        });
    }
    if scanouts.is_empty() {
        checks.push(Check {
            name: "frames",
            target: "some scanout showed frames".into(),
            value: None,
            pass: Some(false),
        });
    }
    let duration_s = match o.trace {
        Some(_) => scanouts.iter().map(|s| s.window_s.round() as u32).max().unwrap_or(0),
        None => o.duration_s,
    };
    let result = Result_ {
        suite: "frames",
        schema: 1,
        label: o.label,
        official: o.trace.is_none() && o.workload.is_some() && o.duration_s >= 60,
        meta,
        duration_s,
        workload: o.workload,
        trace: trace.display().to_string(),
        scanouts,
        checks,
    };
    Ok((result, trace))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(seq: u64, applied_ms: f64) -> Frame {
        let t = (applied_ms * MS) as u64;
        Frame {
            seq,
            dropped: 0,
            flush: t - 1_000_000,
            recv: t,
            applied: t,
        }
    }

    #[test]
    fn steady_cadence_shows_every_frame() {
        let p = 8.333;
        let frames = (0..120).map(|i| frame(i, 100.0 + i as f64 * p + 1.0)).collect();
        let vsyncs = (0..140).map(|i| ((95.0 + i as f64 * p) * MS) as u64).collect();
        let s = analyse(0, frames, vsyncs).unwrap();
        assert_eq!(s.repeats, 0);
        assert_eq!(s.superseded, 0);
        assert!((s.frame_time_ms.p99 - p).abs() < 0.01);
    }

    #[test]
    fn a_late_frame_is_a_repeat_and_a_long_frame() {
        let p = 8.333;
        let mut frames: Vec<Frame> = (0..60).map(|i| frame(i, 100.0 + i as f64 * p + 1.0)).collect();
        // Frame 30 lands just after its vsync.
        frames[30] = frame(30, 100.0 + 30.0 * p + p - 0.5 + 1.0);
        let vsyncs = (0..80).map(|i| ((95.0 + i as f64 * p) * MS) as u64).collect();
        let s = analyse(0, frames, vsyncs).unwrap();
        assert_eq!(s.repeats, 1);
        assert!(s.frame_time_ms.max > 16.0);
    }
}
