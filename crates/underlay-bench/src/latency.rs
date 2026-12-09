//! The `latency` suite: from an input event to the screen showing the guest's
//! answer. The suite posts real events at the HID level (CGEventPost), as the
//! keyboard or trackpad would, with the app in front and the frame trace on
//! (see the app's FrameTrace), then finds for each event:
//!
//! - when the app sent it to the guest (the trace's input rows),
//! - when the guest answered: for a key, the first guest frame flushed after
//!   it (a terminal drawing the character); for pointer motion, the first
//!   move of the guest's cursor the app drew,
//! - and the first vsync after the app committed that answer.
//!
//! Event to that vsync is the number that counts. Core Animation puts a
//! committed layer on the glass a fixed time after the vsync, which adds the
//! same to every sample, as in the frames suite.
//!
//! Samples are spaced out with jitter so they fall at every phase of the
//! refresh. A sample whose window already had guest frames (or cursor moves)
//! coming in is discarded rather than credited with someone else's frame.

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, bail};
use serde::Serialize;

use crate::frames::signal;
use crate::idle::{Check, find_target};
use crate::meta::{self, Meta};
use crate::stats::{Summary, summarize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// Key presses, `a` and Backspace by turns, into a focused terminal.
    Key,
    /// Relative pointer motion, which the guest answers by moving its cursor.
    Pointer,
}

pub struct Options {
    pub kind: Kind,
    pub samples: u32,
    pub interval_ms: u32,
    pub label: String,
    pub app: String,
    /// Analyse this trace instead of recording one; posts come from its
    /// `p` rows.
    pub trace: Option<PathBuf>,
}

#[derive(Debug, Serialize)]
pub struct Result_ {
    pub suite: &'static str,
    pub schema: u32,
    pub label: String,
    pub meta: Meta,
    pub kind: Kind,
    pub official: bool,
    pub trace: String,
    pub refresh_hz: f64,
    /// Events posted.
    pub posted: usize,
    /// Of those, events the app sent on to the guest.
    pub sent: usize,
    /// Events the guest answered and the screen showed.
    pub answered: usize,
    /// Events discarded: the guest was already drawing when they came.
    pub busy: usize,
    /// Events with no answer within half a second.
    pub unanswered: usize,
    /// Event posted to the app sending it to underlayd, in ms.
    pub to_app_ms: Summary,
    /// Event posted to the guest's answer reaching the host: its frame's
    /// flush in underlayd, or its cursor move reaching the app, in ms.
    pub to_guest_answer_ms: Summary,
    /// Event posted to the vsync that first showed the answer, in ms.
    pub to_vsync_ms: Summary,
    pub checks: Vec<Check>,
}

/// Nanoseconds on CLOCK_UPTIME_RAW, the clock of the app's trace.
fn now_ns() -> u64 {
    // SAFETY: a plain clock read.
    unsafe { clock_gettime_nsec_np(libc::CLOCK_UPTIME_RAW) }
}

