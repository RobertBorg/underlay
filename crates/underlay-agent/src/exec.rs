//! Commands from the Mac's terminal (see `underlay_proto::exec`): the
//! `underlay` command connects, says what to run, and gets the command's
//! output and exit status; with a terminal on the Mac's side the command
//! has one here.
//!
//! The command runs as a transient systemd service (`systemd-run`), as the
//! guest's first account unless another is named, in that account's login
//! shell. Not as a child of the agent: the agent's own unit may not gain
//! privileges or write to home directories, and what a person runs must be
//! able to (`sudo`, a build). A service also ends with its connection.

use anyhow::{Context, Result, bail};
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use underlay_proto::exec::{self, Start};

static COUNT: AtomicU32 = AtomicU32::new(0);

pub fn start() {
    let spawned = std::thread::Builder::new().name("exec".into()).spawn(|| match listen() {
        Ok(listener) => accept(&listener),
        Err(e) => eprintln!("listening for the Mac's commands: {e:#}"),
    });
    if let Err(e) = spawned {
        eprintln!("starting the exec thread: {e}");
    }
}

fn listen() -> Result<OwnedFd> {
    // SAFETY: socket(2) with constant arguments; owned right away.
    let fd = unsafe { libc::socket(libc::AF_VSOCK, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error()).context("creating a vsock socket");
    }
    // SAFETY: fd is a new descriptor nothing else owns.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    // SAFETY: a zeroed sockaddr_vm is valid; the fields are set below.
    let mut addr: libc::sockaddr_vm = unsafe { std::mem::zeroed() };
    addr.svm_family = libc::AF_VSOCK as libc::sa_family_t;
    addr.svm_cid = libc::VMADDR_CID_ANY;
    addr.svm_port = exec::PORT;
    // SAFETY: addr is a sockaddr_vm of the size passed.
    let r = unsafe {
        libc::bind(
            fd.as_raw_fd(),
            (&raw const addr).cast(),
            size_of::<libc::sockaddr_vm>() as libc::socklen_t,
        )
    };
    // SAFETY: listen on the bound descriptor.
    if r != 0 || unsafe { libc::listen(fd.as_raw_fd(), 16) } != 0 {
        return Err(std::io::Error::last_os_error()).context("binding the vsock port");
    }
    Ok(fd)
}

fn accept(listener: &OwnedFd) {
    loop {
        // SAFETY: a zeroed sockaddr_vm for accept to fill.
        let mut addr: libc::sockaddr_vm = unsafe { std::mem::zeroed() };
        let mut len = size_of::<libc::sockaddr_vm>() as libc::socklen_t;
        // SAFETY: addr and len describe one sockaddr_vm.
        let fd = unsafe { libc::accept4(listener.as_raw_fd(), (&raw mut addr).cast(), &mut len, libc::SOCK_CLOEXEC) };
        if fd < 0 {
            std::thread::sleep(std::time::Duration::from_millis(200));
            continue;
        }
        // SAFETY: fd is the accepted descriptor, owned here alone.
        let conn = File::from(unsafe { OwnedFd::from_raw_fd(fd) });
        // Commands are the host's to give, not another program's in the guest.
        if addr.svm_cid != libc::VMADDR_CID_HOST {
            eprintln!("a command from CID {}, which is not the host; refused", addr.svm_cid);
            continue;
        }
        let _ = std::thread::Builder::new().name("exec-conn".into()).spawn(move || {
            let mut out = conn.try_clone().ok();
            if let Err(e) = serve(conn) {
                // The Mac's terminal is the place to say so.
                if let Some(out) = out.as_mut() {
                    let _ = exec::write_frame(out, exec::STDERR, format!("underlay: {e:#}\n").as_bytes());
                    let _ = exec::write_frame(out, exec::EXIT, &255i32.to_le_bytes());
                }
            }
        });
    }
}

struct Account {
    name: String,
    uid: u32,
    shell: String,
}

/// The named account, or the first a person has (root where there is none).
fn account(name: &str) -> Result<Account> {
    let passwd = std::fs::read_to_string("/etc/passwd").context("reading /etc/passwd")?;
    let all = passwd.lines().filter_map(|l| {
        let f: Vec<&str> = l.split(':').collect();
        Some(Account {
            name: f.first()?.to_string(),
            uid: f.get(2)?.parse().ok()?,
            shell: f.get(6)?.to_string(),
        })
    });
    let mut all: Vec<Account> = all.collect();
    let at = if name.is_empty() {
        all.iter()
            .position(|a| (1000..60000).contains(&a.uid))
            .or_else(|| all.iter().position(|a| a.uid == 0))
    } else {
        all.iter().position(|a| a.name == name)
    };
    match at {
        Some(i) => Ok(all.swap_remove(i)),
        None if name.is_empty() => bail!("the guest has no account"),
        None => bail!("the guest has no account named {name}"),
    }
}

