//! The `idle` suite: how much the VMM costs the Mac while the guest does
//! nothing. With no target it measures the Mac alone, which is the baseline
//! the target is judged against.
//!
//! Two sources. `top -l -d` needs no root and gives per-process CPU and idle
//! wakeups once a second. `powermetrics` gives package power and the kernel's
//! own wakeup counts but needs root: the bench runs as root, or through the
//! wrapper `dist/allow-powermetrics.sh` installs, which `sudo -n` may run.
//! When neither is available the result says so and is marked unofficial,
//! rather than quietly carrying less.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read};
use std::process::{Command, Stdio};
use std::thread;

use anyhow::{Context, Result, bail};
use serde::Serialize;

use crate::battery::{self, Battery};
use crate::meta::{self, Meta};
use crate::stats::{Summary, summarize};

pub struct Options {
    pub duration_s: u32,
    pub label: String,
    pub target: Option<String>,
    pub powermetrics: bool,
    pub baseline: Option<serde_json::Value>,
}

#[derive(Debug, Default, Serialize, Clone)]
pub struct Sample {
    pub t: u32,
    pub sys_busy_pct: f64,
    pub total_idle_wakeups: u64,
    pub target_cpu_pct: Option<f64>,
    pub target_idle_wakeups: Option<u64>,
}

#[derive(Debug, Serialize)]
pub struct PowerSummary {
    pub available: bool,
    pub reason: Option<String>,
    pub combined_mw: Option<Summary>,
    pub cpu_mw: Option<Summary>,
    pub gpu_mw: Option<Summary>,
    pub wakeups_per_s: Option<Summary>,
    pub target_wakeups_per_s: Option<Summary>,
}

#[derive(Debug, Serialize)]
pub struct Check {
    pub name: &'static str,
    pub target: String,
    pub value: Option<f64>,
    pub pass: Option<bool>,
}

#[derive(Debug, Serialize)]
pub struct Result_ {
    pub suite: &'static str,
    pub schema: u32,
    pub label: String,
    pub meta: Meta,
    pub duration_s: u32,
    /// A run counts for a gate only when it is the full ten minutes with
    /// powermetrics present.
    pub official: bool,
    pub target: Option<Target>,
    pub summary: TopSummary,
    pub powermetrics: PowerSummary,
    pub battery_end: Option<Battery>,
    pub checks: Vec<Check>,
    pub top_wakers: Vec<(String, f64)>,
    pub samples: Vec<Sample>,
}

#[derive(Debug, Serialize)]
pub struct Target {
    pub pid: u32,
    pub name: String,
}

#[derive(Debug, Serialize)]
pub struct TopSummary {
    pub sys_busy_pct: Summary,
    pub total_idle_wakeups_per_s: Summary,
    pub target_cpu_pct: Option<Summary>,
    pub target_idle_wakeups_per_s: Option<Summary>,
}

pub(crate) fn find_target(spec: &str) -> Result<Target> {
    if let Ok(pid) = spec.parse::<u32>() {
        let name = meta::output("/bin/ps", &["-o", "comm=", "-p", &pid.to_string()]);
        if name.is_empty() {
            bail!("no process with pid {pid}");
        }
        return Ok(Target { pid, name });
    }
    let pids = meta::output("/usr/bin/pgrep", &["-x", spec]);
    let mut lines = pids.lines();
    let pid = lines
        .next()
        .with_context(|| format!("no process named {spec}"))?
        .parse()?;
    if lines.next().is_some() {
        bail!("more than one process is named {spec}; give its pid");
    }
    Ok(Target { pid, name: spec.into() })
}

fn is_root() -> bool {
    meta::output("/usr/bin/id", &["-u"]) == "0"
}

