//! What the guest asks the Mac to open (`mac-open` there, see
//! `underlay_proto::exec::Open`). libkrun hands the guest's connections to
//! the vsock port to a Unix socket listened on here.
//!
//! The guest is not trusted with the Mac, so little is done for it: a web
//! address (http or https, nothing else) goes to the Mac's browser, and a
//! file or folder inside a folder the Mac shares is shown in the Finder,
//! selected, never opened: opening would run a program the guest wrote
//! there.

use anyhow::{Context, Result};
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use underlay_proto::exec::Open;

/// Between two things opened; a guest cannot fill the screen with windows.
const APART: Duration = Duration::from_millis(300);

/// Listens for the guest's requests; `shares` are the Mac's folders the
/// guest has, by the name it knows each under. Returns the socket's path.
pub fn listen(shares: Vec<(String, PathBuf)>) -> Result<PathBuf> {
    let path = std::env::temp_dir().join(format!("underlay-{}-open.sock", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path).with_context(|| format!("listening at {}", path.display()))?;
    std::thread::Builder::new()
        .name("host-open".into())
        .spawn(move || {
            let mut last: Option<Instant> = None;
            for conn in listener.incoming().flatten() {
                let answer = if last.is_some_and(|t| t.elapsed() < APART) {
                    "the Mac is still opening the last thing".to_string()
                } else {
                    match serve(&conn, &shares) {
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

fn serve(conn: &UnixStream, shares: &[(String, PathBuf)]) -> Result<()> {
    conn.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut request = Vec::new();
    conn.take(8192).read_to_end(&mut request)?;
    let request = Open::from_bytes(&request).context("a request that cannot be read")?;
    let mut open = Command::new("/usr/bin/open");
    match &request {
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
}