/// The login shell's arguments that run `argv`, or the shell alone.
fn shell_command(shell: &str, argv: &[String]) -> Vec<String> {
    let name = Path::new(shell).file_name().and_then(|n| n.to_str()).unwrap_or("");
    let mut cmd: Vec<String> = match (argv.is_empty(), name) {
        (true, _) => return vec![shell.into(), "-l".into()],
        (false, "fish") => vec![shell.into(), "-l".into(), "-c".into(), "exec $argv".into()],
        (false, "sh" | "bash" | "zsh" | "dash" | "ksh") => {
            vec![shell.into(), "-l".into(), "-c".into(), "exec \"$@\"".into(), "underlay".into()]
        }
        // A shell whose language is its own: the command, in /bin/sh.
        (false, _) => vec!["/bin/sh".into(), "-l".into(), "-c".into(), "exec \"$@\"".into(), "underlay".into()],
    };
    cmd.extend(argv.iter().cloned());
    cmd
}

fn serve(mut conn: File) -> Result<()> {
    let start = match exec::read_frame(&mut conn)? {
        Some((exec::START, p)) => Start::from_bytes(&p).context("a start that cannot be read")?,
        _ => bail!("no start"),
    };
    let account = account(&start.user)?;
    let unit = format!("underlay-exec-{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed));
    let mut run = Command::new("systemd-run");
    // The words are the person's, as typed: systemd would otherwise put its
    // own environment in place of every ${NAME} in them.
    run.args(["--quiet", "--collect", "--wait", "--service-type=exec", "--expand-environment=no"])
        .arg(format!("--unit={unit}"))
        .arg(format!("--uid={}", account.name));
    // The account's session, where it has one: its bus, and its desktop for
    // a program with a window.
    let runtime = format!("/run/user/{}", account.uid);
    if Path::new(&runtime).is_dir() {
        run.arg(format!("--setenv=XDG_RUNTIME_DIR={runtime}"));
        if Path::new(&runtime).join("bus").exists() {
            run.arg(format!("--setenv=DBUS_SESSION_BUS_ADDRESS=unix:path={runtime}/bus"));
        }
        let wayland = std::fs::read_dir(&runtime).ok().and_then(|d| {
            let mut names: Vec<String> = d.filter_map(|e| e.ok()?.file_name().into_string().ok()).collect();
            names.sort();
            names.into_iter().find(|n| n.starts_with("wayland-") && !n.ends_with(".lock"))
        });
        if let Some(w) = wayland {
            run.arg(format!("--setenv=WAYLAND_DISPLAY={w}"));
        }
    }
    if !start.cwd.is_empty() && Path::new(&start.cwd).is_dir() {
        run.arg(format!("--working-directory={}", start.cwd));
    } else {
        run.arg("--property=WorkingDirectory=~");
    }
    let conn_out = Arc::new(Mutex::new(conn.try_clone()?));
    let done = Arc::new(AtomicBool::new(false));
    let mut outputs = Vec::new();
    // Where the Mac's input goes, and the terminal to resize if there is one.
    let (stdin, master): (File, Option<File>);
    let mut child;
    if let Some(tty) = &start.tty {
        let (m, s) = pty(tty.cols, tty.rows)?;
        run.arg("--pty").arg(format!("--setenv=TERM={}", tty.term));
        run.arg("--").args(shell_command(&account.shell, &start.argv));
        run.stdin(Stdio::from(s.try_clone()?))
            .stdout(Stdio::from(s.try_clone()?))
            .stderr(Stdio::from(s));
        // systemd-run forwards to the terminal that controls it, and hears
        // of its size changing as that terminal's foreground process.
        // SAFETY: setsid and an ioctl on the child's own standard input,
        // between fork and exec.
        unsafe {
            run.pre_exec(|| {
                libc::setsid();
                libc::ioctl(0, libc::TIOCSCTTY, 0);
                Ok(())
            });
        }
        child = run.spawn().context("starting systemd-run")?;
        // The terminal's other end is the child's alone now, so reading
        // ours ends when the child does.
        drop(run);
        outputs.push(pump(m.try_clone()?, exec::STDOUT, conn_out.clone()));
        stdin = m.try_clone()?;
        master = Some(m);
    } else {
        run.arg("--pipe").arg("--").args(shell_command(&account.shell, &start.argv));
        run.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        child = run.spawn().context("starting systemd-run")?;
        drop(run);
        let take = "systemd-run has no pipe";
        outputs.push(pump(File::from(OwnedFd::from(child.stdout.take().context(take)?)), exec::STDOUT, conn_out.clone()));
        outputs.push(pump(File::from(OwnedFd::from(child.stderr.take().context(take)?)), exec::STDERR, conn_out.clone()));
        stdin = File::from(OwnedFd::from(child.stdin.take().context(take)?));
        master = None;
    }
    let pid = child.id();
    let (ended, unit2) = (done.clone(), unit.clone());
    std::thread::Builder::new().name("exec-in".into()).spawn(move || {
        input(conn, stdin, master);
        // The Mac's side went away with the command still running.
        if !ended.load(Ordering::Relaxed) {
            let _ = Command::new("systemctl").args(["stop", "--no-block", &unit2]).status();
            // SAFETY: a signal to the child this connection started.
            unsafe { libc::kill(pid as i32, libc::SIGTERM) };
        }
    })?;
    let status = child.wait()?;
    done.store(true, Ordering::Relaxed);
    for o in outputs {
        let _ = o.join();
    }
    use std::os::unix::process::ExitStatusExt;
    let code = status.code().unwrap_or_else(|| 128 + status.signal().unwrap_or(0));
    let mut out = conn_out.lock().unwrap();
    exec::write_frame(&mut *out, exec::EXIT, &code.to_le_bytes())?;
    // SAFETY: shutdown on a descriptor the file owns; ends the input thread.
    unsafe { libc::shutdown(out.as_raw_fd(), libc::SHUT_RDWR) };
    Ok(())
}

/// A pseudo-terminal of the given size: its controlling end and the other.
fn pty(cols: u16, rows: u16) -> Result<(File, File)> {
    let size = libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    let (mut m, mut s) = (0, 0);
    // SAFETY: openpty fills the two descriptors; no name or termios asked.
    if unsafe { libc::openpty(&mut m, &mut s, std::ptr::null_mut(), std::ptr::null(), &size) } != 0 {
        return Err(std::io::Error::last_os_error()).context("opening a terminal");
    }
    // SAFETY: both are new descriptors nothing else owns; close-on-exec so
    // only the copies made for the child reach it.
    unsafe {
        libc::fcntl(m, libc::F_SETFD, libc::FD_CLOEXEC);
        libc::fcntl(s, libc::F_SETFD, libc::FD_CLOEXEC);
        Ok((File::from(OwnedFd::from_raw_fd(m)), File::from(OwnedFd::from_raw_fd(s))))
    }
}

/// Sends what `from` gives as frames of `kind`, until it ends.
fn pump(mut from: File, kind: u8, to: Arc<Mutex<File>>) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut buf = vec![0u8; 16 * 1024];
        loop {
            match from.read(&mut buf) {
                // A terminal whose other end closed reads as an error.
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if exec::write_frame(&mut *to.lock().unwrap(), kind, &buf[..n]).is_err() {
                        break;
                    }
                }
            }
        }
    })
}

/// The Mac's frames, until its side closes: input, its end, the size.
fn input(mut conn: File, stdin: File, master: Option<File>) {
    let mut stdin = Some(stdin);
    while let Ok(Some((kind, p))) = exec::read_frame(&mut conn) {
        match kind {
            exec::STDIN => {
                if let Some(s) = stdin.as_mut() {
                    let _ = s.write_all(&p);
                }
            }
            // A pipe ends by closing; a terminal by its end-of-file key.
            exec::EOF if master.is_some() => {
                if let Some(s) = stdin.as_mut() {
                    let _ = s.write_all(&[4]);
                }
            }
            exec::EOF => stdin = None,
            exec::RESIZE if p.len() == 4 => {
                if let Some(m) = &master {
                    let size = libc::winsize {
                        ws_col: u16::from_le_bytes([p[0], p[1]]),
                        ws_row: u16::from_le_bytes([p[2], p[3]]),
                        ws_xpixel: 0,
                        ws_ypixel: 0,
                    };
                    // SAFETY: TIOCSWINSZ with a winsize, on the terminal.
                    unsafe { libc::ioctl(m.as_raw_fd(), libc::TIOCSWINSZ, &size) };
                }
            }
            _ => {}
        }
    }
}