/// One block of `top -l -d` output, as numbers.
fn parse_top(block: &[String], target: Option<u32>, per_process: &mut BTreeMap<String, u64>) -> Sample {
    let mut sample = Sample::default();
    let mut in_table = false;
    for line in block {
        if let Some(rest) = line.trim_end().strip_prefix("CPU usage: ") {
            // "16.36% user, 16.96% sys, 66.66% idle"
            let idle = rest
                .split(", ")
                .find(|p| p.ends_with(" idle"))
                .and_then(|p| p.trim_end_matches("% idle").parse::<f64>().ok());
            if let Some(idle) = idle {
                sample.sys_busy_pct = 100.0 - idle;
            }
        } else if line.starts_with("PID") {
            in_table = true;
        } else if in_table {
            // pid cpu idlew command…
            let mut fields = line.split_whitespace();
            let (Some(pid), Some(cpu), Some(idlew)) = (fields.next(), fields.next(), fields.next()) else {
                continue;
            };
            let command = fields.collect::<Vec<_>>().join(" ");
            let Ok(pid) = pid.parse::<u32>() else { continue };
            let cpu: f64 = cpu.parse().unwrap_or(0.0);
            let idlew: u64 = idlew
                .trim_end_matches(|c: char| !c.is_ascii_digit())
                .parse()
                .unwrap_or(0);
            sample.total_idle_wakeups += idlew;
            *per_process.entry(command).or_default() += idlew;
            if Some(pid) == target {
                sample.target_cpu_pct = Some(cpu);
                sample.target_idle_wakeups = Some(idlew);
            }
        }
    }
    // A target that was not listed has exited: its fields stay None, so it
    // reads as missing, never as zero.
    sample
}

