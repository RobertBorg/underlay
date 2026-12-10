//! `underlay`: runs a command in the running Linux machine, from the Mac's
//! terminal.
//!
//!   underlay                    a login shell
//!   underlay make -j8           a command, with this terminal
//!   tar c . | underlay tar x    or with pipes; the exit status is the command's
//!
//! It connects to the socket underlayd made for it (`--exec`), which
//! reaches the agent in the guest (see `underlay_proto::exec`). Run from a
//! folder the Mac shares, the command starts in the same folder as Linux
//! has it, under `/mnt/mac`.

use std::io::{IsTerminal, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use underlay_proto::exec::{self, Start, Tty};

const USAGE: &str = "usage: underlay [-u USER] [--] [COMMAND [ARGUMENT...]]

Runs COMMAND in the running Linux machine, or a login shell without one,
as the machine's first account or USER. From a folder shared with Linux
the command starts in that folder. The exit status is the command's.";

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut user = String::new();
    loop {
        match args.first().map(String::as_str) {
            Some("-h" | "--help") => {
                println!("{USAGE}");
                return;
            }
            Some("-u" | "--user") if args.len() >= 2 => {
                user = args.remove(1);
                args.remove(0);
            }
            Some("--") => {
                args.remove(0);
                break;
            }
            Some(a) if a.starts_with('-') => fail(&format!("unknown option {a}\n{USAGE}"), 2),
            _ => break,
        }
    }
    let Some((conn, socket)) = connect() else {
        fail("no Linux machine is running (open Underlay first)", 1)
    };
    // A terminal that does not say its size is taken for the usual one.
    let tty = (std::io::stdin().is_terminal() && std::io::stdout().is_terminal())
        .then(|| size().unwrap_or((80, 24)))
        .map(|(cols, rows)| Tty {
            cols,
            rows,
            term: std::env::var("TERM").unwrap_or_else(|_| "xterm-256color".into()),
        });
    let start = Start {
        tty: tty.clone(),
        user,
        cwd: guest_cwd(&socket).unwrap_or_default(),
        argv: args,
    };
    let out = Arc::new(Mutex::new(conn.try_clone().unwrap_or_else(|e| fail(&e.to_string(), 1))));
    if exec::write_frame(&mut *out.lock().unwrap(), exec::START, &start.to_bytes()).is_err() {
        fail("the Linux machine is not answering (still starting?)", 1);
    }
    let raw = tty.as_ref().and_then(|_| Raw::enter());
    if let Some((cols, rows)) = tty.map(|t| (t.cols, t.rows)) {
        let out = out.clone();
        std::thread::spawn(move || resize(&out, (cols, rows)));
    }
    std::thread::spawn(move || input(&out));
    let code = output(conn, raw.is_some());
    drop(raw);
    match code {
        Some(code) => std::process::exit(code),
        None => fail("the connection to Linux ended", 255),
    }
}

fn fail(why: &str, code: i32) -> ! {
    eprintln!("underlay: {why}");
    std::process::exit(code)
}

/// The running machine's socket: the one named, or the one in the app's
/// folder in the temporary directory (`underlay-PID/exec.sock`).
fn connect() -> Option<(UnixStream, PathBuf)> {
    if let Some(path) = std::env::var_os("UNDERLAY_EXEC").map(PathBuf::from) {
        return UnixStream::connect(&path).ok().map(|s| (s, path));
    }
    let entries = std::fs::read_dir(temp_dir()).ok()?;
    entries
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("underlay-"))
        .map(|e| e.path().join("exec.sock"))
        .find_map(|path| UnixStream::connect(&path).ok().map(|s| (s, path)))
}

/// The user's temporary directory, also where TMPDIR does not say.
fn temp_dir() -> PathBuf {
    let mut buf = vec![0u8; 1024];
    // SAFETY: confstr writes at most the length given, NUL-terminated.
    let n = unsafe { libc::confstr(libc::_CS_DARWIN_USER_TEMP_DIR, buf.as_mut_ptr().cast(), buf.len()) };
    if n > 1 && n <= buf.len() {
        buf.truncate(n - 1);
        if let Ok(s) = String::from_utf8(buf) {
            return PathBuf::from(s);
        }
    }
    std::env::temp_dir()
}