unsafe extern "C" {
    fn clock_gettime_nsec_np(clock: libc::clockid_t) -> u64;
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CGPoint {
    x: f64,
    y: f64,
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn CGEventCreate(source: *const c_void) -> *mut c_void;
    fn CGEventGetLocation(event: *const c_void) -> CGPoint;
    fn CGEventCreateKeyboardEvent(source: *const c_void, key: u16, down: bool) -> *mut c_void;
    fn CGEventCreateMouseEvent(source: *const c_void, kind: u32, at: CGPoint, button: u32) -> *mut c_void;
    fn CGEventSetIntegerValueField(event: *mut c_void, field: u32, value: i64);
    fn CGEventPost(tap: u32, event: *mut c_void);
    fn CFRelease(cf: *const c_void);
    fn AXIsProcessTrusted() -> bool;
}

const HID_EVENT_TAP: u32 = 0;
const MOUSE_MOVED: u32 = 5;
const MOUSE_DELTA_X: u32 = 4;
const MOUSE_DELTA_Y: u32 = 5;
const KEY_A: u16 = 0x00;
const KEY_BACKSPACE: u16 = 0x33;

fn post(event: *mut c_void) -> Result<()> {
    if event.is_null() {
        bail!("CoreGraphics made no event");
    }
    // SAFETY: an event we made, released once.
    unsafe {
        CGEventPost(HID_EVENT_TAP, event);
        CFRelease(event);
    }
    Ok(())
}

fn key(code: u16, down: bool) -> Result<()> {
    // SAFETY: a keyboard event with no source.
    post(unsafe { CGEventCreateKeyboardEvent(std::ptr::null(), code, down) })
}

fn nudge(dx: i64) -> Result<()> {
    // SAFETY: CoreGraphics calls on events we made and release.
    unsafe {
        let here = CGEventCreate(std::ptr::null());
        if here.is_null() {
            bail!("CoreGraphics made no event");
        }
        let at = CGEventGetLocation(here);
        CFRelease(here);
        let e = CGEventCreateMouseEvent(std::ptr::null(), MOUSE_MOVED, at, 0);
        if !e.is_null() {
            CGEventSetIntegerValueField(e, MOUSE_DELTA_X, dx);
            CGEventSetIntegerValueField(e, MOUSE_DELTA_Y, 0);
        }
        post(e)
    }
}

/// A small generator for the jitter; the samples need spreading, not
/// secrecy.
struct Jitter(u64);

impl Jitter {
    fn next_below(&mut self, n: u64) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 33) % n.max(1)
    }
}

