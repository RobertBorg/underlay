//! The key of the guest's encrypted disk, for its initramfs (see
//! `underlay_proto::exec::DISK_PORT` and the agent's `unlock`). The daemon
//! holds no key: each request goes to the app as a bridge message
//! (`disk`: a number, the verb, the volume, the attempt) and the app
//! answers (`disk-keys`: the number, then each key in hex), from the
//! Mac's keychain or from what the person types. Without an app, or for a
//! run without one's dialogs, `--disk-key-file` and `--disk-pass-file`
//! answer instead: the first attempt gets the key, the second the
//! passphrase.

use crate::agent::Agent;
use anyhow::{Context, Result};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use underlay_proto::Bridge;

/// How long the person has to answer the app.
const WAIT: Duration = Duration::from_secs(600);

#[derive(Default)]
struct State {
    waiting: HashMap<u32, Sender<Vec<String>>>,
    next: u32,
}

static STATE: OnceLock<Mutex<State>> = OnceLock::new();

fn state() -> &'static Mutex<State> {
    STATE.get_or_init(Mutex::default)
}

#[derive(Clone, Default)]
pub struct Files {
    pub key: Option<PathBuf>,
    pub pass: Option<PathBuf>,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn is_hex(s: &str) -> bool {
    !s.is_empty() && s.len() <= 4096 && s.len().is_multiple_of(2) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// A file's bytes as a key: all of them but one newline at the end, which
/// is how a passphrase typed into a file is meant.
fn file_key(path: &Option<PathBuf>) -> Option<String> {
    let mut bytes = std::fs::read(path.as_ref()?).ok()?;
    if bytes.last() == Some(&b'\n') {
        bytes.pop();
    }
    (!bytes.is_empty()).then(|| hex(&bytes))
}

pub fn listen(agent: &'static Agent, files: Files) -> Result<PathBuf> {
    let path = std::env::temp_dir().join(format!("underlay-{}-disk.sock", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path).with_context(|| format!("listening at {}", path.display()))?;
    std::thread::Builder::new().name("disk-key".into()).spawn(move || {
        for conn in listener.incoming().flatten() {
            let files = files.clone();
            std::thread::spawn(move || serve(conn, agent, &files));
        }
    })?;
    Ok(path)
}

/// The app's answer to a request.
pub fn answered(b: &Bridge) {
    let f = b.fields();
    if let Some(id) = f.first().and_then(|s| s.parse::<u32>().ok())
        && let Some(tx) = state().lock().unwrap().waiting.remove(&id)
    {
        let _ = tx.send(f[1..].iter().filter(|k| is_hex(k)).map(|k| k.to_string()).collect());
    }
}

fn serve(conn: UnixStream, agent: &'static Agent, files: &Files) {
    let _ = conn.set_read_timeout(Some(Duration::from_secs(5)));
    let mut line = String::new();
    let Ok(clone) = conn.try_clone() else { return };
    if BufReader::new(std::io::Read::take(clone, 128)).read_line(&mut line).is_err() {
        return;
    }
    let words: Vec<&str> = line.split_whitespace().collect();
    let plain = |w: &str| !w.is_empty() && w.len() <= 40 && w.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    let word = |i: usize| words.get(i).copied().filter(|w| plain(w));
    let (Some(verb), Some(volume)) = (word(0), word(1)) else { return };
    let extra = word(2).unwrap_or("");
    let wants = match verb {
        "unlock" => 1,
        "encrypt" => 2,
        "progress" | "opened" | "encrypted" | "failed" => 0,
        _ => return,
    };
    log::info!("disk: the guest: {verb} {volume} {extra}");
    let from_files = files.key.is_some() || files.pass.is_some();
    let keys: Vec<String> = if wants == 0 {
        agent.to_app_bridge(Bridge::new("disk", format!("0\0{verb}\0{volume}\0{extra}")));
        Vec::new()
    } else if from_files {
        match (verb, extra) {
            ("encrypt", _) => [file_key(&files.key), file_key(&files.pass)].into_iter().flatten().collect(),
            (_, "1") => file_key(&files.key).or_else(|| file_key(&files.pass)).into_iter().collect(),
            (_, "2") if files.key.is_some() => file_key(&files.pass).into_iter().collect(),
            _ => Vec::new(),
        }
    } else {
        let (tx, rx) = channel();
        let id = {
            let mut s = state().lock().unwrap();
            s.next = s.next.wrapping_add(1).max(1);
            let id = s.next;
            s.waiting.insert(id, tx);
            id
        };
        agent.to_app_bridge(Bridge::new("disk", format!("{id}\0{verb}\0{volume}\0{extra}")));
        let keys = rx.recv_timeout(WAIT).unwrap_or_default();
        state().lock().unwrap().waiting.remove(&id);
        keys
    };
    let mut answer = String::new();
    if wants > 0 && keys.len() >= wants {
        answer.push_str("keys\n");
        for k in keys.iter().take(wants) {
            answer.push_str(k);
            answer.push('\n');
        }
        answer.push_str("end\n");
    } else {
        answer.push_str("none\n");
    }
    let _ = (&conn).write_all(answer.as_bytes());
}
