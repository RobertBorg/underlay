# Security

This document describes the trust boundary between the guest and the
host: what the guest can cause the host to do, and what the host gives
the guest.

## Threat model

The guest belongs to the user, but it is the less trusted side. It runs
whatever the user installs from the AUR, Flatpak and the web. The host
must therefore remain safe if the guest is fully compromised, including
its root account and its kernel.

Three properties follow from this:

- The host never executes a command supplied by the guest.
- Every request the host accepts from the guest is listed in this
  document and has explicit limits.
- Any message from the guest that is not listed is ignored.

The Mac's own lock screen is the security boundary for physical access.
The full-screen window is not: the escape chord leaves it, and anyone at
an unlocked Mac can use macOS.

## Requests the host accepts from the guest

Requests arrive either on one of the agent's vsock ports or, from a
session helper through the agent, as bridge messages on the control
socket. None of them is authenticated, because the host cannot
distinguish a compromised guest from a legitimate one. Each is bounded
instead.

| Request | Who in the guest can send it | Limits on the host | Setting |
|---|---|---|---|
| Protocol version | The agent | Can only lower the version the host speaks. One per connection. | None |
| Guest suspended | Root, or anyone logind allows to suspend | Puts the Mac to sleep at most once in 30 seconds, and only while the guest has the screen | `guestSleepsMac` |
| Clipboard contents | Any process that can set the Wayland selection | One copy is kept, up to 32 MiB. It reaches the pasteboard only when the user leaves the app. | `clipboard` |
| Listening ports | Root | Forwarded on the Mac's `127.0.0.1` only, for ports 1024 and above, to the guest's own address. At most 128 ports. | `forwardPorts` |
| Open a URL or reveal a path | Any process | `http` and `https` only. A path is revealed in the Finder and never opened, and only if it resolves inside a shared folder. One request per 300 ms. | `openOnMac` |
| Open a Mac application | Any process | Only applications on the user's allow list, by bundle identifier. A URL is passed only in a scheme that the application declares, and never `file`, `http` or `https`. | `openOnMac` |
| Show a notification | Any process on a session bus | Text only, truncated. Five in ten seconds. Shown only while Linux is not in front. Clicking it only brings Linux forward. | `noticesOnMac` |
| Control the Mac's media player | Any process on a session bus | Six fixed commands (play, pause, play/pause, stop, next, previous), sent only to Spotify or Music, and only to the one that last reported playing | `mediaInLinux`, off by default |
| Request Touch ID | Any process | See [Touch ID](#touch-id). One prompt at a time, only while Linux is in front. | `touchID`, off by default |
| Request the disk key | Any process | See [Disk encryption](#disk-encryption) | None |
| Request a camera frame | Any process | One frame per request on the active machine's private camera stream, with macOS camera permission. Capture ends on stop, disconnect, or after two seconds without frame requests. | Camera sharing, off by default per machine |

### Notes

**Port forwarding.** A forwarded port gives programs on this Mac access
to a service that the guest chose to listen with. gvproxy listens on
`127.0.0.1` only and never on the Mac's other addresses, so the service
is not exposed to the network.

**Revealing files.** Revealing a file in the Finder executes nothing.
Opening it could run whatever the guest wrote into a share, so the host
does not open files.

**Clipboard.** The guest cannot write to the pasteboard while the user is
working in macOS. It can only determine what the user finds there after
leaving Linux. In the other direction, the Mac's clipboard is sent to the
guest only when the user switches to it.

**Media metadata.** The title, artist and album of what is playing on the
Mac are sent to the guest only when `mediaInLinux` is enabled.

**Camera.** Enabling sharing grants this VM access to the camera. The
Unix socket is in the app's mode-0700 runtime directory. On each
connection, the app checks that the socket's peer process ID matches the
running `underlayd` it launched for the VM. The receiver accepts vsock
connections from the host address. Underlay carries frames in memory
over this channel.

## Requests the guest accepts from the host

The host sends the guest power-off requests, the clock, the notch
geometry, the battery state, the Mac's time zone and scrolling direction,
the first account, and sleep notifications.

The `underlay` command on the Mac runs commands in the guest as any of
its accounts. It reaches the agent through a socket in the app's
directory under the user's temporary directory, which has mode 0700, so
only the Mac's user can run it. The agent accepts commands from the
host's vsock address only.

## What the host gives the guest

**Packages.** The guest's packages are provided as a read-only virtio-fs
share from the app bundle. The guest's pacman accepts them without
signature checks (`SigLevel = Optional TrustAll`), because the guest
already trusts its host and the bundle is signed as a whole. The guest
cannot write to the share.

**Shared folders.** Only the folders selected by the user are shared.
None are shared by default. Root in the guest can do in a writable share
whatever the Mac's user can do there, and no more, because `underlayd`
runs as that user. macOS still asks for consent before the first access
to Desktop, Documents or Downloads. Read-only shares are enforced by
`underlayd` and not by the guest.

**The first account.** The password entered in the first-run window
crosses to the guest once. It is held in memory by the app and by
`underlayd`, which drops it after sending and never logs it. The agent
writes it to a root-only file on a tmpfs for the first-boot service,
which reads it, deletes it and passes it to `chpasswd`. Only the hash
reaches the disk. The guest creates the account only if it has none.

## Touch ID

Touch ID is disabled unless switched on in the settings.

When enabled, PAM's `sudo` and `polkit-1` services ask the agent, which
asks the app, which performs a LocalAuthentication check restricted to
biometrics. The prompt on the Mac names the service and the account, and
appears only while Linux is in front.

- A successful check stands in for the Linux password in those two
  services.
- Any other outcome leaves PAM asking for the password. The password is
  never removed from the PAM stack.
- A guest process that requests a check on its own gains only the prompt.
  The result is returned to the requesting process and is useful only to
  PAM.
- Touch ID does not unlock screen lockers in the guest.

## Disk encryption

The key of an encrypted disk is stored in the Mac's login keychain under
the volume's UUID and is released after a Touch ID check. The passphrase
is not stored anywhere.

Any guest process can ask for the key by the volume's name. This reveals
nothing new: a guest that has the disk open already holds what the key
protects. The request causes a Touch ID or passphrase prompt on the Mac,
which the user can dismiss.

The keychain key occupies one of two LUKS key slots and can be removed
from the keychain, leaving the passphrase as the only way to open the
disk.

## Screen locking

A screen locker in the guest locks the guest's session and nothing on the
Mac. It asks for the Linux password.

Programs in the guest continue to run, and keep their network access,
while the Mac is locked.
