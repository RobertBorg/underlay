//! underlay-bench: the host half of the harness. Every suite writes one JSON
//! file to local/results/ (or --out) and prints its checks.

mod battery;
mod boot;
mod drain;
mod frames;
mod gpu;
mod idle;
mod latency;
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
    /// Time from starting the app to the guest's login prompt.
    Boot {
        /// Boots to time; three or more count for a gate.
        #[arg(long, default_value_t = 3)]
        runs: u32,
        #[arg(long, default_value = "underlay")]
        label: String,
        /// Starts the guest and stops it on SIGTERM (the app does).
        #[arg(long, default_value = "target/Underlay.app/Contents/MacOS/Underlay")]
        command: String,
        /// The guest's serial console, as the command writes it.
        #[arg(long)]
        console: Option<PathBuf>,
        /// Seconds to wait for a login prompt.
        #[arg(long, default_value_t = 120)]
        timeout: u32,
    },
    /// The guest's graphics on the Mac's GPU: Vulkan, the compositor, and
    /// vkcube's cadence on screen.
    Gpu {
        /// Command that runs a command line in the guest, e.g.
        /// "ssh -p 2222 root@127.0.0.1"; the guest needs a Hyprland session.
        #[arg(long)]
        guest: String,
        /// Seconds to record vkcube.
        #[arg(long, default_value_t = 60)]
        duration: u32,
        /// Seconds between starting vkcube and recording.
        #[arg(long, default_value_t = 3)]
        warmup: u32,
        #[arg(long, default_value = "underlay")]
        label: String,
        /// The app, by pid or exact name.
        #[arg(long, default_value = "Underlay")]
        app: String,
    },
    /// Event to screen: posts key presses or pointer motion at the HID level
    /// with the app in front and works out when the screen showed the
    /// guest's answer. For keys, focus a terminal in the guest first.
    Latency {
        #[arg(long, value_enum, default_value = "key")]
        kind: latency::Kind,
        #[arg(long, default_value_t = 200)]
        samples: u32,
        #[arg(long, default_value_t = 150)]
        interval: u32,
        #[arg(long, default_value = "underlay")]
        label: String,
        #[arg(long, default_value = "Underlay")]
        app: String,
        #[arg(long)]
        trace: Option<PathBuf>,
    },
    /// Frame cadence on the Mac's screens while the guest animates.
    Frames {
        /// Seconds to record.
        #[arg(long, default_value_t = 60)]
        duration: u32,
        #[arg(long, default_value = "underlay")]
        label: String,
        /// The app, by pid or exact name.
        #[arg(long, default_value = "Underlay")]
        app: String,
        /// Shell command that animates the guest for the whole run; started
        /// before recording and killed after.
        #[arg(long)]
        workload: Option<String>,
        /// Seconds between starting the workload and recording.
        #[arg(long, default_value_t = 3)]
        warmup: u32,
        /// Analyse an existing trace instead of recording.
        #[arg(long)]
        trace: Option<PathBuf>,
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
        Suite::Boot {
            runs,
            label,
            command,
            console,
            timeout,
        } => {
            let console = match console {
                Some(c) => c,
                None => PathBuf::from(std::env::var("HOME")?).join("Library/Logs/Underlay/console.log"),
            };
            let result = boot::run(boot::Options {
                runs,
                label,
                command,
                console,
                timeout_s: timeout,
            })?;
            std::fs::create_dir_all(&cli.out)?;
            let path = cli
                .out
                .join(format!("boot-{}-{}.json", result.label, result.meta.started_unix));
            std::fs::write(&path, serde_json::to_vec_pretty(&result)?)?;
            println!(
                "boot [{}] {} runs ({}){}",
                result.label,
                result.runs.len(),
                result.meta.macos.build,
                if result.official { "" } else { "  — unofficial" }
            );
            for (name, s) in [
                ("kernel", &result.kernel_s),
                ("userspace", &result.userspace_s),
                ("getty", &result.getty_s),
                ("login", &result.login_s),
            ] {
                if s.n > 0 {
                    println!("  {name:<10} p50 {:.2} s  max {:.2} s  (n {})", s.p50, s.max, s.n);
                }
            }
            print_checks(&result.checks);
            println!("wrote {}", path.display());
        }
        Suite::Gpu {
            guest,
            duration,
            warmup,
            label,
            app,
        } => {
            let result = gpu::run(gpu::Options {
                duration_s: duration,
                warmup_s: warmup,
                label,
                app,
                guest,
            })?;
            std::fs::create_dir_all(&cli.out)?;
            let path = cli
                .out
                .join(format!("gpu-{}-{}.json", result.label, result.frames.meta.started_unix));
            std::fs::write(&path, serde_json::to_vec_pretty(&result)?)?;
            println!("gpu [{}]", result.label);
            for d in &result.devices {
                println!("  vulkan     {} ({}, {})", d.name, d.kind, d.driver);
            }
            println!(
                "  compositor {}",
                result
                    .compositor_renderer
                    .as_deref()
                    .unwrap_or("no renderer in its log")
            );
            // The frames report prints vkcube's checks.
            print_checks(&result.checks[..result.checks.len() - result.frames.checks.len()]);
            report_frames(&result.frames);
            println!("wrote {}", path.display());
        }
        Suite::Frames {
            duration,
            label,
            app,
            workload,
            warmup,
            trace,
        } => {
            let (result, trace) = frames::run(frames::Options {
                duration_s: duration,
                label,
                app,
                workload,
                warmup_s: warmup,
                trace,
            })?;
            std::fs::create_dir_all(&cli.out)?;
            let stem = format!("frames-{}-{}", result.label, result.meta.started_unix);
            let path = cli.out.join(format!("{stem}.json"));
            std::fs::write(&path, serde_json::to_vec_pretty(&result)?)?;
            if trace.parent() != Some(cli.out.as_path()) {
                std::fs::copy(&trace, cli.out.join(format!("{stem}.csv")))?;
            }
            report_frames(&result);
            println!("wrote {}", path.display());
        }
        Suite::Latency { kind, samples, interval, label, app, trace } => {
            let (result, trace) = latency::run(latency::Options {
                kind,
                samples,
                interval_ms: interval,
                label,
                app,
                trace,
            })?;
            std::fs::create_dir_all(&cli.out)?;
            let stem = format!("latency-{}-{}", result.label, result.meta.started_unix);
            let path = cli.out.join(format!("{stem}.json"));
            std::fs::write(&path, serde_json::to_vec_pretty(&result)?)?;
            if trace.parent() != Some(cli.out.as_path()) {
                std::fs::copy(&trace, cli.out.join(format!("{stem}.csv")))?;
            }
            println!(
                "latency [{}] {:?}, {} posted, {} sent, {} answered, {} busy, {} unanswered{}",
                result.label,
                result.kind,
                result.posted,
                result.sent,
                result.answered,
                result.busy,
                result.unanswered,
                if result.official { "" } else { "  — unofficial" }
            );
            for (name, s) in [
                ("to app", &result.to_app_ms),
                ("to guest", &result.to_guest_answer_ms),
                ("to vsync", &result.to_vsync_ms),
            ] {
                println!("  {name:<9} p50 {:.2} ms  p95 {:.2} ms  max {:.2} ms  (n {})", s.p50, s.p95, s.max, s.n);
            }
            print_checks(&result.checks);
            println!("wrote {}", path.display());
        }
    }
    Ok(())
}

