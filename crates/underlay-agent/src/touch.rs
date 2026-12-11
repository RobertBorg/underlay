//! Touch ID on the Mac for Linux's password prompts, where the person
//! switched it on. One PAM line, ahead of the password's, in `sudo` and
//! `polkit-1`:
//!
//! ```text
//! auth sufficient pam_exec.so quiet /usr/lib/underlay/underlay-agent touch
//! ```
//!
//! `underlay-agent touch` asks the agent over `/run/underlay/touch.sock`,
//! the agent asks the app (`touch`: a number, the service, the user, who
//! asks), and the app asks for a finger while Linux is in front. Anything
//! but a yes (no finger, no sensor, no host, a minute gone, the prompt
//! dismissed) and PAM goes on to the password as if the line were not
//! there. The password is never replaced, only spared.
//!
//! Any process may ask: the answer goes back to the one that asked and
//! means something only to PAM, and the Mac says which service and user it
//! is asked about.

use crate::desk::Desks;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use underlay_proto::Bridge;

const SOCKET: &str = "/run/underlay/touch.sock";
const HELPER: &str = "/usr/lib/underlay/underlay-agent touch";
/// How long the Mac has to answer.
const WAIT: Duration = Duration::from_secs(60);

#[derive(Default)]
struct State {
    waiting: HashMap<u32, Sender<bool>>,
    next: u32,
}

static STATE: OnceLock<Mutex<State>> = OnceLock::new();

fn state() -> &'static Mutex<State> {
    STATE.get_or_init(Mutex::default)
}

pub fn start(desks: Desks) {
    let listen = || -> std::io::Result<UnixListener> {
        std::fs::create_dir_all("/run/underlay")?;
        let _ = std::fs::remove_file(SOCKET);
        let l = UnixListener::bind(SOCKET)?;
        std::fs::set_permissions(SOCKET, std::fs::Permissions::from_mode(0o666))?;
        Ok(l)
    };
    let listener = match listen() {
        Ok(l) => l,
        Err(e) => return eprintln!("touch: {SOCKET}: {e}"),
    };
    let spawned = std::thread::Builder::new().name("touch".into()).spawn(move || {
        for conn in listener.incoming().flatten() {
            let desks = desks.clone();
            std::thread::spawn(move || asked(conn, &desks));
        }
    });
    if let Err(e) = spawned {
        eprintln!("starting the touch thread: {e}");
    }
}

/// A bridge message that is this module's: the Mac's answer, or the
/// setting. False for any other.
pub fn from_mac(b: &Bridge) -> bool {
    let f = b.fields();
    match b.topic.as_str() {
        "touch-result" => {
            if let Some(id) = f.first().and_then(|s| s.parse::<u32>().ok())
                && let Some(tx) = state().lock().unwrap().waiting.remove(&id)
            {
                let _ = tx.send(f.get(1) == Some(&"ok"));
            }
            true
        }
        "touch-config" => {
            configure(f.first() == Some(&"on"));
            true
        }
        _ => false,
    }
}

fn word(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')).take(32).collect()
}

fn peer_uid(conn: &UnixStream) -> Option<u32> {
    // SAFETY: a zeroed ucred for getsockopt to fill, with its size.
    let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
    let mut len = size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: cred and len describe one ucred; the descriptor is open.
    let r = unsafe {
        libc::getsockopt(conn.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, (&raw mut cred).cast(), &raw mut len)
    };
    (r == 0).then_some(cred.uid)
}

fn user_name(uid: u32) -> String {
    // SAFETY: getpwuid returns a pointer into static storage or null; the
    // name is copied before any other call could reuse it.
    unsafe {
        let pw = libc::getpwuid(uid);
        if pw.is_null() {
            uid.to_string()
        } else {
            std::ffi::CStr::from_ptr((*pw).pw_name).to_string_lossy().into_owned()
        }
    }
}

