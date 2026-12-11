//! `mac-open`: has the Mac open something from the guest. A web address
//! goes to the Mac's browser; a folder the Mac shares (under `/mnt/mac`)
//! opens in the Finder, and a file in one is shown there. The host decides
//! what it will open (underlayd, `hostopen`); this only asks.
//!
//! `mac-open --app ID` starts one of the Mac's applications, or brings it
//! to the front; which ones is the person's choice in the app's settings,
//! and `mac-open --apps` lists them. Each also has a launcher entry (see
//! `macapps`).

use std::io::{Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use underlay_proto::exec::{OPEN_PORT, Open};

pub fn main(args: &[String]) -> ! {
    let code = match args {
        [a] if a == "-h" || a == "--help" => {
            println!("usage: mac-open [URL | PATH]\n       mac-open --app ID [ADDRESS]\n       mac-open --apps\n\nOpens a web address in the Mac's browser, or shows a file or folder\nthat is in a folder shared with the Mac (/mnt/mac) in the Finder.\nWithout an argument, the folder you are in.\n\n--app starts one of the Mac's applications, or brings it to the front,\nand hands it an address in a scheme of its own (spotify:...) if one is\ngiven. --apps lists the applications the Mac lets Linux open: those\nchosen in Underlay's settings, under Sharing.");
            0
        }
        [a] if a == "--apps" => match crate::macapps::fetch() {
            Ok(apps) => {
                for app in apps {
                    println!("{}\t{}", app.id, app.name);
                }
                0
            }
            Err(e) => {
                eprintln!("mac-open: the Mac did not answer: {e}");
                1
            }
        },
        [a, id] if a == "--app" => answer(&Open::App {
            id: app_id(id),
            url: String::new(),
        }),
        [a, id, url] if a == "--app" => answer(&Open::App {
            id: app_id(id),
            url: url.clone(),
        }),
        [] => run("."),
        [a] => run(a),
        _ => {
            eprintln!("mac-open: one thing at a time");
            2
        }
    };
    std::process::exit(code)
}

fn run(what: &str) -> i32 {
    let request = if what.starts_with("http://") || what.starts_with("https://") {
        Open::Url(what.to_string())
    } else if what.split_once("://").is_some_and(|(scheme, _)| scheme.bytes().all(|b| b.is_ascii_alphanumeric())) {
        eprintln!("mac-open: {what}: only http and https addresses go to the Mac");
        return 1;
    } else {
        match shared(Path::new(what)) {
            Ok(o) => o,
            Err(e) => {
                eprintln!("mac-open: {what}: {e}");
                return 1;
            }
        }
    };
    answer(&request)
}

/// An application by its identifier, or by its name as `--apps` gives it.
fn app_id(given: &str) -> String {
    if given.contains('.') {
        return given.to_string();
    }
    crate::macapps::fetch()
        .ok()
        .and_then(|apps| apps.into_iter().find(|a| a.name.eq_ignore_ascii_case(given)))
        .map_or_else(|| given.to_string(), |a| a.id)
}

fn answer(request: &Open) -> i32 {
    match ask(request) {
        Ok(answer) if answer == "ok" => 0,
        Ok(answer) => {
            eprintln!("mac-open: {answer}");
            1
        }
        Err(e) => {
            eprintln!("mac-open: the Mac did not answer: {e}");
            1
        }
    }
}

/// The path as the Mac knows it: which shared folder, and where in it.
fn shared(path: &Path) -> Result<Open, String> {
    let path = path.canonicalize().map_err(|e| e.to_string())?;
    let mounts = std::fs::read_to_string("/proc/self/mountinfo").map_err(|e| e.to_string())?;
    let mut best: Option<(PathBuf, String)> = None;
    for line in mounts.lines() {
        // "ID PARENT DEV ROOT MOUNTPOINT OPTIONS... - TYPE SOURCE ..."
        let Some((before, after)) = line.split_once(" - ") else { continue };
        let (Some(at), mut after) = (before.split(' ').nth(4), after.split(' ')) else { continue };
        let (Some("virtiofs"), Some(source)) = (after.next(), after.next()) else { continue };
        let Some(name) = source.strip_prefix("mac-") else { continue };
        let at = PathBuf::from(unescape(at));
        if path.starts_with(&at) && best.as_ref().is_none_or(|(b, _)| at.as_os_str().len() > b.as_os_str().len()) {
            best = Some((at, name.to_string()));
        }
    }
    let (at, share) = best.ok_or("not in a folder shared with the Mac (those are in /mnt/mac)")?;
    let rest = path.strip_prefix(&at).map_err(|e| e.to_string())?;
    let rest = std::str::from_utf8(rest.as_os_str().as_bytes()).map_err(|_| "the name is not UTF-8")?;
    Ok(Open::Shared {
        share,
        path: rest.to_string(),
    })
}

/// mountinfo writes a space, a tab, a newline and a backslash as `\040` and so on.
fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let octal = (b[i] == b'\\' && i + 4 <= b.len())
            .then(|| std::str::from_utf8(&b[i + 1..i + 4]).ok())
            .flatten()
            .and_then(|d| u8::from_str_radix(d, 8).ok());
        match octal {
            Some(c) => {
                out.push(c);
                i += 4;
            }
            None => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Sends a request; the answer is read from what comes back.
pub fn request(request: &Open) -> std::io::Result<std::fs::File> {
    let mut conn = crate::linux::connect_to(OPEN_PORT).map_err(|e| match e.downcast::<std::io::Error>() {
        Ok(io) => io,
        Err(e) => std::io::Error::other(e),
    })?;
    conn.write_all(&request.to_bytes())?;
    // SAFETY: shutdown on a descriptor the file owns.
    unsafe { libc::shutdown(std::os::fd::AsRawFd::as_raw_fd(&conn), libc::SHUT_WR) };
    Ok(conn)
}

fn ask(to: &Open) -> std::io::Result<String> {
    let mut conn = request(to)?;
    let mut answer = String::new();
    conn.read_to_string(&mut answer)?;
    Ok(answer.trim().to_string())
}
