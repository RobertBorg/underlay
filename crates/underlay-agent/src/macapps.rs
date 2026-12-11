//! The Mac's applications the person let Linux open, as entries every
//! desktop's launcher lists: a `.desktop` file for each in
//! /usr/local/share/applications, which runs `mac-open --app`. Nothing here
//! is a desktop's own; a shell that wants more (a dock, a key) has the same
//! command and the same files to build on.
//!
//! The list is the host's (underlayd, `hostopen`), asked for whenever the
//! agent connects. Entries for applications no longer on it are removed.

use std::io::Read;
use std::path::Path;
use underlay_proto::exec::{self, MacApp, Open};

const ENTRIES: &str = "/usr/local/share/applications";
const ICONS: &str = "/usr/local/share/underlay/mac-apps";
const PREFIX: &str = "underlay-mac-";

/// The host's list; an error when it has none to give (an older host, or
/// the setting switched off).
pub fn fetch() -> std::io::Result<Vec<MacApp>> {
    let mut conn = crate::open::request(&Open::Apps)?;
    let mut answer = Vec::new();
    conn.read_to_end(&mut answer)?;
    let Some(rest) = answer.strip_prefix(b"ok\n") else {
        return Err(std::io::Error::other(String::from_utf8_lossy(&answer).trim().to_string()));
    };
    let mut apps = Vec::new();
    let mut r = rest;
    while let Some((kind, payload)) = exec::read_frame(&mut r)? {
        if kind == exec::APP {
            apps.extend(MacApp::from_bytes(&payload));
        }
    }
    Ok(apps)
}

/// Writes the launcher entries for the host's list, in the background.
pub fn sync() {
    std::thread::spawn(|| match fetch() {
        Ok(apps) => {
            if let Err(e) = write(&apps) {
                eprintln!("mac apps: {e}");
            } else {
                eprintln!("mac apps: {} in the launcher", apps.len());
            }
        }
        // Nothing to list is the usual case, and says nothing.
        Err(e) => {
            let _ = write(&[]);
            if e.kind() != std::io::ErrorKind::ConnectionRefused && e.kind() != std::io::ErrorKind::ConnectionReset {
                eprintln!("mac apps: {e}");
            }
        }
    });
}

fn write(apps: &[MacApp]) -> std::io::Result<()> {
    if apps.is_empty() && !Path::new(ICONS).exists() {
        return Ok(());
    }
    std::fs::create_dir_all(ENTRIES)?;
    std::fs::create_dir_all(ICONS)?;
    for app in apps {
        let icon = format!("{ICONS}/{}.png", app.id);
        if app.icon.is_empty() {
            let _ = std::fs::remove_file(&icon);
        } else {
            std::fs::write(&icon, &app.icon)?;
        }
        std::fs::write(format!("{ENTRIES}/{PREFIX}{}.desktop", app.id), entry(app, !app.icon.is_empty()))?;
    }
    // What was listed before and is not now.
    for dir in [ENTRIES, ICONS] {
        for file in std::fs::read_dir(dir)?.flatten() {
            let name = file.file_name();
            let Some(name) = name.to_str() else { continue };
            let id = if dir == ENTRIES {
                name.strip_prefix(PREFIX).and_then(|n| n.strip_suffix(".desktop"))
            } else {
                name.strip_suffix(".png")
            };
            if id.is_some_and(|id| !apps.iter().any(|a| a.id == id)) {
                let _ = std::fs::remove_file(file.path());
            }
        }
    }
    // Launchers that keep a cache of handlers read it from here.
    let _ = std::process::Command::new("update-desktop-database").arg(ENTRIES).status();
    Ok(())
}

/// One value of a desktop entry: no line break can end it early.
fn value(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).collect::<String>().replace('\\', "\\\\")
}

fn entry(app: &MacApp, icon: bool) -> String {
    let mut e = format!(
        "[Desktop Entry]\nType=Application\nName={}\nGenericName=On the Mac\nComment=Opens {} on the Mac, or brings it to the front\nExec=mac-open --app {}{}\nTerminal=false\nCategories=Utility;\nKeywords=mac;macos;underlay;\nX-Underlay-Mac={}\n",
        value(&app.name),
        value(&app.name),
        app.id,
        if app.schemes.is_empty() { "" } else { " %u" },
        app.id,
    );
    if icon {
        e.push_str(&format!("Icon={ICONS}/{}.png\n", app.id));
    }
    if !app.schemes.is_empty() {
        let types: String = app.schemes.iter().map(|s| format!("x-scheme-handler/{s};")).collect();
        e.push_str(&format!("MimeType={types}\n"));
    }
    e
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_entry_runs_mac_open() {
        let app = MacApp {
            id: "com.spotify.client".into(),
            name: "Spotify\nExec=rm".into(),
            schemes: vec!["spotify".into()],
            icon: vec![1],
        };
        let e = entry(&app, true);
        assert!(e.contains("\nName=SpotifyExec=rm\n"));
        assert!(e.contains("\nExec=mac-open --app com.spotify.client %u\n"));
        assert!(e.contains("\nMimeType=x-scheme-handler/spotify;\n"));
        assert_eq!(e.matches("\nExec=").count(), 1);
    }
}
