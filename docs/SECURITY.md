# Security

The guest is the user's machine, but it is also the less trusted side: it
runs everything the user installs from the AUR, Flatpak and the web. The
host must hold whatever the guest could compromise.

## What the guest can make the host do

The host acts only on requests that arrive on the agent's vsock ports
(the agent's own, `mac-open`'s and the disk key's) or, from a session's
helper through the agent, as bridge messages on the control socket. All
of them are listed here; the host never runs a command the guest
supplied.

| Request | From | Authenticated | Limits |
|---|---|---|---|
| Hello (the agent's protocol version) | agent vsock | no: it only lowers the version the host speaks | one per connection |
| Suspended (the guest's suspend reached its sleep) | agent vsock | no: root in the guest, or whoever logind lets suspend | the Mac is put to sleep at most once in 30 s; off with `guestSleepsMac` |
| Clip (the guest's copy) | agent vsock | no: any guest process that can set the selection | none; one copy kept, up to 32 MiB, replaced by the next |
| Ports (what listens in the guest) | agent vsock | no: root in the guest | the Mac's `127.0.0.1` only, ports 1024 and up, to the guest's own address only; at most 128; off with `forwardPorts` |
| Open (a web address, or a path in a shared folder) | `mac-open` vsock | no: any guest process | http and https only; a path is shown in the Finder, never opened, and only inside a share after links are resolved; one in 300 ms; off with `openOnMac` |
| A notice on the Mac | control socket, `notice` | no: any process on a session's bus | text only, cut to length; five in ten seconds; shown only while Linux is not in front; a click does nothing but bring Linux forward; off with `noticesOnMac` |
| Drive the Mac's player | control socket, `media-cmd` | no: any process on a session's bus | six fixed words (play, pause, playpause, stop, next, previous), to Spotify or Music only, and only the one last heard playing; what plays (title, artist, album) is given to Linux only when `mediaInLinux` is on, which it is not unless switched on |
| The disk's key | `disk` vsock, control socket | no: any guest process can ask | the key of an encrypted disk goes to whatever in the guest asks for it by the volume's name, after Touch ID, and the guest that holds the open disk already has what the key protects; the key is one LUKS slot of two and can be removed from the Mac's keychain; a guest asking makes a Touch ID or passphrase prompt appear, which the person can dismiss |
| Ask for Touch ID | control socket, `touch` | no: any guest process | the answer goes only to the process that asked and is of use only to PAM's `sudo` and `polkit-1`, where it stands in for the password and never replaces it; the Mac's prompt names the service and the user; only while Linux is in front, one at a time; off unless `touchID` is switched on, which adds the PAM line |
| Open an application | `mac-open` vsock | no: any guest process | only an application on the person's list (`macApps`), by bundle identifier; an address goes with it only in a scheme that application declares, never `file`, `http` or `https`; the same one in 300 ms; off with `openOnMac` |

A forwarded port is a way in to a program the guest chose to listen with,
from this Mac's own programs and nothing else: gvproxy listens on
`127.0.0.1`, never on the Mac's other addresses. Showing a file in the
Finder runs nothing; opening it would run whatever the guest wrote into a
share, so the host does not.

The guest's copy reaches the Mac's pasteboard only when the user leaves
the app, so a guest cannot write the pasteboard behind the
user's back, only choose what they find there on the way out. The Mac's
copy reaches the guest only when the user comes to it.

Everything else on the agent's port goes from host to guest (power-off,
clock, notch, battery, the Mac's time zone and scrolling, the first
account, the Mac's sleep); the host ignores any other message from the guest.

The other way, the `underlay` command on the Mac runs commands in the
guest as any of its accounts. It reaches the agent through a socket in the
app's own folder in the user's temporary directory (mode 0700), so whoever
can run it is the Mac's user; the agent takes commands from the host's
vsock address alone.

## What the host gives the guest

- Its packages, as the read-only virtio-fs share `underlay-repo` from the
  app bundle. The guest's pacman takes them without signatures
  (`SigLevel = Optional TrustAll`): the guest trusts its host anyway, and
  the bundle is signed as a whole. The guest cannot write to the share.
- The folders of the Mac's the user picked in the settings or the first
  run, as virtio-fs shares mounted under `/mnt/mac`; none unless picked.
  Root in the guest can do in a writable share whatever the Mac's user
  can, and no more: `underlayd` runs as that user, and macOS still asks
  before it first reads Desktop, Documents or Downloads. A share can be
  read-only, which `underlayd` enforces, not the guest.
- Its first account, asked for by the app's first run. The password
  crosses once: in memory from the app through `underlayd` (which drops
  it once sent, and never logs it) to the agent, which writes it to a
  root-only file on /run, a tmpfs, for the first-boot service; that reads
  it, deletes it and gives it to `chpasswd`, so only its hash reaches the
  disk. The guest makes the account only if it has none.

## Touch ID

Off unless switched on. PAM's `sudo` and `polkit-1` ask the agent, which
asks the app, which runs a LocalAuthentication check (biometrics only)
with a reason the host formats from the service and the account, and only
while Linux is in front. A yes stands in for the Linux password in those
two services; anything else leaves PAM asking for the password, which is
never taken out of the path. A guest process that asks on its own gains
nothing but the prompt: the answer goes back to the asker, and is worth
something only to PAM.

An encrypted disk's key is in the Mac's login keychain, by the volume's
UUID, and leaves it after the same check. Its passphrase is in no
keychain.

## Lock

The Mac's own lock on sleep is the security boundary. The full-screen
window is not one: the escape chord leaves it, and anyone at an unlocked
Mac can use macOS. A locker in the guest locks the guest's session and
nothing of the Mac's, and asks for the Linux password: Touch ID covers
`sudo` and polkit, not lockers. Programs in the guest keep running, and
keep their network, behind a locked Mac.
