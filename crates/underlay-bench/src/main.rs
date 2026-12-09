//! underlay-bench: the host half of the harness. Every suite writes one JSON
//! file to local/results/ (or --out) and prints its checks.

mod battery;
mod drain;
mod idle;
mod meta;
mod stats;

use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    /// Where results go.
    #[arg(long, global = true, default_value = "local/results")]
    out: PathBuf,
    #[command(subcommand)]
    suite: Suite,
}

#[derive(Subcommand)]
enum Suite {
    /// Print the metadata every result carries.
    Meta,
    /// VMM CPU, host wakeups and package power while the guest is idle.
    Idle {
        /// Seconds to sample; a gate run is 600.
        #[arg(long, default_value_t = 600)]
        duration: u32,
        /// What is being measured: native, underlay, parallels, utm, try-omarchy…
        #[arg(long, default_value = "native")]
        label: String,
        /// The VMM process, by pid or exact name. Leave out for a native baseline.
        #[arg(long)]
        target: Option<String>,
        /// Also run powermetrics (needs root). Gate runs need it.
        #[arg(long)]
        powermetrics: bool,
        /// A native idle result to judge host wakeups against.
        #[arg(long)]
        baseline: Option<PathBuf>,
    },
    /// Battery drain on battery power, idle or with a light workload.
    Drain {
        /// Seconds to run; a gate run is 3600.
        #[arg(long, default_value_t = 3600)]
        duration: u32,
        /// Seconds between battery readings, and between workload runs.
        #[arg(long, default_value_t = 60)]
        interval: u32,
        #[arg(long, default_value = "native")]
        label: String,
        /// Shell command run once per interval; makes this `drain-light`.
        #[arg(long)]
        workload: Option<String>,
        /// A native drain result with the same workload to judge against.
        #[arg(long)]
        baseline: Option<PathBuf>,
    },
}

fn read_json(p: Option<PathBuf>) -> Result<Option<serde_json::Value>> {
    p.map(|p| -> Result<serde_json::Value> {
        Ok(serde_json::from_slice(
            &std::fs::read(&p).with_context(|| format!("reading {}", p.display()))?,
        )?)
    })
    .transpose()
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.suite {
        Suite::Meta => println!("{}", serde_json::to_string_pretty(&meta::collect(None))?),
        Suite::Idle {
            duration,
            label,
            target,
            powermetrics,
            baseline,
        } => {
            let baseline = read_json(baseline)?;
            let result = idle::run(idle::Options {
                duration_s: duration,
                label,
                target,
                powermetrics,
                baseline,
            })?;
            std::fs::create_dir_all(&cli.out)?;
            let path = cli
                .out
                .join(format!("idle-{}-{}.json", result.label, result.meta.started_unix));
            std::fs::write(&path, serde_json::to_vec_pretty(&result)?)?;
            report(&result);
            println!("wrote {}", path.display());
        }
        Suite::Drain {
            duration,
            interval,
            label,
            workload,
            baseline,
        } => {
            let result = drain::run(drain::Options {
                duration_s: duration,
                interval_s: interval,
                label,
                workload,
                baseline: read_json(baseline)?,
            })?;
            std::fs::create_dir_all(&cli.out)?;
            let path = cli.out.join(format!(
                "{}-{}-{}.json",
                result.suite, result.label, result.meta.started_unix
            ));
            std::fs::write(&path, serde_json::to_vec_pretty(&result)?)?;
            report_drain(&result);
            println!("wrote {}", path.display());
        }
    }
    Ok(())
}

fn report_drain(r: &drain::Result_) {
    let s = &r.summary;
    println!(
        "{} [{}] {}s ({}){}",
        r.suite,
        r.label,
        r.duration_s,
        r.meta.macos.build,
        if r.official { "" } else { "  — unofficial" }
    );
    match (s.drain_mw, s.percent_per_hour) {
        (Some(mw), Some(pct)) => println!("  drain            {mw:.0} mW  ({pct:.1}%/h)"),
        _ => println!("  drain            unavailable (no charge or voltage reading)"),
    }
    if let Some(p) = &s.power_mw {
        println!("  instant power    mean {:.0} mW  p95 {:.0} mW", p.mean, p.p95);
    }
    if r.workload.is_some() {
        println!(
            "  workload         {} runs, {} failed or overran",
            s.workload_runs, s.workload_failures
        );
    }
    print_checks(&r.checks);
}

fn print_checks(checks: &[idle::Check]) {
    for c in checks {
        let verdict = match c.pass {
            Some(true) => "PASS",
            Some(false) => "FAIL",
            None => "n/a ",
        };
        println!(
            "  [{verdict}] {} {} (value {})",
            c.name,
            c.target,
            c.value.map(|v| format!("{v:.2}")).unwrap_or("-".into())
        );
    }
}

fn report(r: &idle::Result_) {
    let s = &r.summary;
    println!(
        "idle [{}] {}s on {} ({}){}",
        r.label,
        r.duration_s,
        r.meta.power.source,
        r.meta.macos.build,
        if r.official { "" } else { "  — unofficial" }
    );
    println!(
        "  system busy      mean {:.1}%  p95 {:.1}%",
        s.sys_busy_pct.mean, s.sys_busy_pct.p95
    );
    println!(
        "  idle wakeups/s   mean {:.0}  p95 {:.0}  (top, all processes)",
        s.total_idle_wakeups_per_s.mean, s.total_idle_wakeups_per_s.p95
    );
    if let Some(c) = &s.target_cpu_pct {
        println!("  target CPU       mean {:.2}%  p95 {:.2}%  of one core", c.mean, c.p95);
    }
    match (&r.powermetrics.available, &r.powermetrics.combined_mw) {
        (true, Some(p)) => println!("  package power    mean {:.0} mW  p95 {:.0} mW", p.mean, p.p95),
        _ => println!(
            "  powermetrics     unavailable: {}",
            r.powermetrics.reason.as_deref().unwrap_or("no samples")
        ),
    }
    println!(
        "  busiest wakers   {}",
        r.top_wakers
            .iter()
            .take(5)
            .map(|(n, w)| format!("{n} {w:.0}/s"))
            .collect::<Vec<_>>()
            .join(", ")
    );
    print_checks(&r.checks);
}