fn report_frames(r: &frames::Result_) {
    println!(
        "frames [{}] {}s ({}){}",
        r.label,
        r.duration_s,
        r.meta.macos.build,
        if r.official { "" } else { "  — unofficial" }
    );
    for s in &r.scanouts {
        println!(
            "  scanout {}  {:.2} Hz, {:.1} s: {} frames, {} shown ({:.1} fps), {} repeated vsyncs, {} superseded, {} dropped, {} lost",
            s.scanout,
            s.refresh_hz,
            s.window_s,
            s.frames,
            s.shown,
            s.shown_fps,
            s.repeats,
            s.superseded,
            s.dropped,
            s.lost
        );
        let f = &s.frame_time_ms;
        println!(
            "    frame time        p50 {:.2}  p99 {:.2}  max {:.2} ms",
            f.p50, f.p99, f.max
        );
        let d = &s.delivery_interval_ms;
        println!(
            "    delivery interval p50 {:.2}  p99 {:.2}  max {:.2} ms",
            d.p50, d.p99, d.max
        );
        let a = &s.flush_to_app_ms;
        println!(
            "    flush to app      p50 {:.2}  p99 {:.2}  max {:.2} ms",
            a.p50, a.p99, a.max
        );
        let v = &s.flush_to_vsync_ms;
        println!(
            "    flush to vsync    p50 {:.2}  p99 {:.2}  max {:.2} ms",
            v.p50, v.p99, v.max
        );
    }
    print_checks(&r.checks);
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
