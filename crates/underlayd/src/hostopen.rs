//! What the guest asks the Mac to open (`mac-open` there, see
//! `underlay_proto::exec::Open`). libkrun hands the guest's connections to
//! the vsock port to a Unix socket listened on here.
//!
//! The guest is not trusted with the Mac, so little is done for it: a web
//! address (http or https, nothing else) goes to the Mac's browser, and a
//! file or folder inside a folder the Mac shares is shown in the Finder,
//! selected, never opened: opening would run a program the guest wrote
//! there. An application is opened, or brought to the front, only if the
//! person put it on the list in the app's settings.

use anyhow::{Context, Result};
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use underlay_proto::exec::{self, MacApp, Open};

/// Between two things opened; a guest cannot fill the screen with windows.
const APART: Duration = Duration::from_millis(300);

/// Listens for the guest's requests; `shares` are the Mac's folders the
/// guest has, by the name it knows each under. Returns the socket's path.
///
/// `apps` is a folder the app wrote: `apps.tsv`, a line for each
/// application the guest may open (identifier, name, its address schemes
/// with commas between, tabs between those), and its icon as `ID.png`.
pub fn listen(shares: Vec<(String, PathBuf)>, apps: Option<PathBuf>) -> Result<PathBuf> {
    let apps = apps.map(|dir| read_apps(&dir)).unwrap_or_default();
    log::info!("host-open: {} of the Mac's applications", apps.len());
    let path = std::env::temp_dir().join(format!("underlay-{}-open.sock", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path).with_context(|| format!("listening at {}", path.display()))?;
    std::thread::Builder::new()
        .name("host-open".into())
        .spawn(move || {
            let mut last: Option<Instant> = None;
            for conn in listener.incoming().flatten() {
                let request = read(&conn);
                // The list is not something opened, and is not held back.
                if matches!(request, Ok(Open::Apps)) {
                    let mut answer = b"ok\n".to_vec();
                    for app in &apps {
                        let _ = exec::write_frame(&mut answer, exec::APP, &app.to_bytes());
                    }
                    let _ = (&conn).write_all(&answer);
                    continue;
                }
                let answer = if last.is_some_and(|t| t.elapsed() < APART) {
                    "the Mac is still opening the last thing".to_string()
                } else {
                    match request.and_then(|r| serve(&r, &shares, &apps)) {
                        Ok(()) => {
                            last = Some(Instant::now());
                            "ok".to_string()
                        }
                        Err(e) => format!("{e:#}"),
                    }
                };
                let _ = writeln!(&conn, "{answer}");
            }
        })
        .context("spawning the host-open thread")?;
    Ok(path)
}

fn read(conn: &UnixStream) -> Result<Open> {
    conn.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut request = Vec::new();
    conn.take(8192).read_to_end(&mut request)?;
    Open::from_bytes(&request).context("a request that cannot be read")
}

fn read_apps(dir: &Path) -> Vec<MacApp> {
    let Ok(list) = std::fs::read_to_string(dir.join("apps.tsv")) else { return Vec::new() };
    list.lines()
        .filter_map(|line| {
            let mut f = line.split('\t');
            let (id, name, schemes) = (f.next()?, f.next()?, f.next().unwrap_or(""));
            MacApp::valid_id(id).then(|| MacApp {
                id: id.to_string(),
                name: name.to_string(),
                schemes: schemes.split(',').filter(|s| scheme_ok(s)).map(str::to_string).collect(),
                // An icon the guest is to draw: nothing past a megabyte.
                icon: std::fs::read(dir.join(format!("{id}.png"))).ok().filter(|i| i.len() <= 1 << 20).unwrap_or_default(),
            })
        })
        .take(64)
        .collect()
}

fn scheme_ok(s: &str) -> bool {
    // Never the ones that reach files or a browser's own pages.
    !s.is_empty()
        && s.len() <= 32
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
        && !matches!(s.to_ascii_lowercase().as_str(), "file" | "http" | "https" | "javascript" | "data" | "about")
}

/// An address for `app`: plain, and in a scheme the application takes.
fn app_url_ok(app: &MacApp, url: &str) -> bool {
    let plain = url.len() <= 2048 && url.bytes().all(|b| (0x21..0x7f).contains(&b));
    plain
        && url
            .split_once(':')
            .is_some_and(|(scheme, _)| app.schemes.iter().any(|s| s.eq_ignore_ascii_case(scheme)))
}

fn serve(request: &Open, shares: &[(String, PathBuf)], apps: &[MacApp]) -> Result<()> {
    let mut open = Command::new("/usr/bin/open");
    match request {
        Open::Url(u) => {
            let plain = u.len() <= 2048 && u.bytes().all(|b| (0x21..0x7f).contains(&b));
            anyhow::ensure!(plain && (u.starts_with("http://") || u.starts_with("https://")), "not a web address");
            log::info!("host-open: a web address");
            open.arg(u);
        }
        Open::Shared { share, path } => {
            let full = resolve(shares, share, path)?;
            log::info!("host-open: showing {} in the Finder", full.display());
            open.arg("-R").arg(full);
        }
        Open::App { id, url } => {
            let app = apps.iter().find(|a| &a.id == id).context("not an application the Mac lets Linux open")?;
            log::info!("host-open: {}", app.name);
            open.arg("-b").arg(&app.id);
            if !url.is_empty() {
                anyhow::ensure!(app_url_ok(app, url), "not an address {} takes", app.name);
                open.arg(url);
            }
        }
        Open::Apps => anyhow::bail!("answered already"),
    }
    let status = open.status().context("running open")?;
    anyhow::ensure!(status.success(), "the Mac could not open it");
    Ok(())
}

/// The Mac's path for `path` in the share named `share`; an error if that
/// is anywhere but inside the share.
fn resolve(shares: &[(String, PathBuf)], share: &str, path: &str) -> Result<PathBuf> {
    let root = shares
        .iter()
        .find(|(name, _)| name == share)
        .map(|(_, root)| root)
        .context("not a folder the Mac shares")?;
    let rel = Path::new(path);
    anyhow::ensure!(rel.components().all(|c| matches!(c, Component::Normal(_))), "not a path inside the shared folder");
    // Links resolved: one in the share that points out of it does not count.
    let root = root.canonicalize().context("the shared folder is gone")?;
    let full = root.join(rel).canonicalize().context("no such file on the Mac")?;
    anyhow::ensure!(full.starts_with(&root), "not inside the shared folder");
    Ok(full)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stays_inside_the_share() {
        let dir = std::env::temp_dir().join(format!("underlay-open-test-{}", std::process::id()));
        let share = dir.join("share");
        std::fs::create_dir_all(share.join("sub")).unwrap();
        std::fs::write(dir.join("outside"), "").unwrap();
        std::os::unix::fs::symlink(dir.join("outside"), share.join("link")).unwrap();
        let shares = vec![("home".to_string(), share.clone())];
        assert!(resolve(&shares, "home", "sub").is_ok());
        assert!(resolve(&shares, "home", "").is_ok());
        assert!(resolve(&shares, "home", "../outside").is_err());
        assert!(resolve(&shares, "home", "/etc/passwd").is_err());
        assert!(resolve(&shares, "home", "link").is_err());
        assert!(resolve(&shares, "home", "missing").is_err());
        assert!(resolve(&shares, "other", "sub").is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_app_takes_only_its_own_addresses() {
        let app = MacApp {
            id: "com.spotify.client".into(),
            name: "Spotify".into(),
            schemes: vec!["spotify".into()],
            icon: Vec::new(),
        };
        assert!(app_url_ok(&app, "spotify:track:4uLU6hMCjMI75M1A2tKUQC"));
        assert!(app_url_ok(&app, "SPOTIFY://x"));
        assert!(!app_url_ok(&app, "file:///etc/passwd"));
        assert!(!app_url_ok(&app, "spotify:a b"));
        assert!(!app_url_ok(&app, "track"));
        assert!(scheme_ok("msteams") && !scheme_ok("file") && !scheme_ok("HTTPS") && !scheme_ok("a b"));
    }
}
