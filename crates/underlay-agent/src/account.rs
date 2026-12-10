//! The first account of a new guest, from the app's first run. The agent
//! runs sandboxed, home directories read-only, so it does not make the
//! account itself: it hands it to the first-boot service (`firstboot` in
//! underlay-guest), which waits for it before the console's login prompt,
//! through a root-only file on /run, a tmpfs. A guest that already has an
//! account ignores it.

use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use underlay_proto::Account;

const DIR: &str = "/run/underlay";
/// What firstboot reads: the name, `0` or `1` for autologin, the password,
/// a line each.
const ACCOUNT: &str = "/run/underlay/account";
/// The agent has spoken to the host this boot; firstboot stops waiting for
/// an account a moment after.
const CONNECTED: &str = "/run/underlay/host-connected";
/// Left by firstboot once the guest has an account.
const CREATED: &str = "/var/lib/underlay/user-created";

pub fn connected() {
    let _ = std::fs::create_dir_all(DIR);
    let _ = std::fs::write(CONNECTED, b"");
}

pub fn received(a: &Account) {
    if Path::new(CREATED).exists() || has_account() {
        return;
    }
    let tmp = format!("{ACCOUNT}.new");
    let written = std::fs::create_dir_all(DIR).and_then(|()| {
        let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
        writeln!(f, "{}\n{}\n{}\n{}\n{}", a.name, a.autologin as u8, a.desktop.name(), a.password, a.host)?;
        std::fs::rename(&tmp, ACCOUNT)
    });
    match written {
        Ok(()) => eprintln!("handed the account {} to firstboot", a.name),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            eprintln!("handing the account {} to firstboot: {e}", a.name);
        }
    }
}

/// Whether /etc/passwd has a regular user, as firstboot counts them.
fn has_account() -> bool {
    std::fs::read_to_string("/etc/passwd").is_ok_and(|p| {
        p.lines()
            .filter_map(|l| l.split(':').nth(2)?.parse::<u32>().ok())
            .any(|uid| (1000..60000).contains(&uid))
    })
}
