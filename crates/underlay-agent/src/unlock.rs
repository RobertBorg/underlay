//! A machine whose disk is encrypted: LUKS2 on the root partition, opened
//! in the initramfs, as on any Arch install (`cryptdevice=` and the
//! `encrypt` hook). What is added is where the key comes from. A hook of
//! ours, `underlay-unlock`, runs before `encrypt` and runs this program,
//! which asks the host for the key over vsock ([`DISK_PORT`]); the app
//! keeps one in the Mac's keychain and hands it over after Touch ID, or
//! asks the person for the passphrase. A machine away from its Mac, or
//! with a host that has no key to give, is asked for the passphrase by
//! `encrypt` on the console, as stock Arch would.
//!
//! The two keys are two LUKS key slots: one random, for the keychain, and
//! the passphrase. Either opens the disk anywhere `cryptsetup` runs.
//!
//! Encrypting is done here too, since the root filesystem has to be out
//! of use for it: `prepare`, in the running system, builds an initramfs
//! with the hooks and a boot entry that names the volume to be; on the
//! next start this program finds the partition still plain, asks the host
//! for both keys, shrinks the filesystem by the room the header needs and
//! encrypts in place (`cryptsetup reencrypt --encrypt`), which picks up
//! where it stopped if the machine is switched off in the middle. If it
//! cannot begin, the machine starts as it was, unencrypted.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use underlay_proto::Bridge;
use underlay_proto::exec::DISK_PORT;

/// What LUKS2 keeps at the front, twice over: `cryptsetup` moves the data
/// by half of what it is given.
const HEADER_MIB: u64 = 32;
const DROPIN: &str = "/etc/mkinitcpio.conf.d/underlay-luks.conf";
const ENTRY: &str = "/boot/loader/entries/arch-luks.conf";

fn say(text: &str) {
    if let Ok(mut console) = std::fs::OpenOptions::new().write(true).open("/dev/console") {
        let _ = writeln!(console, "underlay-disk: {text}");
    }
}

