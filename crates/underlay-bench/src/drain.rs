//! The `drain` and `drain-light` suites: battery drain on battery power over
//! a fixed period, with nothing running (`drain`) or a scripted light
//! workload (`drain-light`), natively or with the guest up.
//!
//! The battery is read from IOKit once a minute (more often if asked). Drain
//! is reported two ways: from the change in remaining charge times voltage,
//! which is what the cell lost, and from the instantaneous amperage, which
//! catches short spikes the minute samples smooth over. A run on mains power
//! measures nothing, so it is refused, not marked.

use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use serde::Serialize;

use crate::battery::{self, Battery};
use crate::idle::Check;
use crate::meta::{self, Meta};
use crate::stats::{Summary, summarize};

pub struct Options {
    pub duration_s: u32,
    pub interval_s: u32,
    pub label: String,
    /// A shell command run once per interval: the light workload.
    pub workload: Option<String>,
    pub baseline: Option<serde_json::Value>,
}

#[derive(Debug, Serialize)]
pub struct Sample {
    pub t: u32,
    pub battery: Battery,
    /// Energy left in the cell, from remaining charge and voltage.
    pub energy_mwh: Option<f64>,
    /// Instantaneous discharge power, positive while discharging.
    pub power_mw: Option<f64>,
}

#[derive(Debug, Serialize)]
pub struct DrainSummary {
    /// Average discharge power from the change in stored energy.
    pub drain_mw: Option<f64>,
    /// The same as battery percent per hour.
    pub percent_per_hour: Option<f64>,
    /// Instantaneous discharge power across samples.
    pub power_mw: Option<Summary>,
    pub workload_runs: u32,
    pub workload_failures: u32,
}

#[derive(Debug, Serialize)]
pub struct Result_ {
    pub suite: &'static str,
    pub schema: u32,
    pub label: String,
    pub meta: Meta,
    pub duration_s: u32,
    pub workload: Option<String>,
    /// A run counts for a gate only when it lasts the full hour.
    pub official: bool,
    pub summary: DrainSummary,
    pub checks: Vec<Check>,
    pub samples: Vec<Sample>,
}

fn energy_mwh(b: &Battery) -> Option<f64> {
    Some(b.remaining_mah? as f64 * b.voltage_mv? as f64 / 1000.0)
}

fn power_mw(b: &Battery) -> Option<f64> {
    let p = -(b.amperage_ma? as f64) * b.voltage_mv? as f64 / 1000.0;
    Some(p)
}

fn sample(t: u32) -> Result<Sample> {
    let Some(b) = battery::read() else {
        bail!("no battery reading from IOKit")
    };
    Ok(Sample {
        t,
        energy_mwh: energy_mwh(&b),
        power_mw: power_mw(&b),
        battery: b,
    })
}

fn spawn(cmd: &str) -> Option<Child> {
    Command::new("/bin/sh")
        .args(["-c", cmd])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()
}

pub fn run(opts: Options) -> Result<Result_> {
    let meta = meta::collect(None);
    let first = sample(0)?;
    if first.battery.external_connected {
        bail!("on mains power: unplug before a drain run");
    }
    let suite = if opts.workload.is_some() {
        "drain-light"
    } else {
        "drain"
    };
    let start = Instant::now();
    let mut samples = vec![first];
    let mut runs = 0;
    let mut failures = 0;
    let mut child: Option<Child> = None;
    let interval = Duration::from_secs(u64::from(opts.interval_s.max(1)));
    let mut next = interval;
    while start.elapsed() < Duration::from_secs(u64::from(opts.duration_s)) {
        if let Some(cmd) = &opts.workload {
            // One workload at a time: a run still going when the next is due
            // means the workload is heavier than the interval, which is a
            // failure of the script, not something to pile up.
            let busy = child.as_mut().is_some_and(|c| matches!(c.try_wait(), Ok(None)));
            if let Some(c) = child.as_mut()
                && let Ok(Some(status)) = c.try_wait()
                && !status.success()
            {
                failures += 1;
            }
            if busy {
                failures += 1;
            } else {
                child = spawn(cmd);
                runs += 1;
            }
        }
        let wait = next.saturating_sub(start.elapsed());
        thread::sleep(wait);
        let s = sample(start.elapsed().as_secs() as u32)?;
        if s.battery.external_connected {
            bail!("plugged in at {}s: the run is void", s.t);
        }
        samples.push(s);
        next += interval;
    }
    if let Some(mut c) = child {
        let _ = c.kill();
    }

    let elapsed_h = start.elapsed().as_secs_f64() / 3600.0;
    let first = samples.first().unwrap();
    let last = samples.last().unwrap();
    let drain_mw = match (first.energy_mwh, last.energy_mwh) {
        (Some(a), Some(b)) if elapsed_h > 0.0 => Some((a - b) / elapsed_h),
        _ => None,
    };
    let percent_per_hour = (elapsed_h > 0.0).then(|| (first.battery.percent - last.battery.percent) as f64 / elapsed_h);
    let power: Vec<f64> = samples.iter().filter_map(|s| s.power_mw).collect();
    let summary = DrainSummary {
        drain_mw,
        percent_per_hour,
        power_mw: (!power.is_empty()).then(|| summarize(&power)),
        workload_runs: runs,
        workload_failures: failures,
    };

    // drain: within 15% of native; drain-light: within 25%.
    let allowance = if suite == "drain" { 1.15 } else { 1.25 };
    let native = opts
        .baseline
        .as_ref()
        .and_then(|b| b.pointer("/summary/drain_mw"))
        .and_then(|v| v.as_f64());
    let checks = vec![Check {
        name: if suite == "drain" {
            "drain_within_15pct_of_native"
        } else {
            "drain_within_25pct_of_native"
        },
        target: format!("<= {allowance:.2}x native"),
        value: drain_mw.zip(native).map(|(d, n)| d / n),
        pass: drain_mw.zip(native).map(|(d, n)| d <= n * allowance),
    }];

    Ok(Result_ {
        suite,
        schema: 1,
        label: opts.label,
        meta,
        duration_s: opts.duration_s,
        workload: opts.workload,
        official: opts.duration_s >= 3600 && failures == 0,
        summary,
        checks,
        samples,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn batt(mah: i64, mv: i64, ma: i64) -> Battery {
        Battery {
            percent: 50,
            external_connected: false,
            remaining_mah: Some(mah),
            full_charge_mah: Some(6000),
            voltage_mv: Some(mv),
            amperage_ma: Some(ma),
        }
    }

    #[test]
    fn energy_and_power_from_ioreg_units() {
        let b = batt(3000, 12000, -500);
        assert_eq!(energy_mwh(&b), Some(36000.0));
        assert_eq!(power_mw(&b), Some(6000.0));
    }

    #[test]
    fn missing_voltage_is_none_not_zero() {
        let mut b = batt(3000, 12000, -500);
        b.voltage_mv = None;
        assert_eq!(energy_mwh(&b), None);
        assert_eq!(power_mw(&b), None);
    }
}
