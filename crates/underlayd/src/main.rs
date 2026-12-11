//! `underlayd`: one Linux guest on libkrun, with its display, input and
//! devices wired to the Mac.
//!
//! The app starts it with the control socket and display service it has
//! set up (see `underlay-proto`). Without them it runs headless, which is
//! how the harness and development use it.

mod agent;
mod control;
mod display;
mod forward;
mod diskkey;
mod hostopen;
mod input;
mod krun;
mod mach;
mod pacing;
mod shaders;

use anyhow::{Context, Result, bail};
use clap::Parser;
use std::ffi::CString;
use std::io::ErrorKind;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::FileTypeExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum Pace {
    Host,
    Guest,
}

#[derive(Parser)]
#[command(version, about)]
struct Args {
    /// Guest kernel, a raw arm64 Image, booted directly. Without one the
    /// VM's EFI firmware boots the disk, as a PC would.
    #[arg(long)]
    kernel: Option<PathBuf>,
    #[arg(long, requires = "kernel")]
    initrd: Option<PathBuf>,
    /// Kernel command line, with --kernel.
    #[arg(long, default_value = "console=hvc0 root=/dev/vda rw rootwait")]
    cmdline: String,
    /// Root disk image.
    #[arg(long)]
    disk: PathBuf,
    #[arg(long, default_value_t = 6)]
    cpus: u8,
    /// Guest memory in MiB.
    #[arg(long, default_value_t = 8192)]
    memory: u32,
    /// Displays, as WIDTHxHEIGHT[@HZ][,off], one scanout each in order. The
    /// app turns them on and off as screens come and go; ",off" starts one
    /// disconnected.
    #[arg(long = "display", default_value = "2560x1440@120")]
    displays: Vec<DisplayMode>,
    /// Gives the guest a multitouch touchpad of this surface, WIDTHxHEIGHT
    /// in hundredths of a millimetre, which the app feeds the Mac's
    /// trackpad to.
    #[arg(long, value_parser = parse_size)]
    touchpad: Option<(i32, i32)>,
    /// Network through a vfkit-style unixgram socket (gvproxy -listen-vfkit).
    #[arg(long)]
    net: Option<PathBuf>,
    /// Where KosmicKrisp logs the shaders it compiles; compiled again at
    /// start so Metal's cache has them before the guest asks (shaders.rs).
    #[arg(long)]
    shader_log: Option<PathBuf>,
    /// More shader sources to compile at start, as the log holds them.
    #[arg(long = "shader-seed")]
    shader_seeds: Vec<PathBuf>,
    /// Shares a host directory as virtiofs: TAG=PATH.
    #[arg(long = "share")]
    shares: Vec<String>,
    /// The user and group every file in a shared folder belongs to in the
    /// guest: UID:GID.
    #[arg(long, value_name = "UID:GID", default_value = "1000:1000", value_parser = parse_owner)]
    share_owner: (u32, u32),
    /// Shares a host directory as virtiofs that the guest cannot write:
    /// TAG=PATH. The app shares its package repository this way.
    #[arg(long = "share-ro")]
    shares_ro: Vec<String>,
    /// gvproxy's API socket (its -listen): the Mac's localhost is then
    /// forwarded to every port something in the guest listens on.
    #[arg(long)]
    forward: Option<PathBuf>,
    /// A socket to make, whose connections reach the guest's agent: the
    /// `underlay` command runs commands in the guest through it. The
    /// shared folders are listed beside it, in PATH.shares, for that
    /// command to place itself.
    #[arg(long)]
    exec: Option<PathBuf>,
    /// A private Unix socket for the app's camera stream to the guest.
    #[arg(long)]
    webcam: Option<PathBuf>,
    /// Lets the guest have the Mac open a web address, or show a shared
    /// file in the Finder (`mac-open` there).
    #[arg(long)]
    host_open: bool,
    /// A folder listing the Mac's applications the guest may open or bring
    /// to the front (`mac-open --app`): `apps.tsv` and an icon for each.
    #[arg(long, value_name = "DIR")]
    mac_apps: Option<PathBuf>,
    /// A file holding the key of the guest's encrypted disk, for its
    /// initramfs, in place of asking the app (and so the keychain).
    #[arg(long, value_name = "FILE")]
    disk_key_file: Option<PathBuf>,
    /// A file holding the passphrase of the guest's encrypted disk: tried
    /// after the key, and given with it when the disk is first encrypted.
    #[arg(long, value_name = "FILE")]
    disk_pass_file: Option<PathBuf>,
    /// Where the guest console goes.
    #[arg(long)]
    console: Option<PathBuf>,
    /// The app's control socket.
    #[arg(long)]
    control: Option<PathBuf>,
    /// The Mach service the app checked in for display frames.
    #[arg(long)]
    display_service: Option<String>,
    /// Vulkan ICD manifest for the host GPU driver.
    #[arg(long)]
    icd: Option<PathBuf>,
    /// libkrun log level, 0 (off) to 5 (trace).
    #[arg(long, default_value_t = 2)]
    krun_log: u32,
    /// What paces the guest's frames: the Mac's display, through the app
    /// (needs a guest booted with virtio_gpu.host_vblank=1), or the guest's
    /// own vblank timer.
    #[arg(long, value_enum, default_value_t = Pace::Host)]
    pace: Pace,
}