fn is_uuid(s: &str) -> bool {
    s.len() == 36 && s.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    let s = s.trim();
    if s.is_empty() || !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

/// One line to the host; its keys, if it gives any.
fn ask(line: &str) -> Vec<Vec<u8>> {
    let Ok(mut conn) = crate::linux::connect_to(DISK_PORT) else { return Vec::new() };
    if conn.write_all(format!("{line}\n").as_bytes()).is_err() {
        return Vec::new();
    }
    let mut keys = Vec::new();
    let mut lines = BufReader::new(conn).lines().map_while(Result::ok);
    if lines.next().as_deref() != Some("keys") {
        return keys;
    }
    for l in lines {
        match unhex(&l) {
            Some(k) => keys.push(k),
            None => break,
        }
    }
    keys
}

fn tell(line: &str) {
    let _ = ask(line);
}

fn wait_for(path: &Path, long: Duration) -> bool {
    let from = Instant::now();
    while from.elapsed() < long {
        if path.exists() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    path.exists()
}

/// Runs a program with `key` on its standard input.
fn with_key(program: &str, args: &[&str], key: &[u8], progress: Option<&str>) -> bool {
    // Progress comes on whichever of the two cryptsetup picks: both, then.
    let mut command = if progress.is_some() {
        let mut sh = Command::new("sh");
        sh.args(["-c", "exec \"$@\" 2>&1", "sh", program]).stdout(Stdio::piped());
        sh
    } else {
        let mut direct = Command::new(program);
        direct.stdout(Stdio::null()).stderr(Stdio::null());
        direct
    };
    let mut child = match command.args(args).stdin(Stdio::piped()).spawn() {
        Ok(c) => c,
        Err(e) => {
            say(&format!("{program}: {e}"));
            return false;
        }
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(key);
    }
    if let (Some(uuid), Some(mut err)) = (progress, child.stdout.take()) {
        // A line of JSON each second (--progress-json), with how many
        // bytes are done of how many.
        let number = |line: &str, key: &str| -> Option<u64> {
            let rest = &line[line.find(key)? + key.len()..];
            rest.trim_start_matches(|c: char| !c.is_ascii_digit()).split('"').next()?.parse().ok()
        };
        let mut last = u64::MAX;
        for line in BufReader::new(&mut err).lines().map_while(Result::ok) {
            let (Some(done), Some(all)) = (number(&line, "\"device_bytes\""), number(&line, "\"device_size\"")) else { continue };
            let pct = done * 100 / all.max(1);
            if pct != last {
                last = pct;
                say(&format!("encrypting, {pct}%"));
                tell(&format!("progress {uuid} {pct}"));
            }
        }
    }
    child.wait().is_ok_and(|s| s.success())
}

fn run(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program).args(args).stderr(Stdio::null()).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn is_luks(device: &Path) -> bool {
    Command::new("cryptsetup").arg("isLuks").arg(device).status().is_ok_and(|s| s.success())
}

/// Whether an encryption was begun and not finished.
fn unfinished(device: &Path) -> bool {
    run("cryptsetup", &["luksDump", &device.to_string_lossy()]).is_some_and(|d| d.contains("online-reencrypt"))
}

fn open(device: &Path, name: &str, discards: bool, key: &[u8]) -> bool {
    let device = device.to_string_lossy();
    let mut args = vec!["open", "--key-file=-"];
    if discards {
        args.push("--allow-discards");
    }
    args.extend([&*device, name]);
    with_key("cryptsetup", &args, key, None)
}

/// Asks the host until a key opens the volume or it has none to give.
fn unlock(uuid: &str, device: &Path, name: &str, discards: bool) -> bool {
    for attempt in 1..=5 {
        let Some(key) = ask(&format!("unlock {uuid} {attempt}")).into_iter().next() else { return false };
        if unfinished(device) {
            say("going on with the encryption that was begun");
            let d = device.to_string_lossy();
            with_key("cryptsetup", &["reencrypt", "--resume-only", "--key-file=-", "--progress-frequency", "1", "--progress-json", &d], &key, Some(uuid));
        }
        if open(device, name, discards, &key) {
            tell(&format!("opened {uuid}"));
            return true;
        }
    }
    false
}

/// Encrypts the plain root partition in place. False if it could not
/// begin (the partition is then as it was).
fn encrypt(uuid: &str, plain: &Path, name: &str, discards: bool) -> bool {
    let keys = ask(&format!("encrypt {uuid}"));
    let [key, passphrase] = keys.as_slice() else {
        say("the Mac gave no keys; starting unencrypted");
        return false;
    };
    let dev = plain.to_string_lossy();
    say("checking the filesystem");
    // 0 clean, 1 errors corrected; anything else is not to be built on.
    if !Command::new("e2fsck").args(["-f", "-p", &dev]).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| matches!(s.code(), Some(0 | 1))) {
        say("the filesystem has errors e2fsck will not fix alone; starting unencrypted");
        return false;
    }
    let header = run("dumpe2fs", &["-h", &dev]).unwrap_or_default();
    let field = |name: &str| {
        header.lines().find_map(|l| l.strip_prefix(name)?.trim().parse::<u64>().ok())
    };
    let (Some(blocks), Some(size)) = (field("Block count:"), field("Block size:")) else {
        say("not an ext4 filesystem this can shrink; starting unencrypted");
        return false;
    };
    let fewer = HEADER_MIB * 1024 * 1024 / size;
    if blocks <= fewer * 4 || run("resize2fs", &[&dev, &(blocks - fewer).to_string()]).is_none() {
        say("no room to make for the header (the disk is full?); starting unencrypted");
        return false;
    }
    say("encrypting; this takes about a minute for each 50 GB of disk");
    tell(&format!("progress {uuid} 0"));
    let reduce = format!("{HEADER_MIB}M");
    // The keychain's key is random: stretching it would only slow each start.
    let begun = with_key(
        "cryptsetup",
        &[
            "reencrypt", "--encrypt", "--type", "luks2", "--batch-mode", "--uuid", uuid, "--reduce-device-size", &reduce,
            "--pbkdf", "pbkdf2", "--pbkdf-force-iterations", "1000", "--key-file=-", "--progress-frequency", "1", "--progress-json", &dev,
        ],
        key,
        Some(uuid),
    );
    if !is_luks(plain) {
        say("cryptsetup could not begin; starting unencrypted");
        // The filesystem takes its room back.
        let _ = run("resize2fs", &[&dev]);
        return false;
    }
    if !begun {
        say("the encryption stopped part way; it goes on at the next start");
    }
    // The passphrase's slot, by way of the first key.
    let dir = PathBuf::from("/run/underlay-keys");
    let _ = std::fs::create_dir_all(&dir);
    let (k1, k2) = (dir.join("1"), dir.join("2"));
    let written = std::fs::write(&k1, key).and_then(|()| std::fs::write(&k2, passphrase));
    let added = written.is_ok()
        && Command::new("cryptsetup")
            .args(["luksAddKey", "--batch-mode", "--key-file"])
            .arg(&k1)
            .arg(&*dev)
            .arg(&k2)
            .status()
            .is_ok_and(|s| s.success());
    let _ = std::fs::remove_dir_all(&dir);
    if !added {
        say("the passphrase could not be added; only the Mac's key opens this disk until it is");
    }
    let opened = open(plain, name, discards, key);
    tell(&format!("{} {uuid}", if opened && added { "encrypted" } else { "failed" }));
    opened
}

/// `underlay-agent unlock CRYPTDEVICE [PLAIN]`, from the initramfs hook:
/// the kernel's `cryptdevice=` (`UUID=…:name:options`) and, while the
/// machine waits to be encrypted, `underlay_plain=` (`PARTUUID=…`). Exits
/// 0 once `/dev/mapper/NAME` is there.
pub fn main(args: &[String]) -> ! {
    let mut parts = args.first().map(String::as_str).unwrap_or("").splitn(3, ':');
    let spec = parts.next().unwrap_or("");
    let name = parts.next().filter(|n| !n.is_empty()).unwrap_or("root");
    let discards = parts.next().is_some_and(|o| o.split(',').any(|o| o == "allow-discards"));
    let Some(uuid) = spec.strip_prefix("UUID=").filter(|u| is_uuid(u)) else { std::process::exit(1) };
    let mapper = PathBuf::from(format!("/dev/mapper/{name}"));
    if mapper.exists() {
        std::process::exit(0);
    }
    let plain = args
        .get(1)
        .and_then(|p| p.strip_prefix("PARTUUID="))
        .filter(|p| is_uuid(p))
        .map(|p| PathBuf::from(format!("/dev/disk/by-partuuid/{p}")));
    let device = PathBuf::from(format!("/dev/disk/by-uuid/{uuid}"));
    if wait_for(&device, Duration::from_secs(if plain.is_some() { 2 } else { 10 })) {
        std::process::exit(i32::from(!unlock(uuid, &device, name, discards)));
    }
    let Some(plain) = plain.filter(|p| wait_for(p, Duration::from_secs(5))) else { std::process::exit(1) };
    if is_luks(&plain) {
        // Encrypted, but not as the volume the boot entry names.
        std::process::exit(1);
    }
    if !encrypt(uuid, &plain, name, discards) {
        // As it was: the root filesystem under the name the boot entry mounts.
        let _ = std::fs::create_dir_all("/dev/mapper");
        let _ = std::os::unix::fs::symlink(&plain, &mapper);
    }
    std::process::exit(i32::from(!mapper.exists()))
}

fn root_source() -> Option<(String, String)> {
    let line = run("findmnt", &["-no", "SOURCE,FSTYPE", "/"])?;
    let mut words = line.split_whitespace();
    Some((words.next()?.to_string(), words.next()?.to_string()))
}

/// The volume the root filesystem is on, if it is encrypted.
pub fn volume() -> Option<String> {
    let (source, _) = root_source()?;
    let name = source.strip_prefix("/dev/mapper/")?;
    let status = run("cryptsetup", &["status", name])?;
    let device = status.lines().find_map(|l| l.trim().strip_prefix("device:"))?.trim().to_string();
    run("cryptsetup", &["luksUUID", &device])
}

/// A boot entry's options with the root named as the volume to be.
fn options(old: &str, uuid: &str, partuuid: &str) -> String {
    let mut words: Vec<String> = old
        .split_whitespace()
        .filter(|w| !["root=", "cryptdevice=", "underlay_plain=", "rootwait"].iter().any(|p| w.starts_with(p)))
        .map(str::to_string)
        .collect();
    let mut first = vec![
        format!("cryptdevice=UUID={uuid}:root:allow-discards"),
        "root=/dev/mapper/root".to_string(),
        format!("underlay_plain=PARTUUID={partuuid}"),
    ];
    first.append(&mut words);
    first.join(" ")
}

/// In the running system: everything the next start needs to encrypt the
/// root partition as volume `uuid` and to open it from then on.
pub fn prepare(uuid: &str) -> Result<(), String> {
    if !is_uuid(uuid) {
        return Err("not a volume identifier".into());
    }
    let (source, fstype) = root_source().ok_or("the root filesystem's device could not be found")?;
    if source.starts_with("/dev/mapper/") {
        return Err("this machine's disk is encrypted already".into());
    }
    if fstype != "ext4" {
        return Err(format!("the root filesystem is {fstype}; only ext4 can be encrypted in place"));
    }
    let partuuid = run("blkid", &["-s", "PARTUUID", "-o", "value", &source])
        .filter(|p| is_uuid(p))
        .ok_or("the root filesystem is not on a partition of a GPT disk")?;
    for program in ["cryptsetup", "mkinitcpio", "resize2fs", "e2fsck"] {
        if run("sh", &["-c", &format!("command -v {program}")]).is_none() {
            return Err(format!("{program} is not installed"));
        }
    }
    let loader = Path::new("/boot/loader/loader.conf");
    let current = std::fs::read_to_string(loader).map_err(|e| format!("/boot/loader/loader.conf: {e} (is /boot mounted?)"))?;
    let default = current
        .lines()
        .find_map(|l| l.strip_prefix("default"))
        .map(|d| d.trim().trim_end_matches(".conf").to_string())
        .unwrap_or_else(|| "arch".into());
    let entry = std::fs::read_to_string(format!("/boot/loader/entries/{default}.conf"))
        .or_else(|_| std::fs::read_to_string("/boot/loader/entries/arch.conf"))
        .map_err(|e| format!("the boot entry: {e}"))?;
    let line = |key: &str| entry.lines().find_map(|l| l.strip_prefix(key).map(str::trim));
    let kernel = line("linux").unwrap_or("/Image");
    let old = line("options").unwrap_or("rw console=hvc0 quiet");
    let write = |path: &str, text: String| std::fs::write(path, text).map_err(|e| format!("{path}: {e}"));
    std::fs::create_dir_all("/etc/mkinitcpio.conf.d").map_err(|e| e.to_string())?;
    write(
        DROPIN,
        "# Written by Underlay for a machine whose disk is encrypted: asks the Mac\n\
         # for the key (underlay-unlock), then the console for the passphrase (encrypt).\n\
         HOOKS=(base udev autodetect modconf kms keyboard keymap block underlay-unlock encrypt filesystems fsck)\n"
            .to_string(),
    )?;
    let built = Command::new("mkinitcpio").arg("-P").stdout(Stdio::null()).stderr(Stdio::null()).status();
    if !built.is_ok_and(|s| s.success()) || !Path::new("/boot/initramfs-linux.img").exists() {
        let _ = std::fs::remove_file(DROPIN);
        return Err("mkinitcpio could not build the initramfs".into());
    }
    write(
        ENTRY,
        format!(
            "title   Arch Linux ARM (encrypted)\nlinux   {kernel}\ninitrd  /initramfs-linux.img\noptions {}\n",
            options(old, uuid, &partuuid)
        ),
    )?;
    let mut lines: Vec<&str> = current.lines().filter(|l| !l.starts_with("default")).collect();
    lines.insert(0, "default arch-luks.conf");
    write("/boot/loader/loader.conf", lines.join("\n") + "\n")?;
    let _ = Command::new("sync").status();
    Ok(())
}

/// A bridge message that is this module's. `disk-prepare` (a volume
/// identifier) is answered with `disk-prepared` (the identifier, then
/// `ok` or what went wrong).
pub fn from_mac(b: &Bridge, desks: &crate::desk::Desks) -> bool {
    if b.topic != "disk-prepare" {
        return false;
    }
    let uuid = b.fields().first().copied().unwrap_or("").to_string();
    let desks = desks.clone();
    std::thread::spawn(move || {
        let result = prepare(&uuid);
        if let Err(e) = &result {
            eprintln!("disk: {e}");
        }
        desks.send(Bridge::new("disk-prepared", format!("{uuid}\0{}", result.err().unwrap_or_else(|| "ok".into()))));
    });
    true
}

/// What the app shows of the disk: `luks` and the volume, or `plain`.
pub fn report(desks: &crate::desk::Desks) {
    let state = match volume() {
        Some(uuid) => format!("luks\0{uuid}"),
        None => "plain".to_string(),
    };
    desks.send(Bridge::new("disk-state", state));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_name_the_volume() {
        let o = options(
            "root=PARTUUID=aaaa ro rootwait console=hvc0 quiet TERM=dumb",
            "11111111-2222-3333-4444-555555555555",
            "66666666-7777-8888-9999-000000000000",
        );
        assert_eq!(
            o,
            "cryptdevice=UUID=11111111-2222-3333-4444-555555555555:root:allow-discards root=/dev/mapper/root \
             underlay_plain=PARTUUID=66666666-7777-8888-9999-000000000000 ro console=hvc0 quiet TERM=dumb"
        );
        assert_eq!(options(&o, "11111111-2222-3333-4444-555555555555", "66666666-7777-8888-9999-000000000000"), o);
    }

    #[test]
    fn keys_are_hex() {
        assert_eq!(unhex("00ff10\n"), Some(vec![0, 255, 16]));
        assert_eq!(unhex("0"), None);
        assert_eq!(unhex("zz"), None);
        assert_eq!(unhex(""), None);
        assert!(is_uuid("11111111-2222-3333-4444-555555555555") && !is_uuid("../../etc/passwd"));
    }
}