/// One `underlay-agent touch`: its line is `SERVICE USER`.
fn asked(mut conn: UnixStream, desks: &Desks) {
    let _ = conn.set_read_timeout(Some(Duration::from_secs(2)));
    let mut line = String::new();
    let Ok(clone) = conn.try_clone() else { return };
    if BufReader::new(clone.take(256)).read_line(&mut line).is_err() {
        return;
    }
    let mut words = line.split_whitespace().map(word);
    let (service, user) = (words.next().unwrap_or_default(), words.next().unwrap_or_default());
    let asker = peer_uid(&conn).map(user_name).unwrap_or_default();
    if service.is_empty() || user.is_empty() {
        return;
    }
    let (tx, rx) = channel();
    let id = {
        let mut s = state().lock().unwrap();
        s.next = s.next.wrapping_add(1);
        let id = s.next;
        s.waiting.insert(id, tx);
        id
    };
    let mut yes = false;
    if desks.send(Bridge::new("touch", format!("{id}\0{service}\0{user}\0{}", word(&asker)))) {
        let asked_at = Instant::now();
        let _ = conn.set_read_timeout(Some(Duration::from_millis(200)));
        let mut gone = false;
        while asked_at.elapsed() < WAIT {
            if let Ok(answer) = rx.try_recv() {
                yes = answer;
                break;
            }
            // Whoever asked left (Ctrl-C at sudo): the Mac need not wait.
            let mut byte = [0u8; 1];
            if matches!(conn.read(&mut byte), Ok(0)) {
                gone = true;
                break;
            }
        }
        if !yes && (gone || asked_at.elapsed() >= WAIT) {
            desks.send(Bridge::new("touch-cancel", id.to_string()));
        }
    }
    state().lock().unwrap().waiting.remove(&id);
    let _ = conn.write_all(if yes { b"ok\n" } else { b"no\n" });
}

/// `underlay-agent touch`, run by `pam_exec`: 0 for the Mac's yes.
pub fn main() -> ! {
    let var = |k: &str| std::env::var(k).unwrap_or_default();
    let ask = || -> std::io::Result<bool> {
        let mut conn = UnixStream::connect(SOCKET)?;
        conn.write_all(format!("{} {}\n", word(&var("PAM_SERVICE")), word(&var("PAM_USER"))).as_bytes())?;
        conn.set_read_timeout(Some(WAIT + Duration::from_secs(5)))?;
        let mut answer = String::new();
        BufReader::new(conn).read_line(&mut answer)?;
        Ok(answer.trim() == "ok")
    };
    let yes = var("PAM_TYPE") == "auth" && ask().unwrap_or(false);
    std::process::exit(if yes { 0 } else { 1 })
}

/// A PAM file with the line or without it.
fn with_line(text: &str, on: bool) -> String {
    let mut lines: Vec<&str> = text.lines().filter(|l| !l.contains(HELPER)).collect();
    let line = format!("auth\t\tsufficient\tpam_exec.so quiet {HELPER}");
    if on {
        let at = usize::from(lines.first().is_some_and(|l| l.starts_with("#%PAM")));
        lines.insert(at, &line);
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

/// The line in each service's PAM file, or out of it. A service whose file
/// is only the distribution's (`/usr/lib/pam.d`) gets its own in `/etc`,
/// which is where a system's changes to one go.
fn configure(on: bool) {
    for service in ["sudo", "polkit-1"] {
        let etc = format!("/etc/pam.d/{service}");
        let current = std::fs::read_to_string(&etc).ok();
        let Some(base) = current.clone().or_else(|| {
            on.then(|| std::fs::read_to_string(format!("/usr/lib/pam.d/{service}")).ok()).flatten()
        }) else {
            continue;
        };
        let wanted = with_line(&base, on);
        if current.as_deref() == Some(wanted.as_str()) {
            continue;
        }
        let tmp = format!("{etc}.underlay");
        let written = std::fs::write(&tmp, &wanted)
            .and_then(|()| std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o644)))
            .and_then(|()| std::fs::rename(&tmp, &etc));
        match written {
            Ok(()) => eprintln!("touch: {etc}: Touch ID on the Mac {}", if on { "asked first" } else { "no longer asked" }),
            Err(e) => eprintln!("touch: {etc}: {e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_line_goes_first_and_comes_out_whole() {
        let sudo = "#%PAM-1.0\nauth\t\tinclude\t\tsystem-auth\naccount\t\tinclude\t\tsystem-auth\n";
        let on = with_line(sudo, true);
        let lines: Vec<&str> = on.lines().collect();
        assert_eq!(lines[0], "#%PAM-1.0");
        assert!(lines[1].starts_with("auth\t\tsufficient\tpam_exec.so") && lines[1].ends_with("underlay-agent touch"));
        assert_eq!(with_line(&on, true), on);
        assert_eq!(with_line(&on, false), sudo);
        assert!(with_line("auth include system-auth\n", true).starts_with("auth\t\tsufficient"));
    }

    #[test]
    fn words_are_plain() {
        assert_eq!(word("polkit-1"), "polkit-1");
        assert_eq!(word("a b\0c;$(x)"), "abcx");
    }
}