/// Posts the events with the trace on; returns the trace and when each event
/// was posted. The posts are also written into the trace file as `p` rows,
/// so it can be analysed again on its own.
fn record(o: &Options) -> Result<(PathBuf, Vec<u64>)> {
    // SAFETY: a plain query.
    if !unsafe { AXIsProcessTrusted() } {
        bail!(
            "posting events needs the Accessibility permission for this terminal \
             (System Settings, Privacy & Security, Accessibility)"
        );
    }
    let app = find_target(&o.app)?;
    let path = std::env::temp_dir().join(format!("underlay-frames-{}.csv", app.pid));
    let started = SystemTime::now();
    signal(app.pid)?;
    std::thread::sleep(Duration::from_secs(1));
    let mut jitter = Jitter(now_ns());
    let mut posts = Vec::with_capacity(o.samples as usize);
    for n in 0..o.samples {
        // Up to one 60 Hz period of jitter, so samples fall at every phase.
        std::thread::sleep(Duration::from_millis(u64::from(o.interval_ms) + jitter.next_below(17)));
        let t = now_ns();
        match o.kind {
            Kind::Key => {
                let code = if n % 2 == 0 { KEY_A } else { KEY_BACKSPACE };
                key(code, true)?;
                posts.push(t);
                std::thread::sleep(Duration::from_millis(30));
                key(code, false)?;
            }
            Kind::Pointer => {
                nudge(if n % 2 == 0 { 8 } else { -8 })?;
                posts.push(t);
            }
        }
    }
    // An odd count leaves an `a` behind; take it back.
    if o.kind == Kind::Key && o.samples % 2 == 1 {
        key(KEY_BACKSPACE, true)?;
        key(KEY_BACKSPACE, false)?;
    }
    std::thread::sleep(Duration::from_millis(600));
    signal(app.pid)?;
    for _ in 0..100 {
        let fresh = std::fs::metadata(&path)
            .and_then(|m| m.modified())
            .is_ok_and(|t| t > started);
        if fresh {
            let mut text = std::fs::read_to_string(&path)?;
            for t in &posts {
                text += &format!("p,{t}\n");
            }
            std::fs::write(&path, text)?;
            return Ok((path, posts));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    bail!("{} did not write {}", app.name, path.display())
}

#[derive(Default)]
struct Trace {
    /// (scanout, flush, applied) of every guest frame.
    frames: Vec<(u32, u64, u64)>,
    vsyncs: BTreeMap<u32, Vec<u64>>,
    /// (device, sent) of every input report.
    inputs: Vec<(u8, u64)>,
    /// (scanout, received, applied) of every cursor move.
    cursors: Vec<(u32, u64, u64)>,
    posts: Vec<u64>,
}

fn parse(path: &Path) -> Result<Trace> {
    let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    parse_text(&text).with_context(|| format!("in {}", path.display()))
}

fn parse_text(text: &str) -> Result<Trace> {
    let mut t = Trace::default();
    for (n, line) in text.lines().enumerate() {
        let f: Vec<&str> = line.split(',').collect();
        let num = |i: usize| -> Result<u64> {
            f.get(i)
                .and_then(|v| v.parse().ok())
                .with_context(|| format!("line {}: bad field {i}", n + 1))
        };
        match f[0] {
            "f" => t.frames.push((num(1)? as u32, num(4)?, num(6)?)),
            "v" => t.vsyncs.entry(num(1)? as u32).or_default().push(num(2)?),
            "i" => t.inputs.push((num(1)? as u8, num(2)?)),
            "c" => t.cursors.push((num(1)? as u32, num(2)?, num(3)?)),
            "p" => t.posts.push(num(1)?),
            _ => bail!("line {}: unknown row", n + 1),
        }
    }
    t.frames.sort_by_key(|f| f.1);
    t.cursors.sort_by_key(|c| c.1);
    t.inputs.sort_by_key(|i| i.1);
    t.posts.sort_unstable();
    for v in t.vsyncs.values_mut() {
        v.sort_unstable();
        v.dedup();
    }
    Ok(t)
}

/// Device bytes of the input rows each kind should produce: the keyboard,
/// or the mouse and pointers (the trackpad is real fingers only).
fn sends(kind: Kind, device: u8) -> bool {
    match kind {
        Kind::Key => device == 0,
        Kind::Pointer => device != 0 && device != 0x40,
    }
}

/// How long before an event the guest must have been quiet for the sample
/// to count, and how long the guest has to answer.
const QUIET_NS: u64 = 50_000_000;
const ANSWER_NS: u64 = 500_000_000;
const MS: f64 = 1e6;

struct Analysis {
    refresh_hz: f64,
    sent: usize,
    answered: usize,
    busy: usize,
    unanswered: usize,
    to_app: Vec<f64>,
    to_answer: Vec<f64>,
    to_vsync: Vec<f64>,
}

fn analyse(kind: Kind, t: &Trace) -> Analysis {
    let period = {
        let mut p: Vec<u64> = t.vsyncs.values().flat_map(|v| v.windows(2).map(|w| w[1] - w[0])).collect();
        p.sort_unstable();
        p.get(p.len() / 2).copied().unwrap_or(0)
    };
    let mut a = Analysis {
        refresh_hz: if period > 0 { 1e9 / period as f64 } else { f64::NAN },
        sent: 0,
        answered: 0,
        busy: 0,
        unanswered: 0,
        to_app: Vec::new(),
        to_answer: Vec::new(),
        to_vsync: Vec::new(),
    };
    // (scanout, when the answer reached the host, when the app committed it)
    let answers: Vec<(u32, u64, u64)> = match kind {
        Kind::Key => t.frames.clone(),
        Kind::Pointer => t.cursors.clone(),
    };
    for (n, &post) in t.posts.iter().enumerate() {
        let next = t.posts.get(n + 1).copied().unwrap_or(u64::MAX);
        if let Some(&(_, sent)) = t.inputs.iter().find(|&&(d, s)| sends(kind, d) && s >= post && s < next) {
            a.sent += 1;
            a.to_app.push((sent - post) as f64 / MS);
        }
        if answers.iter().any(|&(_, at, _)| at + QUIET_NS >= post && at < post) {
            a.busy += 1;
            continue;
        }
        let Some(&(scanout, at, applied)) = answers.iter().find(|&&(_, at, _)| at >= post && at < next) else {
            a.unanswered += 1;
            continue;
        };
        let shown = t
            .vsyncs
            .get(&scanout)
            .and_then(|v| v.iter().copied().find(|&v| v >= applied));
        match shown {
            Some(v) if at - post < ANSWER_NS => {
                a.answered += 1;
                a.to_answer.push((at - post) as f64 / MS);
                a.to_vsync.push((v - post) as f64 / MS);
            }
            _ => a.unanswered += 1,
        }
    }
    a
}

pub fn run(o: Options) -> Result<(Result_, PathBuf)> {
    let meta = meta::collect(None);
    let trace_path = match &o.trace {
        Some(p) => p.clone(),
        None => record(&o)?.0,
    };
    let trace = parse(&trace_path)?;
    let a = analyse(o.kind, &trace);
    let to_vsync = summarize(&a.to_vsync);
    let posted = trace.posts.len();
    let mut checks = vec![
        Check {
            name: "sent",
            target: "every event reached the guest".into(),
            value: Some(a.sent as f64),
            pass: Some(posted > 0 && a.sent == posted),
        },
        Check {
            name: "answered",
            target: ">= 90% of events answered on screen".into(),
            value: Some(a.answered as f64),
            pass: Some(posted > 0 && a.answered * 10 >= posted * 9),
        },
    ];
    // No target yet: the native baseline for the same kind sets it.
    checks.push(Check {
        name: "to vsync p95",
        target: "ms, against the native baseline".into(),
        value: Some(to_vsync.p95),
        pass: None,
    });
    let result = Result_ {
        suite: "latency",
        schema: 1,
        label: o.label,
        meta,
        kind: o.kind,
        official: o.trace.is_none() && o.samples >= 200,
        trace: trace_path.display().to_string(),
        refresh_hz: a.refresh_hz,
        posted,
        sent: a.sent,
        answered: a.answered,
        busy: a.busy,
        unanswered: a.unanswered,
        to_app_ms: summarize(&a.to_app),
        to_guest_answer_ms: summarize(&a.to_answer),
        to_vsync_ms: to_vsync,
        checks,
    };
    Ok((result, trace_path))
}

#[cfg(test)]
mod tests {
    use super::*;

    const P: u64 = 8_333_333; // 120 Hz

    fn vsyncs(until_ms: u64) -> String {
        (0..until_ms * 1_000_000 / P).map(|k| format!("v,0,{},0\n", k * P)).collect()
    }

    #[test]
    fn a_key_is_answered_at_the_vsync_after_its_frame() {
        // Post at 100 ms, sent 0.3 ms later, frame flushed at 104 ms and
        // committed at 105 ms: the next vsync is 108.33 ms.
        let text = format!(
            "{}p,100000000\ni,0,100300000\nf,0,1,0,104000000,104500000,105000000\n",
            vsyncs(200)
        );
        let t = parse_text(&text).unwrap();
        let a = analyse(Kind::Key, &t);
        assert_eq!((a.sent, a.answered, a.busy, a.unanswered), (1, 1, 0, 0));
        assert!((a.to_app[0] - 0.3).abs() < 1e-9);
        assert!((a.to_answer[0] - 4.0).abs() < 1e-9);
        assert!((a.to_vsync[0] - 8.333332).abs() < 1e-3, "{}", a.to_vsync[0]);
        assert!((a.refresh_hz - 120.0).abs() < 0.01);
    }

    #[test]
    fn a_busy_guest_does_not_count() {
        // A frame 20 ms before the post: the guest was drawing anyway.
        let text = format!(
            "{}f,0,1,0,80000000,80500000,81000000\np,100000000\ni,0,100300000\nf,0,2,0,104000000,104500000,105000000\n",
            vsyncs(200)
        );
        let a = analyse(Kind::Key, &parse_text(&text).unwrap());
        assert_eq!((a.answered, a.busy), (0, 1));
    }

    #[test]
    fn pointer_samples_use_cursor_moves_and_mouse_reports() {
        let text = format!(
            "{}p,100000000\ni,0,100100000\ni,65,100200000\nc,0,101000000,101100000\np,300000000\n",
            vsyncs(400)
        );
        let a = analyse(Kind::Pointer, &parse_text(&text).unwrap());
        assert_eq!((a.sent, a.answered, a.unanswered), (1, 1, 1));
        assert!((a.to_app[0] - 0.2).abs() < 1e-9);
        assert!((a.to_answer[0] - 1.0).abs() < 1e-9);
    }
}
