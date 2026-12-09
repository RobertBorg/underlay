//! What every result carries: which machine, which macOS, which build of
//! ours, and what the machine was running on when it was measured.

use std::process::Command;

use serde::Serialize;

use crate::battery::{self, Battery};

#[derive(Debug, Serialize)]
pub struct Meta {
    pub harness_version: &'static str,
    pub started_unix: u64,
    pub started: String,
    pub machine: Machine,
    pub macos: Macos,
    pub app_commit: String,
    pub image_version: Option<String>,
    pub power: Power,
}

#[derive(Debug, Serialize)]
pub struct Machine {
    pub model: String,
    pub cpu: String,
    pub performance_cores: u32,
    pub efficiency_cores: u32,
    pub memory_bytes: u64,
}

#[derive(Debug, Serialize)]
pub struct Macos {
    pub version: String,
    pub build: String,
}

#[derive(Debug, Serialize)]
pub struct Power {
    /// "ac" or "battery", from pmset.
    pub source: String,
    pub battery: Option<Battery>,
}

pub fn output(program: &str, args: &[&str]) -> String {
    Command::new(program)
        .args(args)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .unwrap_or_default()
}

fn sysctl(name: &str) -> String {
    output("/usr/sbin/sysctl", &["-n", name])
}

pub fn power_source() -> String {
    let batt = output("/usr/bin/pmset", &["-g", "batt"]);
    if batt.contains("'AC Power'") {
        "ac".into()
    } else if batt.contains("'Battery Power'") {
        "battery".into()
    } else {
        "unknown".into()
    }
}

pub fn collect(image_version: Option<String>) -> Meta {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let commit = {
        let c = output("git", &["rev-parse", "--short=12", "HEAD"]);
        if c.is_empty() { "uncommitted".into() } else { c }
    };
    let dirty = !output("git", &["status", "--porcelain", "--untracked-files=no"]).is_empty();
    Meta {
        harness_version: env!("CARGO_PKG_VERSION"),
        started_unix: now,
        started: output("/bin/date", &["-u", "+%Y-%m-%dT%H:%M:%SZ"]),
        machine: Machine {
            model: sysctl("hw.model"),
            cpu: sysctl("machdep.cpu.brand_string"),
            performance_cores: sysctl("hw.perflevel0.physicalcpu").parse().unwrap_or(0),
            efficiency_cores: sysctl("hw.perflevel1.physicalcpu").parse().unwrap_or(0),
            memory_bytes: sysctl("hw.memsize").parse().unwrap_or(0),
        },
        macos: Macos {
            version: output("/usr/bin/sw_vers", &["-productVersion"]),
            build: output("/usr/bin/sw_vers", &["-buildVersion"]),
        },
        app_commit: if dirty { format!("{commit}-dirty") } else { commit },
        image_version,
        power: Power {
            source: power_source(),
            battery: battery::read(),
        },
    }
}