#[derive(Clone, Copy)]
struct DisplayMode {
    width: u32,
    height: u32,
    hz: u32,
    on: bool,
}

impl std::str::FromStr for DisplayMode {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        let bad = || format!("{s:?} is not WIDTHxHEIGHT[@HZ][,off]");
        let (mode, on) = match s.strip_suffix(",off") {
            Some(m) => (m, false),
            None => (s, true),
        };
        let (size, hz) = mode.split_once('@').unwrap_or((mode, "60"));
        let (w, h) = size.split_once('x').ok_or_else(bad)?;
        let p = |v: &str| v.parse::<u32>().ok().filter(|&n| n > 0).ok_or_else(bad);
        Ok(DisplayMode {
            width: p(w)?,
            height: p(h)?,
            hz: p(hz)?,
            on,
        })
    }
}

fn parse_size(s: &str) -> Result<(i32, i32), String> {
    let bad = || format!("{s:?} is not WIDTHxHEIGHT");
    let (w, h) = s.split_once('x').ok_or_else(bad)?;
    let p = |v: &str| v.parse::<i32>().ok().filter(|&n| n > 0).ok_or_else(bad);
    Ok((p(w)?, p(h)?))
}

fn cstr(p: &Path) -> Result<CString> {
    Ok(CString::new(p.as_os_str().as_bytes())?)
}

/// Takes an exclusive lock on the disk image for as long as the process
/// lives, so a second VM cannot boot the same disk and corrupt it. libkrun
/// opens the image itself; the lock is on a descriptor of our own, which
/// is never closed.
fn lock_disk(path: &Path) -> Result<()> {
    use std::os::fd::AsRawFd;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .open(path)
        .with_context(|| format!("opening {}", path.display()))?;
    // SAFETY: flock on a descriptor we own.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        let e = std::io::Error::last_os_error();
        if e.raw_os_error() == Some(libc::EWOULDBLOCK) {
            eprintln!("Error: {} is in use by another VM", path.display());
            std::process::exit(underlay_proto::DISK_IN_USE_EXIT_CODE.into());
        }
        return Err(e).with_context(|| format!("locking {}", path.display()));
    }
    std::mem::forget(file);
    Ok(())
}

fn parse_owner(s: &str) -> Result<(u32, u32), String> {
    let (uid, gid) = s.split_once(':').ok_or("not UID:GID")?;
    Ok((uid.parse().map_err(|_| "not a user number")?, gid.parse().map_err(|_| "not a group number")?))
}