fn run_top(duration_s: u32, target: Option<u32>) -> Result<(Vec<Sample>, BTreeMap<String, u64>)> {
    // One extra sample: the first of a delta run is all zeroes.
    let samples = (duration_s + 1).to_string();
    let mut child = Command::new("/usr/bin/top")
        .args([
            "-l",
            &samples,
            "-s",
            "1",
            "-d",
            "-n",
            "4000",
            "-stats",
            "pid,cpu,idlew,command",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("starting top")?;
    let reader = BufReader::new(child.stdout.take().unwrap());
    let mut out = Vec::new();
    let mut per_process = BTreeMap::new();
    let mut block: Vec<String> = Vec::new();
    let mut index = 0u32;
    let mut flush = |block: &mut Vec<String>, per_process: &mut BTreeMap<String, u64>| {
        if !block.is_empty() {
            let mut scratch = BTreeMap::new();
            let mut s = parse_top(block, target, if index == 0 { &mut scratch } else { per_process });
            if index > 0 {
                s.t = index;
                out.push(s);
            }
            index += 1;
            block.clear();
        }
    };
    for line in reader.lines() {
        let line = line?;
        if line.starts_with("Processes:") {
            flush(&mut block, &mut per_process);
        }
        block.push(line);
    }
    flush(&mut block, &mut per_process);
    child.wait()?;
    Ok((out, per_process))
}

/// powermetrics in plist mode writes one document per sample, separated by NUL.
fn run_powermetrics(duration_s: u32, target: Option<u32>) -> Result<PowerSummary> {
    let n = duration_s.to_string();
    let mut command = if is_root() {
        let mut c = Command::new("/usr/bin/powermetrics");
        c.args([
            "--samplers",
            "cpu_power,gpu_power,tasks",
            "-i",
            "1000",
            "-n",
            &n,
            "-f",
            "plist",
        ]);
        c
    } else {
        let mut c = Command::new("/usr/bin/sudo");
        c.args(["-n", POWERMETRICS_WRAPPER, &n]);
        c
    };
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("starting powermetrics")?;
    let mut raw = Vec::new();
    child.stdout.take().unwrap().read_to_end(&mut raw)?;
    child.wait()?;
    let (mut combined, mut cpu, mut gpu, mut wake, mut twake) = (vec![], vec![], vec![], vec![], vec![]);
    for doc in raw
        .split(|b| *b == 0)
        .filter(|d| d.iter().any(|b| !b.is_ascii_whitespace()))
    {
        let Ok(v) = plist::from_bytes::<plist::Value>(doc) else {
            continue;
        };
        let Some(d) = v.as_dictionary() else { continue };
        let f = |d: &plist::Dictionary, k: &str| {
            d.get(k)
                .and_then(|v| v.as_real().or_else(|| v.as_signed_integer().map(|i| i as f64)))
        };
        if let Some(p) = d.get("processor").and_then(|v| v.as_dictionary()) {
            if let Some(x) = f(p, "combined_power") {
                combined.push(x)
            }
            if let Some(x) = f(p, "cpu_power") {
                cpu.push(x)
            }
            if let Some(x) = f(p, "gpu_power") {
                gpu.push(x)
            }
        }
        if let Some(all) = d.get("all_tasks").and_then(|v| v.as_dictionary()) {
            let w = f(all, "intr_wakeups_per_s").unwrap_or(0.0) + f(all, "idle_wakeups_per_s").unwrap_or(0.0);
            wake.push(w);
        }
        if let (Some(pid), Some(tasks)) = (target, d.get("tasks").and_then(|v| v.as_array())) {
            for t in tasks.iter().filter_map(|t| t.as_dictionary()) {
                if f(t, "pid").map(|p| p as u32) == Some(pid) {
                    twake.push(f(t, "intr_wakeups_per_s").unwrap_or(0.0) + f(t, "idle_wakeups_per_s").unwrap_or(0.0));
                }
            }
        }
    }
    let opt = |v: Vec<f64>| if v.is_empty() { None } else { Some(summarize(&v)) };
    Ok(PowerSummary {
        available: true,
        reason: None,
        combined_mw: opt(combined),
        cpu_mw: opt(cpu),
        gpu_mw: opt(gpu),
        wakeups_per_s: opt(wake),
        target_wakeups_per_s: opt(twake),
    })
}

/// Installed by `dist/allow-powermetrics.sh`: powermetrics with the
/// arguments above, which the sudoers rule there lets the user run.
const POWERMETRICS_WRAPPER: &str = "/usr/local/libexec/underlay-powermetrics";

/// Whether `sudo -n` may run the wrapper, without asking for a password.
fn wrapper_allowed() -> bool {
    std::path::Path::new(POWERMETRICS_WRAPPER).exists()
        && Command::new("/usr/bin/sudo")
            .args(["-n", "-l", POWERMETRICS_WRAPPER, "1"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
}

pub fn run(opts: Options) -> Result<Result_> {
    let target = opts.target.as_deref().map(find_target).transpose()?;
    let pid = target.as_ref().map(|t| t.pid);
    let meta = meta::collect(None);

    let want_pm = opts.powermetrics;
    let root = is_root() || (want_pm && wrapper_allowed());
    let duration = opts.duration_s;
    let pm = if want_pm && root {
        Some(thread::spawn(move || run_powermetrics(duration, pid)))
    } else {
        None
    };

    eprintln!(
        "idle: sampling {}s{}",
        duration,
        target
            .as_ref()
            .map(|t| format!(" of {} ({})", t.name, t.pid))
            .unwrap_or_default()
    );
    let (samples, per_process) = run_top(duration, pid)?;

    let powermetrics = match pm {
        Some(h) => h
            .join()
            .map_err(|_| anyhow::anyhow!("powermetrics thread panicked"))??,
        None => PowerSummary {
            available: false,
            reason: Some(if !want_pm {
                "not requested (--powermetrics)".into()
            } else {
                "needs root: run under sudo, or once `sudo dist/allow-powermetrics.sh`".into()
            }),
            combined_mw: None,
            cpu_mw: None,
            gpu_mw: None,
            wakeups_per_s: None,
            target_wakeups_per_s: None,
        },
    };

    let col = |f: fn(&Sample) -> Option<f64>| -> Vec<f64> { samples.iter().filter_map(f).collect() };
    let summary = TopSummary {
        sys_busy_pct: summarize(&col(|s| Some(s.sys_busy_pct))),
        total_idle_wakeups_per_s: summarize(&col(|s| Some(s.total_idle_wakeups as f64))),
        target_cpu_pct: pid.map(|_| summarize(&col(|s| s.target_cpu_pct))),
        target_idle_wakeups_per_s: pid.map(|_| summarize(&col(|s| s.target_idle_wakeups.map(|w| w as f64)))),
    };

    let secs = samples.len().max(1) as f64;
    let mut top_wakers: Vec<(String, f64)> = per_process.into_iter().map(|(k, v)| (k, v as f64 / secs)).collect();
    top_wakers.sort_by(|a, b| b.1.total_cmp(&a.1));
    top_wakers.truncate(15);

    let mut checks = Vec::new();
    if let Some(cpu) = &summary.target_cpu_pct {
        checks.push(Check {
            name: "vmm_cpu_mean_pct_of_one_core",
            target: "<= 3.0".into(),
            value: Some(cpu.mean),
            pass: Some(cpu.mean <= 3.0),
        });
    }
    let baseline_wakeups = opts
        .baseline
        .as_ref()
        .and_then(|b| b.pointer("/powermetrics/wakeups_per_s/mean").and_then(|v| v.as_f64()));
    let ours = powermetrics.wakeups_per_s.as_ref().map(|s| s.mean);
    if pid.is_some() {
        checks.push(Check {
            name: "host_wakeups_within_2x_native",
            target: baseline_wakeups
                .map(|b| format!("<= {:.0} (2x baseline {:.0})", 2.0 * b, b))
                .unwrap_or_else(|| "needs --baseline with powermetrics".into()),
            value: ours,
            pass: match (ours, baseline_wakeups) {
                (Some(o), Some(b)) => Some(o <= 2.0 * b),
                _ => None,
            },
        });
    }

    Ok(Result_ {
        suite: "idle",
        schema: 1,
        label: opts.label,
        meta,
        duration_s: duration,
        official: duration >= 600 && powermetrics.available,
        target,
        summary,
        powermetrics,
        battery_end: battery::read(),
        checks,
        top_wakers,
        samples,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(text: &str) -> Vec<String> {
        text.lines().map(str::to_owned).collect()
    }

    // As top -l -d -stats pid,cpu,idlew,command prints it: trailing spaces,
    // a "+" on counters that moved, and commands with spaces in them.
    const SAMPLE: &str = "Processes: 878 total, 4 running, 874 sleeping, 4243 threads \n\
2026/12/09 08:22:12\n\
CPU usage: 3.71% user, 3.64% sys, 92.64% idle \n\
PID    %CPU IDLEW    COMMAND\n\
0      31.7 907+     kernel_task\n\
405    55.5 78+      WindowServer\n\
4242   1.5  12       Google Chrome He\n";

    #[test]
    fn reads_cpu_line_and_sums_wakeups() {
        let mut per = BTreeMap::new();
        let s = parse_top(&block(SAMPLE), Some(4242), &mut per);
        assert!((s.sys_busy_pct - 7.36).abs() < 1e-9);
        assert_eq!(s.total_idle_wakeups, 997);
        assert_eq!(s.target_cpu_pct, Some(1.5));
        assert_eq!(s.target_idle_wakeups, Some(12));
        assert_eq!(per.get("Google Chrome He"), Some(&12));
    }

    #[test]
    fn missing_target_is_none_not_zero() {
        let mut per = BTreeMap::new();
        let s = parse_top(&block(SAMPLE), Some(1), &mut per);
        assert_eq!(s.target_cpu_pct, None);
        assert_eq!(s.target_idle_wakeups, None);
    }
}