/// This folder as the guest has it, if the Mac shares it: underlayd lists
/// the shared folders beside the socket, a name and a path to the line.
fn guest_cwd(socket: &Path) -> Option<String> {
    let cwd = std::env::current_dir().ok()?;
    let mut list = socket.as_os_str().to_owned();
    list.push(".shares");
    let list = std::fs::read_to_string(list).ok()?;
    list.lines()
        .filter_map(|l| l.split_once('\t'))
        .filter_map(|(name, root)| Some((name, cwd.strip_prefix(root).ok()?, root.len())))
        .max_by_key(|&(_, _, len)| len)
        .map(|(name, rest, _)| Path::new("/mnt/mac").join(name).join(rest).to_string_lossy().into_owned())
}

/// The terminal's size, columns and rows.
fn size() -> Option<(u16, u16)> {
    // SAFETY: TIOCGWINSZ fills the winsize given.
    let mut w: libc::winsize = unsafe { std::mem::zeroed() };
    (unsafe { libc::ioctl(1, libc::TIOCGWINSZ, &mut w) } == 0 && w.ws_col > 0).then_some((w.ws_col, w.ws_row))
}

/// The terminal passing every key on, until dropped.
struct Raw(libc::termios);

impl Raw {
    fn enter() -> Option<Raw> {
        // SAFETY: tcgetattr fills the termios given; cfmakeraw edits a copy.
        unsafe {
            let mut t: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(0, &mut t) != 0 {
                return None;
            }
            let saved = t;
            libc::cfmakeraw(&mut t);
            (libc::tcsetattr(0, libc::TCSANOW, &t) == 0).then_some(Raw(saved))
        }
    }
}

impl Drop for Raw {
    fn drop(&mut self) {
        // SAFETY: the termios this terminal had.
        unsafe { libc::tcsetattr(0, libc::TCSANOW, &self.0) };
    }
}

/// Tells the guest when the terminal's size changes.
fn resize(out: &Mutex<UnixStream>, mut last: (u16, u16)) {
    loop {
        std::thread::sleep(std::time::Duration::from_millis(200));
        let Some(now) = size() else { continue };
        if now != last {
            last = now;
            let mut p = now.0.to_le_bytes().to_vec();
            p.extend_from_slice(&now.1.to_le_bytes());
            if exec::write_frame(&mut *out.lock().unwrap(), exec::RESIZE, &p).is_err() {
                return;
            }
        }
    }
}

/// Standard input, to the guest, and its end.
fn input(out: &Mutex<UnixStream>) {
    let mut buf = vec![0u8; 16 * 1024];
    let mut stdin = std::io::stdin().lock();
    loop {
        match stdin.read(&mut buf) {
            Ok(0) | Err(_) => {
                let _ = exec::write_frame(&mut *out.lock().unwrap(), exec::EOF, &[]);
                return;
            }
            Ok(n) => {
                if exec::write_frame(&mut *out.lock().unwrap(), exec::STDIN, &buf[..n]).is_err() {
                    return;
                }
            }
        }
    }
}

/// The guest's frames, to standard output and error, until the exit
/// status; `None` if the connection ends without one.
fn output(mut conn: UnixStream, raw: bool) -> Option<i32> {
    let (mut stdout, mut stderr) = (std::io::stdout().lock(), std::io::stderr().lock());
    loop {
        match exec::read_frame(&mut conn).ok()?? {
            (exec::STDOUT, p) => {
                // A reader that went away (`| head`) ends the command.
                if stdout.write_all(&p).and_then(|()| stdout.flush()).is_err() {
                    // SAFETY: shutdown on the connection's descriptor.
                    unsafe { libc::shutdown(conn.as_raw_fd(), libc::SHUT_RDWR) };
                    return Some(141);
                }
            }
            // What the agent itself says, with a raw terminal, needs its
            // line ends spelt out.
            (exec::STDERR, p) if raw => {
                let _ = stderr.write_all(String::from_utf8_lossy(&p).replace('\n', "\r\n").as_bytes());
            }
            (exec::STDERR, p) => {
                let _ = stderr.write_all(&p);
            }
            (exec::EXIT, p) if p.len() == 4 => return Some(i32::from_le_bytes([p[0], p[1], p[2], p[3]])),
            _ => {}
        }
    }
}
