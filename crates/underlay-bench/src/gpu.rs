//! The `gpu` suite: the guest's graphics run on the Mac's GPU, with no
//! software fallback anywhere, and a Vulkan client reaches the screen at
//! the display's rate.
//!
//! It reaches the guest through a command the user gives (`ssh ...` to the
//! guest, as root or as the user of the graphical session) and checks:
//!
//! - Vulkan: `vulkaninfo --summary` lists a device that is not a CPU;
//! - the compositor: the renderer Hyprland's log names is not a software
//!   one (llvmpipe, softpipe, lavapipe) and runs on that device;
//! - a client: vkcube in the session, while the `frames` suite records what
//!   the app showed.

use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};
use serde::Serialize;

use crate::frames;
use crate::idle::Check;

pub struct Options {
    pub duration_s: u32,
    pub warmup_s: u32,
    pub label: String,
    pub app: String,
    /// Runs a command in the guest: the command line is appended.
    pub guest: String,
}

#[derive(Debug, Serialize)]
pub struct Device {
    pub name: String,
    pub kind: String,
    pub driver: String,
}

#[derive(Debug, Serialize)]
pub struct Result_ {
    pub suite: &'static str,
    pub schema: u32,
    pub label: String,
    pub devices: Vec<Device>,
    /// The renderer the compositor reported, from its log.
    pub compositor_renderer: Option<String>,
    pub frames: frames::Result_,
    pub checks: Vec<Check>,
}

/// Prints what the checks need, one `key=value` per line. Runs as root or
/// as the session's user.
const PROBE: &str = r#"
vulkaninfo --summary 2>/dev/null | awk -F' = ' '
  /deviceName/ {n=$2} /deviceType/ {t=$2} /driverName/ {print "device=" n "|" t "|" $2}'
pid=$(pgrep -xo Hyprland) || { echo "error=Hyprland is not running"; exit 0; }
user=$(stat -c %U /proc/$pid)
uid=$(id -u "$user")
run=/run/user/$uid
echo "user=$user"
echo "runtime=$run"
for s in "$run"/wayland-*; do
  case $s in *.lock) ;; *) echo "wayland=${s##*/}"; break ;; esac
done
log=$(ls -t "$run"/hypr/*/hyprland.log 2>/dev/null | head -1)
[ -n "$log" ] && sed -n 's/.*[^A-Za-z]Renderer: /renderer=/p' "$log" | head -1
"#;

fn guest_output(guest: &str, script: &str) -> Result<String> {
    let mut child = Command::new("/bin/sh")
        .args(["-c", &format!("{guest} sh -s")])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .with_context(|| format!("starting {guest}"))?;
    child
        .stdin
        .take()
        .context("the guest command's stdin")?
        .write_all(script.as_bytes())?;
    let out = child.wait_with_output()?;
    if !out.status.success() {
        bail!("{guest}: exited with {}", out.status);
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn software(renderer: &str) -> bool {
    let r = renderer.to_ascii_lowercase();
    ["llvmpipe", "softpipe", "lavapipe", "swrast"]
        .iter()
        .any(|s| r.contains(s))
}

pub fn run(o: Options) -> Result<Result_> {
    let probe = guest_output(&o.guest, PROBE)?;
    let field = |k: &str| -> Vec<String> {
        probe
            .lines()
            .filter_map(|l| l.strip_prefix(k).and_then(|v| v.strip_prefix('=')))
            .map(str::to_owned)
            .collect()
    };
    if let Some(e) = field("error").first() {
        bail!("in the guest: {e}");
    }
    let devices: Vec<Device> = field("device")
        .iter()
        .filter_map(|d| {
            let mut p = d.splitn(3, '|');
            Some(Device {
                name: p.next()?.trim().into(),
                kind: p.next()?.trim().into(),
                driver: p.next()?.trim().into(),
            })
        })
        .collect();
    let renderer = field("renderer").into_iter().next();
    let first = |k: &str| field(k).into_iter().next();
    let (user, runtime, wayland) = match (first("user"), first("runtime"), first("wayland")) {
        (Some(u), Some(r), Some(w)) => (u, r, w),
        _ => bail!("no Wayland session found in the guest"),
    };

    let mut checks = Vec::new();
    let gpus: Vec<&Device> = devices.iter().filter(|d| !d.kind.contains("CPU")).collect();
    checks.push(Check {
        name: "Vulkan on a GPU",
        target: "a device that is not a CPU".into(),
        value: Some(gpus.len() as f64),
        pass: Some(!gpus.is_empty()),
    });
    let on_gpu = renderer
        .as_deref()
        .is_some_and(|r| !software(r) && gpus.iter().any(|d| r.contains(&d.name)));
    checks.push(Check {
        name: "compositor on the GPU",
        target: "renderer is the Vulkan device, not software".into(),
        value: None,
        pass: Some(on_gpu),
    });

    // vkcube for the whole recording and a little more; stopped by name
    // afterwards too, since ending ssh does not end it.
    let limit = o.warmup_s + o.duration_s + 10;
    let env = format!("XDG_RUNTIME_DIR={runtime} WAYLAND_DISPLAY={wayland}");
    let remote = format!(
        "if [ \"$(id -u)\" = 0 ]; then exec runuser -u {user} -- env {env} timeout {limit} vkcube --wsi wayland; \
         else exec env {env} timeout {limit} vkcube --wsi wayland; fi"
    );
    let stop = format!("{} 'pkill -x vkcube; true'", o.guest);
    let _ = Command::new("/bin/sh").args(["-c", &stop]).status();
    let recorded = frames::run(frames::Options {
        duration_s: o.duration_s,
        label: o.label.clone(),
        app: o.app,
        workload: Some(format!("{} '{remote}'", o.guest)),
        warmup_s: o.warmup_s,
        trace: None,
    });
    let _ = Command::new("/bin/sh").args(["-c", &stop]).status();
    let (frames, _) = recorded?;
    checks.extend(frames.checks.iter().map(|c| Check {
        name: c.name,
        target: format!("vkcube, {}", c.target),
        value: c.value,
        pass: c.pass,
    }));

    Ok(Result_ {
        suite: "gpu",
        schema: 1,
        label: o.label,
        devices,
        compositor_renderer: renderer,
        frames,
        checks,
    })
}

#[cfg(test)]
mod tests {
    use super::software;

    #[test]
    fn software_renderers_are_recognised() {
        assert!(software("llvmpipe (LLVM 20.1.8, 128 bits)"));
        assert!(software(
            "zink Vulkan 1.4(llvmpipe (LLVM 20.1.8, 128 bits) (MESA_LLVMPIPE))"
        ));
        assert!(!software(
            "zink Vulkan 1.4(Virtio-GPU Venus (Apple M4 Pro) (MESA_KOSMICKRISP))"
        ));
    }
}
