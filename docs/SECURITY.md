# Security

The guest is the user's machine, but it is also the less trusted side: it
runs everything the user installs from the AUR, Flatpak and the web. The
host must hold whatever the guest could compromise.

## What the guest can make the host do

The host acts only on requests that arrive on the agent's vsock port or on
the `virtio-macbridge` command queue. Each is listed here before it is
built; the host never runs a command the guest supplied.

| Request | From | Authenticated | Rate limit | State |
|---|---|---|---|---|
| | | | | none built yet |

## What the host gives the guest

- Its packages, as the read-only virtio-fs share `underlay-repo` from the
  app bundle. The guest's pacman takes them without signatures
  (`SigLevel = Optional TrustAll`): the guest trusts its host anyway, and
  the bundle is signed as a whole. The guest cannot write to the share.

## Touch ID

The guest's fingerprint reader asks the host to run a LocalAuthentication
check with a reason the host formats. The answer is an HMAC over the
nonce, user, purpose and result, under a per-install key in the host
Keychain and provisioned into the guest image. The host refuses while the
Mac is locked or the window is not key. Design only; not built.

## Lock

The Mac's own lock on sleep is the security boundary. The full-screen
window is not one: the escape chord leaves it, and anyone at an unlocked
Mac can use macOS. Locking the guest session (whatever locker the shell
uses) should lock the Mac screen with it, so one Touch ID press opens
both; the host offers that as an agent request, and the shell's lock
binding calls it.

Open: whether the guest session lock is still worth having when the Mac
lock covers it, and what an unlocked guest session behind a locked Mac
exposes over the network (Tailscale SSH stays up either way).
