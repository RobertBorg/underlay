# Architecture

This document describes how Underlay is put together: the processes
involved, where their code lives, and how each subsystem works. The
reasons behind the larger choices are in [design.md](design.md).

## Contents

- [Overview](#overview)
- [Repository layout](#repository-layout)
- [The guest](#the-guest)
- [Display](#display)
- [Input](#input)
- [Sound](#sound)
- [Camera](#camera)
- [Power, sleep and the clock](#power-sleep-and-the-clock)
- [Shared folders](#shared-folders)
- [Host and guest integration](#host-and-guest-integration)
- [Disk encryption](#disk-encryption)
- [Machines and the first run](#machines-and-the-first-run)
- [Guest package updates](#guest-package-updates)
- [Files on the Mac](#files-on-the-mac)

## Overview

Underlay consists of three parts.

| Component | Language | Role |
|---|---|---|
| The app | Swift | Owns the windows, captures input, reads the Mac's hardware state and presents the settings and first-run interface. |
| `underlayd` | Rust | The virtual machine monitor. It links libkrun, exposes each host resource as a virtio device and relays messages between the app and the guest. |
| The guest | Linux | Stock Arch Linux ARM with a patched kernel, a settings package and `underlay-agent`, a small daemon that handles what no virtio device covers. |

```mermaid
flowchart LR
    subgraph macOS
        app["Underlay.app<br/>windows, input, settings"]
        vmm["underlayd<br/>libkrun, virglrenderer, KosmicKrisp"]
        net["gvproxy<br/>user-mode networking"]
    end
    subgraph Guest["Arch Linux ARM guest"]
        kernel["linux-underlay<br/>virtio drivers"]
        agent["underlay-agent"]
        desktop["Wayland desktop"]
    end
    app -- "control socket" --> vmm
    vmm -- "IOSurfaces over Mach" --> app
    vmm -- "virtio" --> kernel
    vmm -- "vsock" --> agent
    vmm -- "unixgram" --> net
    desktop --> kernel
```

The app starts `underlayd` and `gvproxy` as child processes. It talks to
`underlayd` over a Unix control socket and receives frames from it as
IOSurfaces over a Mach service. `underlayd` talks to the guest through
virtio devices and, for everything else, through vsock connections to
`underlay-agent`.

## Repository layout

Rust code for both the host and the guest lives in one Cargo workspace
under `crates/`. The guest crates are built for
`aarch64-unknown-linux-gnu`. Code built with other toolchains has its own
top-level directory.

| Path | Contents |
|---|---|
| `crates/underlayd` | The VMM: libkrun setup, device wiring, the control socket, port forwarding and disk key handling |
| `crates/underlay-proto` | The wire types shared by the app, `underlayd` and the agent |
| `crates/underlay-agent` | The guest agent, which also provides the `mac-open` command |
| `crates/underlay-cli` | The `underlay` command for the Mac's terminal |
| `crates/underlay-bench` | The measurement harness |
| `host/` | The Swift app |
| `guest/kernel` | The `linux-underlay` package: Arch Linux ARM's kernel recipe with Underlay's configuration and patches |
| `guest/underlay-agent` | The package for the agent, its systemd service and its initcpio hook |
| `guest/underlay-guest` | The package that holds the guest's configuration |
| `guest/image` | The image builder, which installs Arch Linux ARM onto a disk from inside a VM |
| `patches/` | The patch series for libkrun, virglrenderer and Mesa, described in [patches.md](patches.md) |
| `vendor/build.sh` | Fetches those projects at pinned commits, applies the patches and builds them into `target/vendor/` |
| `dist/` | Entitlements, code signing, and the scripts that build the image, the app bundle, the disk image and a release |
| `site/` | The project's website |

## The guest

A machine's disk holds a stock Arch Linux ARM installation. Three
packages are added to it:

| Package | Contents |
|---|---|
| `linux-underlay` | The kernel, replacing the stock one |
| `underlay-agent` | The agent, its service and the initcpio hook that unlocks an encrypted disk |
| `underlay-guest` | Configuration: OpenGL through Zink, host-paced page flips, disk growth, share mounts, the first-boot service and boot-time tuning |

### Boot

The guest boots through libkrun's embedded EDK2 firmware and systemd-boot
from its own EFI system partition, as a physical machine would. The
kernel belongs to the guest and is updated by pacman.

The kernel boots without an initramfs. virtio-blk and ext4 are built in,
so the kernel mounts the root filesystem itself. A second boot entry that
uses the initramfs is kept for recovery and can be selected once with
`bootctl set-oneshot arch-initramfs.conf`.

Two units are adjusted to keep systemd from delaying the first second of
boot. The ESP is mounted at `/boot` by `underlay-esp.service` instead of
a mount unit, and `var-lib-machines.mount` is masked. The comments in
`guest/underlay-guest` explain both.

For kernel development, `underlayd --kernel Image [--initrd FILE]` skips
the firmware and loads a kernel directly.

### Disk

The disk is a sparse file with a GPT partition table: an EFI system
partition and a root partition of the discoverable arm64 type. It takes
only the space in use. When the file is enlarged on the Mac,
`systemd-repart` extends the root partition and `systemd-growfs` extends
the filesystem at the next boot.

## Display

Each Mac display becomes a virtio-gpu scanout. The app opens one
full-screen window per display and passes a `--display` argument for each
to `underlayd`.

### Rendering

The guest renders with Vulkan through Venus. On the host, virglrenderer
runs the Venus commands on KosmicKrisp, Mesa's Vulkan driver for Metal.
OpenGL clients in the guest use Zink on top of Venus. There is no
software rendering path.

### Presentation

The guest's scanout buffer is shared memory that only `underlayd` can
see. For each frame, `underlayd` copies the damaged region into an
IOSurface with a GPU blit and sends the app a small Mach message that
names the surface. The app assigns the surface to a Core Animation layer.
The app does no rendering of its own.

The app displays each scanout as a grid of 256-pixel tiles and updates
only the tiles that a frame changed, so WindowServer recomposites only
that part of the screen.

### Pacing

The guest kernel fences each flush of its primary plane and completes the
page flip when the host signals the fence. `underlayd` releases the fence
on the vsync timeline of the display, which the app reports from a
display link. The guest therefore draws at most one frame ahead of the
Mac's display. Pacing is described in detail in
[design.md](design.md#frame-pacing-is-driven-by-the-macs-display).

### Cursor

The guest's cursor is a virtio-gpu cursor plane. `underlayd` forwards the
cursor image and its position to the app, which draws it in its own
layer. Moving the pointer does not make the guest render a frame.

### The notch

The window covers the whole panel, including the area on either side of
the MacBook's notch, so the guest has every pixel. The rectangle hidden
by the notch is published by the agent on the system bus so that a
desktop can keep it clear:

```sh
busctl get-property org.underlay.Host /org/underlay/Host org.underlay.Host1 Notches
# a(uuuuu) 1 0 1327 0 370 64
```

Each entry is a scanout number followed by x, y, width and height in
pixels. Scanout *n* is the output the guest names `Virtual-(n+1)`. The
property emits `PropertiesChanged` when a display changes, and a display
without a notch is omitted.

### Frame statistics

⌃⌥⌘F shows an overlay (`Stutter.swift`) with:

- the frames displayed and the frames the guest drew in the last second
- a bar per frame for the last three seconds
- the median, 99th percentile and worst frame time
- the time from the guest's flush to the display, broken down by stage
- a count of hitches by cause

A hitch is a gap of more than two and a half vsync periods between frames
that were otherwise arriving at the full rate. Each hitch is attributed
to one of three causes, and only attributed hitches are counted:

| Cause | Meaning |
|---|---|
| `shader` | A draw call waited for the GPU driver to compile a pipeline |
| `host` | The frame arrived more than one vsync before it was shown, or the guest was released late |
| `guest` | The guest took too long to render while the trackpad or a scroll wheel was in use |

Unattributed gaps are reported separately as pauses. Every gap is written
to the app's log with its cause and the timing of the five preceding
frames.

## Input

### Keyboard

Every key event is delivered to the guest, including Command-Q. With the
Accessibility permission, an event tap also captures system shortcuts
such as Command-Tab, Command-Space and Mission Control, and delivers them
to the guest. Without the permission, macOS keeps those shortcuts.

Media keys are sent as the XF86 keys a Linux laptop's keyboard produces.
Brightness and keyboard backlight keys remain with macOS.

The app reserves the Control-Option-Command chords listed in the
[README](../README.md#usage), plus ⌃⌥⌘T, which starts and stops a frame
trace for the benchmarking harness.

### Trackpad and mouse

While Underlay is in front, the guest owns the pointer. The trackpad's
touches are forwarded as a multitouch touchpad of the same physical size
(named "Underlay Touchpad"), and the guest's libinput interprets them.
`underlay-guest` configures the touchpad with Apple's defaults:
two-finger click as right click, natural scrolling, and
disable-while-typing.

Other pointing devices appear as a relative mouse named "Underlay Mouse".

The Mac's own cursor is hidden and detached from the mouse while the app
is in front. When the app loses focus, macOS regains the pointer at the
position of the guest's cursor.

## Sound

The guest has a virtio-snd card with one playback stream and one capture
stream. Playback goes to the Mac's default output device, so the Mac's
volume and output selection apply. Capture uses the Mac's default input
and holds the microphone only while something in the guest is recording.

The base image has no sound server. PipeWire with WirePlumber, installed
by the desktop setup, detects the card as a stereo sink and source.

## Camera

The host app captures the Mac's built-in camera with AVFoundation. Camera
sharing is off by default and is enabled separately for each machine in
**Settings → Sharing**. The Linux camera appears as **Underlay Camera**.
Listing devices leaves the physical camera idle.

The app connects to a Unix socket in the VM's private runtime directory.
libkrun maps it to the guest camera service over vsock. The guest service
creates a V4L2 loopback device and requests one frame at a time while a
client is streaming. A udev rule holds back desktop access until the
receiver attaches its producer, so PipeWire first sees a capture device.
The host sends 1280 × 720 NV12 and the guest writes
planar YUV420 to the device. `linux-underlay` ships the matching loopback
module and `underlay-agent` ships the receiver.

## Power, sleep and the clock

### Battery

The app reads the Mac's battery state on every power-source change and
every 30 seconds. The agent writes it into the `AC` and `BAT0` power
supplies of the kernel's `underlay_power` module, so UPower and desktop
panels show the charge, the power draw and the time remaining.

### Suspend

The guest cannot perform a real suspend, because libkrun cannot restore
virtio devices afterwards. Suspend is therefore implemented by logind
with its final step replaced: `systemd-suspend.service` runs
`underlay-agent suspend`, which notifies the host and returns when the
host reports the wake.

- A suspend started in the guest puts the Mac to sleep.
- A sleep started on the Mac is delayed for up to eight seconds while the
  agent asks logind to suspend, so that screen lockers run first.

### Clock and time zone

The guest's clock stops while the Mac sleeps. `underlayd` sends the Mac's
time to the agent when it connects and after each wake. The agent also
applies the Mac's time zone through systemd-timedated.

### Shutdown

Quitting the app asks the agent to power the guest off, bypassing
shutdown inhibitors. The app waits up to 15 seconds before stopping the
VM. A guest without the agent receives a power-button press instead.

If `underlayd` exits without the guest having powered off, the app shows
the end of `underlayd`'s log and offers to start the guest again.

## Shared folders

Folders selected in the settings or during the first run are exposed as
virtio-fs devices tagged `mac-NAME`. `underlay-shares.service` mounts
each of them at `/mnt/mac/NAME` during boot. The set of shares is fixed
for the lifetime of a boot. A share can be read-only.

Shares use libkrun's simplified permission model. Files keep the modes
they have on the Mac, and every file is owned by UID and GID 1000 in the
guest, which is the first account. The owner can be changed with
`underlayd --share-owner UID:GID`.

A libkrun patch lets the guest cache file attributes for one second and
keep cached pages of unchanged files. The effect on common operations,
measured against unpatched libkrun:

| Operation | Patched | Unpatched |
|---|---|---|
| Open, read and close a small file | 66 µs | 205 µs |
| `find` over 5,000 cached files | 7 ms | 300 ms |
| `git status` in a repository | 1 ms | 78 ms |
| Create 5,000 files | 0.84 s | 1.35 s |

Large files are written at about 2 GB/s and read at about 4 GB/s in both
configurations. The cost of the cache is that a change made on the Mac
can take up to one second to appear in Linux.

## Host and guest integration

Each feature in this section has a switch in the Sharing tab of the
settings window. [security.md](security.md) lists what the host accepts
from the guest for each of them.

### Port forwarding

The agent reads `/proc/net/tcp` and `/proc/net/tcp6` once a second and
reports the listening ports numbered 1024 and above. `underlayd` asks
gvproxy to listen on the same port on the Mac's `127.0.0.1` and to
forward connections to the guest. The forward is removed when the
listener goes away.

A program that listens only on the guest's loopback address is reached
through a relay port that the agent opens. A port that is already in use
on the Mac is left alone.

### The `underlay` command

`underlay` runs a command in the running guest from the Mac's terminal.
The agent listens on a vsock port, which libkrun exposes to the host as a
Unix socket in the app's temporary directory. The agent starts the
command with `systemd-run` as the first account, in its login shell, with
access to the session bus and the Wayland display when a session exists.

| Invocation | Result |
|---|---|
| `underlay` | A login shell |
| `underlay CMD ARGS` | Runs the command with a terminal and returns its exit status |
| `underlay -u NAME CMD` | Runs the command as another account |
| `... \| underlay CMD` | Standard input and output are passed through |

When run from inside a shared folder, the command starts in the
corresponding directory under `/mnt/mac`.

### `mac-open`

`mac-open` is the agent's binary under another name. It asks the host to
open something on the Mac.

| Invocation | Result |
|---|---|
| `mac-open https://example.org` | Opens the URL in the Mac's default browser |
| `mac-open PATH` | Reveals a file or folder of a shared folder in the Finder |
| `mac-open --app ID` | Opens a Mac application from the allowed list |
| `mac-open --apps` | Prints the allowed applications |

### Mac applications in the Linux launcher

The settings hold a list of Mac applications that Linux is allowed to
open. The agent writes a desktop entry for each into
`/usr/local/share/applications`, so every desktop's launcher lists them.
Each entry runs `mac-open --app ID` and is registered as the handler for
the application's own URL schemes.

### Notifications and media

Messages between the app and a Linux session travel as bridge messages: a
topic and a payload that `underlayd` relays without interpreting. The
agent runs a helper as the user of each graphical session.

- **Notifications.** The helper monitors the session bus for
  `org.freedesktop.Notifications.Notify` calls. The app shows each as a
  Mac notification while Linux is not in front.
- **Media.** While Spotify or Music is playing on the Mac, the helper
  registers `org.mpris.MediaPlayer2.underlay` with the current track.
  Playback commands from media keys, panels or `playerctl` are passed
  back to the Mac's player.

### Clipboard

The Mac's pasteboard and the guest's Wayland selection are synchronised
when the user switches sides. The Mac's contents are sent to the guest
when the app comes to the front, and the guest's most recent copy is
placed on the pasteboard when the app goes to the back. Text and PNG
images are supported, up to 32 MiB.

In the guest, the helper uses the data-control protocol (the `ext` or
`wlr` variant). Compositors that implement it, including Hyprland, sway,
niri and KWin, need no configuration. GNOME does not implement it, so the
clipboard is not shared there.

### Touch ID

When Touch ID is enabled, the agent adds one line ahead of the password
line in `/etc/pam.d/sudo` and `/etc/pam.d/polkit-1`:

```
auth sufficient pam_exec.so quiet /usr/lib/underlay/underlay-agent touch
```

The command asks the agent, the agent asks the app, and the app requests
a fingerprint with LocalAuthentication while Linux is in front. A
successful check satisfies PAM. Any other outcome falls through to the
Linux password, which is never removed from the stack.

### Scrolling direction

The agent applies the Mac's natural-scrolling setting to the guest:
through the compositor's socket in Hyprland and sway, and through the
session bus in KWin and GNOME.

## Disk encryption

An encrypted machine uses LUKS2 on its root partition, opened in the
initramfs with mkinitcpio's `encrypt` hook as on any Arch installation.
Underlay adds a hook, `underlay-unlock`, that runs first and requests the
key from the host over vsock.

The volume has two key slots:

| Slot | Stored | Used when |
|---|---|---|
| A random key | In the Mac's login keychain | Released to the guest after a Touch ID check |
| A passphrase | Nowhere | Requested by the app when the keychain or Touch ID is unavailable, and by the console when no host responds |

Either slot opens the disk with plain `cryptsetup` on any Linux system.

Encryption is applied in place. The Encrypt button in the settings takes
a passphrase and has the agent prepare the boot configuration. On the
next start, the hook shrinks the filesystem by 32 MiB to make room for
the header and runs `cryptsetup reencrypt --encrypt`, which resumes if it
is interrupted. If the process cannot begin, the guest boots unencrypted
as before.

Because every block is written once, the disk file on the Mac grows to
its full size until the guest's next `fstrim`.

## Machines and the first run

### Machines

A machine is one Linux installation. Its directory holds the disk image
and `machine.json`, which stores the name, processor count, memory, disk
size and shared folders. The Machines tab of the settings creates,
renames, duplicates and deletes machines. A duplicate is an APFS clone
and takes no additional space until the two diverge. One machine runs at
a time.

| Setting | Default |
|---|---|
| `cpus` | All of the Mac's cores but two |
| `memoryMiB` | Half of the Mac's memory |
| `diskGiB` | 128. The disk can be enlarged but not shrunk. |

These values are read when the guest starts. The settings window
indicates when a change requires a restart.

### Building the disk

The app bundle contains an image builder: a kernel and an initramfs that
run `guest/image/build-image.sh` in a temporary VM. On the first run, the
builder:

1. partitions an empty disk
2. downloads the current Arch Linux ARM tarball and verifies its
   signature against the key in `guest/image/archlinuxarm.asc`
3. replaces the stock kernel with `linux-underlay` and installs the
   bundled packages
4. installs systemd-boot

The result is kept as `base.img`, so further machines are clones of it
and need no network. A base image older than a month is rebuilt when the
next machine is created.

A bundle can instead carry a finished image, compressed with LZFSE, in
which case the first run needs no network.

### First-run window

When no machine exists, the app shows a window that collects:

- the Linux account name and password
- the desktop to install
- the Accessibility and microphone permissions
- the folders and clipboard directions to share

The account details are sent to the agent, and the `firstboot` service
creates the account before the first login prompt. A guest that receives
no account asks for one on the console.

### Desktop setup

`firstboot` runs `/usr/lib/underlay/setup-desktop` with the chosen
desktop. It installs the following from Arch's repositories:

| Choice | Installed |
|---|---|
| Every choice | PipeWire with WirePlumber, NetworkManager, rtkit, fonts and Chromium |
| KDE Plasma | Plasma and its companions, started from the login shell on the first console |
| Hyprland | Hyprland with a complete starting configuration, started the same way |
| GNOME | GNOME with GDM, because GNOME Shell requires a session that logind classifies as graphical |
| None | Nothing further |

A starting configuration is written to the account's home directory only
where the desktop's defaults do not suit the machine. Existing files are
never overwritten, and package updates do not touch them.

Plasma and GNOME start with their idle timers disabled, because time
spent in macOS would otherwise count as idle time in the guest.

## Guest package updates

The app bundle carries `linux-underlay`, `underlay-agent` and
`underlay-guest` as a pacman repository. The app shares it read-only with
the guest. At boot, `underlay-repo.service` copies it to
`/var/lib/underlay/repo` if it has changed, and the `[underlay]` section
of `pacman.conf` points there.

Installing a newer version of the app therefore updates the guest's
packages at the next `pacman -Syu`. The local copy keeps pacman working
when the share is unavailable.

## Files on the Mac

| Path | Contents |
|---|---|
| `~/Library/Application Support/Underlay/machines/ID/disk.img` | A machine's disk |
| `~/Library/Application Support/Underlay/machines/ID/machine.json` | A machine's settings |
| `~/Library/Application Support/Underlay/base.img` | The base image that new machines are cloned from |
| `~/Library/Logs/Underlay/underlayd.log` | The VMM's log |
| `~/Library/Logs/Underlay/console.log` | The guest's serial console |
| `~/Library/Logs/Underlay/image-build.log` | The image builder's console |

Application-wide settings are stored in the app's user defaults.
