//! The `boot` suite: how long from starting the app to the guest's login
//! prompt, and where that time goes. Each run starts the command, follows
//! the guest's serial console for four milestones, then asks the app to
//! shut the guest down (SIGTERM) and waits for it to exit before the next.
//!
//! - kernel: the kernel's first line ("Booting Linux"), when the kernel is
//!   not booted `quiet`. Everything before it is the VMM, the firmware and
//!   the boot loader.
//! - userspace: systemd's first word on the console, in the initramfs (its
//!   boot context escape sequence, or its banner).
//! - getty: systemd starting getty on the serial console (the context escape
//!   sequence it writes first). The gettys on the virtual consoles start
//!   with it, so this is when the screen shows a login prompt.
//! - login: the serial console's own login prompt, which agetty prints a
//!   second after it starts: on a line that is not a virtual console it
//!   waits that long for a modem to settle.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::Serialize;

use crate::idle::Check;
use crate::meta::{self, Meta};
use crate::stats::{Summary, summarize};

pub struct Options {
    pub runs: u32,
    pub label: String,
    /// Starts the guest; run with `sh -c`, as a process group of its own.
    pub command: String,
    /// The guest's serial console as the command writes it.
    pub console: PathBuf,
    pub timeout_s: u32,
}

#[derive(Debug, Serialize)]
pub struct Result_ {
    pub suite: &'static str,
    pub schema: u32,
    pub label: String,
    pub meta: Meta,
    pub command: String,
    /// Three runs or more count for a gate.
    pub official: bool,
    pub runs: Vec<Run>,
    pub kernel_s: Summary,
    pub userspace_s: Summary,
    pub getty_s: Summary,
    pub login_s: Summary,
    pub checks: Vec<Check>,
}

#[derive(Debug, Serialize, Default)]
pub struct Run {
    /// Seconds from starting the command; missing if never seen.
    pub kernel_s: Option<f64>,
    pub userspace_s: Option<f64>,
    pub getty_s: Option<f64>,
    pub login_s: Option<f64>,
    /// Seconds from SIGTERM to the command exiting.
    pub shutdown_s: Option<f64>,
}

const MARKERS: [(&str, usize); 6] = [
    ("Booting Linux", 0),
    ("comm=systemd;type=boot", 1),
    ("Welcome to ", 1),
    ("systemd[1]: ", 1),
    ("comm=(agetty)", 2),
    (" login: ", 3),
];

pub fn run(o: Options) -> Result<Result_> {
    let meta = meta::collect(None);
    let mut runs = Vec::new();
    for i in 0..o.runs {
        let r = one(&o).with_context(|| format!("run {}", i + 1))?;
        println!(
            "  run {}: kernel {}  userspace {}  getty {}  login {}  shutdown {}",
            i + 1,
            fmt(r.kernel_s),
            fmt(r.userspace_s),
            fmt(r.getty_s),
            fmt(r.login_s),
            fmt(r.shutdown_s)
        );
        runs.push(r);
    }
    let col = |f: fn(&Run) -> Option<f64>| runs.iter().filter_map(f).collect::<Vec<_>>();
    let login = col(|r| r.login_s);
    let missing = runs.iter().filter(|r| r.login_s.is_none()).count();
    let checks = vec![Check {
        name: "every run reached a login prompt",
        target: "0 runs without one".into(),
        value: Some(missing as f64),
        pass: Some(missing == 0),
    }];
    Ok(Result_ {
        suite: "boot",
        schema: 2,
        label: o.label.clone(),
        meta,
        command: o.command.clone(),
        official: o.runs >= 3,
        kernel_s: summarize(&col(|r| r.kernel_s)),
        userspace_s: summarize(&col(|r| r.userspace_s)),
        getty_s: summarize(&col(|r| r.getty_s)),
        login_s: summarize(&login),
        runs,
        checks,
    })
}

fn fmt(v: Option<f64>) -> String {
    v.map(|v| format!("{v:.2} s")).unwrap_or_else(|| "-".into())
}

fn one(o: &Options) -> Result<Run> {
    // Whatever the console held before belongs to an earlier boot.
    let mut offset = std::fs::metadata(&o.console).map(|m| m.len()).unwrap_or(0);
    let start = Instant::now();
    let mut child = spawn(&o.command)?;
    let mut run = Run::default();
    let mut seen = String::new();
    let deadline = start + Duration::from_secs(o.timeout_s.into());
    while run.login_s.is_none() && Instant::now() < deadline {
        if let Some(status) = child.try_wait()? {
            bail!("the command exited ({status}) before a login prompt");
        }
        if let Ok(mut f) = File::open(&o.console) {
            let len = f.metadata()?.len();
            if len < offset {
                // The app truncated the log for this boot.
                offset = 0;
            }
            f.seek(SeekFrom::Start(offset))?;
            let mut buf = Vec::new();
            f.read_to_end(&mut buf)?;
            offset += buf.len() as u64;
            seen.push_str(&String::from_utf8_lossy(&buf));
            let now = start.elapsed().as_secs_f64();
            for (marker, slot) in MARKERS {
                let field = match slot {
                    0 => &mut run.kernel_s,
                    1 => &mut run.userspace_s,
                    2 => &mut run.getty_s,
                    _ => &mut run.login_s,
                };
                if field.is_none() && seen.contains(marker) {
                    *field = Some(now);
                }
            }
            // Keep the tail only: markers are short and lines are not split
            // across more than a read or two.
            if seen.len() > 4096 {
                seen.drain(..seen.len() - 1024);
                while !seen.is_char_boundary(0) {
                    seen.remove(0);
                }
            }
        }
        sleep(Duration::from_millis(10));
    }
    run.shutdown_s = stop(&mut child)?;
    Ok(run)
}

fn spawn(command: &str) -> Result<Child> {
    use std::os::unix::process::CommandExt;
    Command::new("/bin/sh")
        .arg("-c")
        .arg(format!("exec {command}"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .with_context(|| format!("starting {command}"))
}

/// Asks the command to stop and waits up to a minute; then kills its group.
fn stop(child: &mut Child) -> Result<Option<f64>> {
    let pid = child.id() as i32;
    let t = Instant::now();
    // SAFETY: signalling a child we started.
    unsafe { libc::kill(pid, libc::SIGTERM) };
    while t.elapsed() < Duration::from_secs(60) {
        if child.try_wait()?.is_some() {
            return Ok(Some(t.elapsed().as_secs_f64()));
        }
        sleep(Duration::from_millis(20));
    }
    // SAFETY: the child leads a process group of its own.
    unsafe { libc::kill(-pid, libc::SIGKILL) };
    child.wait()?;
    Ok(None)
}