/// A VM reboot reuses the app's runtime directory. libkrun leaves its
/// socket there, so reclaim it once the previous listener has gone away.
fn prepare_webcam_socket(path: &Path) -> Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if !metadata.file_type().is_socket() => bail!("{} is not a webcam socket", path.display()),
        Ok(_) => (),
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error).with_context(|| format!("checking webcam socket {}", path.display())),
    }

    match UnixStream::connect(path) {
        Ok(_) => bail!("webcam socket {} is already listening", path.display()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) if error.kind() == ErrorKind::ConnectionRefused => {
            std::fs::remove_file(path).with_context(|| format!("removing stale webcam socket {}", path.display()))
        }
        Err(error) => Err(error).with_context(|| format!("checking webcam socket {}", path.display())),
    }
}

fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let args = Args::parse();
    if args.displays.len() > underlay_proto::MAX_SCANOUTS as usize {
        bail!("at most {} displays", underlay_proto::MAX_SCANOUTS);
    }

    // Without --icd: the one in the app this is a helper of, and only then
    // the one in the tree it was built from, which no other Mac has.
    let icd = args.icd.clone().unwrap_or_else(|| {
        let bundled = std::env::current_exe()
            .ok()
            .and_then(|exe| Some(exe.parent()?.parent()?.join("Resources/vulkan/kosmickrisp_icd.json")))
            .filter(|p| p.exists());
        bundled.unwrap_or_else(|| {
            PathBuf::from(env!("UNDERLAY_VENDOR_PREFIX")).join("share/vulkan/icd.d/kosmickrisp_mesa_icd.aarch64.json")
        })
    });
    if !icd.exists() {
        bail!("no Vulkan ICD at {}", icd.display());
    }
    // SAFETY: still single-threaded; the Vulkan loader reads this when
    // virglrenderer starts, after krun_start_enter.
    unsafe { std::env::set_var("VK_DRIVER_FILES", &icd) };
    shaders::count();
    if let Some(log) = &args.shader_log {
        shaders::start(log, &args.shader_seeds);
    }

    // The app's end of things first: if it is gone there is nothing to show.
    let sink = args.display_service.as_deref().map(mach::Sink::look_up).transpose()?;
    let control = args.control.as_deref().map(control::Control::connect).transpose()?;

    let k = |what, r| krun::check(what, r);
    // SAFETY (all krun calls below): valid context id, C strings that
    // outlive the call, structs that libkrun copies.
    unsafe {
        k("krun_set_log_level", krun::krun_set_log_level(args.krun_log))?;
    }
    let ctx = k("krun_create_ctx", unsafe { krun::krun_create_ctx() })? as u32;
    unsafe {
        k(
            "krun_set_vm_config",
            krun::krun_set_vm_config(ctx, args.cpus, args.memory),
        )?;
        let flags = krun::VIRGLRENDERER_VENUS
            | krun::VIRGLRENDERER_NO_VIRGL
            | krun::VIRGLRENDERER_RENDER_SERVER
            | krun::VIRGLRENDERER_THREAD_SYNC
            | krun::VIRGLRENDERER_USE_ASYNC_FENCE_CB;
        // Host-visible GPU memory the guest can map: 4 GiB of address space.
        k(
            "krun_set_gpu_options2",
            krun::krun_set_gpu_options2(ctx, flags, 4 << 30),
        )?;
        for d in &args.displays {
            let id = k("krun_add_display", krun::krun_add_display(ctx, d.width, d.height))? as u32;
            k(
                "krun_display_set_refresh_rate",
                krun::krun_display_set_refresh_rate(ctx, id, d.hz),
            )?;
        }
    }
    let states = (args.displays.iter().enumerate())
        .map(|(i, d)| underlay_proto::DisplayState {
            scanout: i as u32,
            enabled: d.on,
            width: d.width,
            height: d.height,
            refresh_hz: d.hz,
            ..Default::default()
        })
        .collect();
    let displays: &'static display::Displays = Box::leak(Box::new(display::Displays::new(states)?));
    // Without an app there is nobody to say when a frame is shown.
    let presents = match (&args.pace, &args.control) {
        (Pace::Host, Some(_)) => Some(pacing::Presents::new()?),
        _ => None,
    };
    let display: &'static mut display::Display = Box::leak(Box::new(display::Display::new(displays, presents, sink)?));
    let backend = display.backend();
    unsafe {
        k(
            "krun_set_display_backend",
            krun::krun_set_display_backend(
                ctx,
                (&backend as *const krun::krun_display_backend).cast(),
                size_of_val(&backend),
            ),
        )?;
    }
    let inputs = input::add(ctx, args.displays.len() as u8, args.touchpad)?;

    lock_disk(&args.disk)?;
    let disk = cstr(&args.disk)?;
    unsafe {
        k(
            "krun_add_disk",
            krun::krun_add_disk(ctx, c"root".as_ptr(), disk.as_ptr(), false),
        )?
    };
    if let Some(net) = &args.net {
        let path = cstr(net)?;
        let mut mac = [0x5a, 0x94, 0xef, 0xe4, 0x0c, 0xee];
        unsafe {
            k(
                "krun_add_net_unixgram",
                krun::krun_add_net_unixgram(
                    ctx,
                    path.as_ptr(),
                    -1,
                    mac.as_mut_ptr(),
                    krun::COMPAT_NET_FEATURES,
                    krun::NET_FLAG_VFKIT,
                ),
            )?;
        }
    }
    // Sound plays through the Mac's default output (patch 0012); a unit is
    // opened only while the guest has a stream prepared.
    unsafe { k("krun_set_snd_device", krun::krun_set_snd_device(ctx, true))? };
    let agent = agent::Agent::listen()?;
    let agent_path = cstr(&agent.path)?;
    unsafe {
        k(
            "krun_add_vsock_port",
            krun::krun_add_vsock_port(ctx, underlay_proto::agent::PORT, agent_path.as_ptr()),
        )?
    };
    if let Some(api) = &args.forward {
        agent.set_forward(api.clone());
    }
    // The Mac's folders the guest has, by the name under /mnt/mac.
    let mac_shares: Vec<(String, PathBuf)> = args
        .shares
        .iter()
        .chain(&args.shares_ro)
        .filter_map(|s| s.split_once('='))
        .filter_map(|(tag, path)| Some((tag.strip_prefix("mac-")?.to_string(), PathBuf::from(path))))
        .collect();
    if let Some(path) = &args.exec {
        let _ = std::fs::remove_file(path);
        let list: String = mac_shares.iter().map(|(name, path)| format!("{name}\t{}\n", path.display())).collect();
        let mut beside = path.clone().into_os_string();
        beside.push(".shares");
        std::fs::write(&beside, list).with_context(|| format!("writing {}", Path::new(&beside).display()))?;
        let path = cstr(path)?;
        unsafe {
            k(
                "krun_add_vsock_port2",
                krun::krun_add_vsock_port2(ctx, underlay_proto::exec::PORT, path.as_ptr(), true),
            )?
        };
    }
    if let Some(path) = &args.webcam {
        prepare_webcam_socket(path)?;
        let path = cstr(path)?;
        unsafe {
            k(
                "krun_add_vsock_port2 (webcam)",
                krun::krun_add_vsock_port2(ctx, underlay_proto::WEBCAM_PORT, path.as_ptr(), true),
            )?
        };
    }
    {
        let files = diskkey::Files { key: args.disk_key_file.clone(), pass: args.disk_pass_file.clone() };
        let path = cstr(&diskkey::listen(agent, files)?)?;
        unsafe {
            k(
                "krun_add_vsock_port",
                krun::krun_add_vsock_port(ctx, underlay_proto::exec::DISK_PORT, path.as_ptr()),
            )?
        };
    }
    if args.host_open {
        let path = cstr(&hostopen::listen(mac_shares, args.mac_apps.clone())?)?;
        unsafe {
            k(
                "krun_add_vsock_port",
                krun::krun_add_vsock_port(ctx, underlay_proto::exec::OPEN_PORT, path.as_ptr()),
            )?
        };
    }
    let shares = args.shares.iter().map(|s| (s, false));
    // A Mac folder's files belong to the Mac's user, whose ids mean nothing
    // in the guest. There they all have one owner, the guest's first
    // account unless told otherwise: with one owner, not whoever asks, the
    // guest can cache what it learns of a file, which is most of what
    // makes a shared folder quick.
    let (uid, gid) = args.share_owner;
    unsafe { k("krun_set_virtiofs_simplified_owner", krun::krun_set_virtiofs_simplified_owner(uid, gid))? };
    for (share, read_only) in shares.chain(args.shares_ro.iter().map(|s| (s, true))) {
        let (tag, path) = share
            .split_once('=')
            .with_context(|| format!("--share {share:?} is not TAG=PATH"))?;
        let (tag, path) = (CString::new(tag)?, cstr(Path::new(path))?);
        // The simplified semantics: the guest's users can write where the
        // Mac's can, and nothing is recorded in extended attributes.
        unsafe {
            k(
                "krun_add_virtiofs4",
                krun::krun_add_virtiofs4(
                    ctx,
                    tag.as_ptr(),
                    path.as_ptr(),
                    0,
                    read_only,
                    krun::KRUN_SEMANTICS_LINUX_SIMPLIFIED,
                ),
            )?
        };
    }
    unsafe {
        k(
            "krun_set_reset_exit_code",
            krun::krun_set_reset_exit_code(ctx, underlay_proto::RESET_EXIT_CODE),
        )?;
    }
    if let Some(kernel) = &args.kernel {
        let kernel = cstr(kernel)?;
        let initrd = args.initrd.as_deref().map(cstr).transpose()?;
        let cmdline = CString::new(args.cmdline.clone())?;
        unsafe {
            k(
                "krun_set_kernel",
                krun::krun_set_kernel(
                    ctx,
                    kernel.as_ptr(),
                    krun::KERNEL_FORMAT_RAW,
                    initrd.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()),
                    cmdline.as_ptr(),
                ),
            )?;
        }
    }
    if let Some(console) = &args.console {
        let c = cstr(console)?;
        unsafe {
            k(
                "krun_set_console_output",
                krun::krun_set_console_output(ctx, c.as_ptr()),
            )?
        };
    }
    let shutdown = k("krun_get_shutdown_eventfd", unsafe {
        krun::krun_get_shutdown_eventfd(ctx)
    })?;
    if let Some(control) = control {
        agent.set_app(control.writer()?);
        shaders::report(agent);
        control.serve(inputs, displays, presents, agent, shutdown);
    }

    log::info!("starting the guest: {} vCPUs, {} MiB", args.cpus, args.memory);
    // Returns only on failure; a guest power-off exits the process.
    let ret = unsafe { krun::krun_start_enter(ctx) };
    krun::check("krun_start_enter", ret)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    #[test]
    fn webcam_socket_can_be_reused_after_the_previous_vm_exits() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("underlay-webcam-test-{}", std::process::id()));
        std::fs::create_dir(&dir)?;
        let path = dir.join("camera.sock");
        let result = (|| {
            let listener = UnixListener::bind(&path)?;
            assert!(prepare_webcam_socket(&path).is_err());
            assert!(path.exists());
            drop(listener);

            prepare_webcam_socket(&path)?;
            drop(UnixListener::bind(&path)?);
            std::fs::remove_file(&path)?;

            std::fs::write(&path, "keep this file")?;
            assert!(prepare_webcam_socket(&path).is_err());
            assert_eq!(std::fs::read_to_string(&path)?, "keep this file");
            Ok(())
        })();
        std::fs::remove_dir_all(&dir)?;
        result
    }
}
