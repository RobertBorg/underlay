# Development

```sh
cargo test
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
```

## Building

The VMM links native libraries built from upstream with this project's
patches. They need Homebrew's `meson ninja pkgconf llvm lld libepoxy
vulkan-loader vulkan-headers glslang` and Rust; the script fetches the
sources at the commits it pins and takes about ten minutes the first
time.

```sh
vendor/build.sh          # or: vendor/build.sh libkrun, after changing its patches
dist/dev-build.sh        # underlayd, signed for the hypervisor, and the app
host/.build/release/Underlay --underlayd target/release/underlayd [--windowed] -- \
    --disk disk.img --net gvproxy.sock
```

Without `--kernel` the VM's EFI firmware boots the disk, as a PC would;
`--kernel Image [--initrd initramfs.img]` boots a kernel directly, for
kernel work.

The app adds a `--display` per screen, the control socket and the display
service to `underlayd`'s arguments. Ctrl+Option+Command+Q stops the guest.

## Layout

The tree is split by where code runs, since the three parts build with
different toolchains for different systems. Rust that runs on the Mac and
Rust that runs in the guest share one workspace in `crates/`; the guest
crates build for `aarch64-unknown-linux-gnu`.

| Path | Contents | State |
|---|---|---|
| `crates/underlay-agent` | The guest agent (decision 11): power-off and the clock when `underlayd` says, the notch on the system bus (`org.underlay.Host`), the Mac's battery into `BAT0`, the clipboard of every Wayland session (decision 14), later Wi-Fi and Bluetooth state; a stub on the Mac | power-off, clock, notch, battery, clipboard |
| `crates/underlay-cli` | The `underlay` command for the Mac's terminal: a command or a shell in the running guest | runs commands with a terminal or pipes |
| `crates/underlay-bench` | Host side of the harness: one JSON result per suite run | `idle`, `drain`, `frames`, `boot`, `gpu` |
| `crates/underlayd` | The VMM: libkrun, device wiring, the control socket | boots the guest; display, keyboard, pointers, touchpad, the guest's cursor |
| `crates/underlay-proto` | Wire types between the app, `underlayd` and the guest agent | control socket, display channel, agent channel |
| `crates/underlay-probe` | Guest Wayland client the harness drives for frames and latency | not started |
| `host/` | The Swift app: window, input capture, hardware sources, Touch ID | full-screen window per display, keyboard, the trackpad raw to the guest, the guest's cursor drawn |
| `guest/macbridge` | `macbridge.ko`: battery, backlight, keyboard light, light sensor, lid | not started |
| `guest/libfprint-underlay` | The fingerprint reader whose scan is a Touch ID check on the host | not started |
| `guest/image` | The image builder: installs Arch Linux ARM and our packages onto a disk, in a VM | builds an image that boots by EFI |
| `guest/underlay-agent` | Package: the agent and its service, built from the workspace | builds |
| `guest/underlay-guest` | Package: the guest's settings for Underlay (GL through Zink, paced flips, growing the disk, console font, first-boot account, boot without waits, power key) | builds |
| `guest/kernel` | The guest kernel: Arch Linux ARM's recipe with Underlay's config | builds, boots |
| `dist/` | Entitlements, signing, the image build, the app bundle | development build, image build, bundle |
| `vendor/build.sh` | Builds libkrun, virglrenderer and KosmicKrisp from upstream at pinned commits with `patches/` applied, into `target/vendor/` | builds |
| `patches/` | Patch series for libkrun, virglrenderer and Mesa, described in `docs/PATCHES.md` | |
| `docs/` | The documents | |

The guest is stock Arch Linux ARM with our kernel and `underlay-guest`.
The image has no desktop; the first run offers to set one up (see First
run), and what runs after that is the user's.

## The guest image

The app ships a prebuilt disk image. Arch rolls, so an image only has to
boot: the first `pacman -Syu` brings it current, kernel included. The
image is built in a VM, since macOS cannot write ext4 or chroot into
Linux:

```sh
# On Arch Linux ARM with linux-underlay, dosfstools and gnupg installed:
guest/image/make-builder.sh builder.img
# On the Mac, with the kernel's Image, builder.img, and a directory with
# the linux-underlay and underlay-guest packages:
dist/build-image.sh -k Image -i builder.img -p pkgs/ -o disk.img [-c image.conf]
```

The builder partitions the disk (an ESP and a root partition of the
discoverable arm64 type), downloads the current ALARM tarball, checks its
signature against the ALARM build system's key in
`guest/image/archlinuxarm.asc`, replaces the stock kernel with ours,
installs systemd-boot, and powers off. `image.conf` sets the host name, a
user, extra packages, or a root SSH key for development images; the
settings are listed at the top of `guest/image/build-image.sh`. Images built with a key keep sshd on, the
shipped one has it off. `builder.img` carries its own copy of that
script but runs the checkout's, which `dist/build-image.sh` puts in the
share; it needs rebuilding only for a new kernel or a change to its
initcpio hooks.

A disk made larger on the Mac grows at the next boot: `systemd-repart`
extends the root partition and `systemd-growfs` the filesystem.

The kernel boots without an initramfs: virtio-blk and ext4 are built in,
so it mounts the root itself. The ESP is mounted at `/boot` by
`underlay-esp.service` rather than by a mount unit, and
`var-lib-machines.mount` is masked; both because systemd holds mount units
back for most of the first second of boot (see the comments in
`guest/underlay-guest`). The entry with the initramfs stays for recovery:
`bootctl set-oneshot arch-initramfs.conf` boots it once.

## The app bundle

```sh
dist/bundle.sh -k Image -b builder.img -p pkgs   # target/Underlay.app, 160 MB
dist/bundle.sh -i disk.img -p pkgs               # with the image inside, 630 MB
```

The bundle holds the app, `underlayd` and `gvproxy` as helpers, the
vendored libraries with every non-system library they load (install names
rewritten to `@rpath`), the Vulkan driver's manifest, the guest packages,
and what makes a machine's disk. That is the image builder (`-k`, `-b`:
the kernel and `guest/image/make-builder.sh`'s initramfs, with
`guest/image/build-image.sh`): on first run the app boots it in a VM of
its own against an empty disk, and it downloads Arch Linux ARM (some
800 MB, signature checked), updates it and installs the bundle's packages,
as `dist/build-image.sh` has it do for a development image
(`ImageBuild.swift`). The window shows how far it is; a failure (no
network, a mirror down) is named there with a button to try again, and the
builder's console is kept in `~/Library/Logs/Underlay/image-build.log`.
The result stays as `base.img` in `~/Library/Application Support/Underlay`,
so a further machine is a copy of it (a clone, on APFS) and needs no
network; a base a month old is built again when a machine is next made.
`Underlay --build-image DISK` does the same from a terminal, and
`UNDERLAY_SUPPORT=DIR` moves the app's folder, to try a bundle beside an
installed one. With `-i` the bundle carries an image instead, packed with
LZFSE (`Underlay --pack-image`), and first run needs no network and
unpacks it. Either way the disk is at
`~/Library/Application Support/Underlay/machines/ID/disk.img`, sparse; the
app grows the file to its set size, starts `gvproxy` with no port forwards and
boots the disk. A machine is one Linux installation: its folder holds the
disk and `machine.json` (name, processors, memory, disk size, shared
folders; `Machines.swift`). The settings window's Machines tab makes,
renames, copies (an APFS clone, which takes no room until the two differ)
and deletes them, and it and the menu bar item open another: the running
guest shuts down and the app opens again on the one chosen, as one runs
at a time. A new machine starts with the first run, and its name is the
guest's host name. A disk from before machines, at `Underlay/disk.img`,
becomes the machine `linux` at the next start.
The guest's serial console goes to `~/Library/Logs/Underlay/console.log`.

Settings are in the app's settings window (`Settings.swift`, kept in the
app's defaults by `Config.swift`); a machine's own are in its
`machine.json`: `cpus` (0, the default, is all but two), `memoryMiB`
(half the Mac's memory), `diskGiB` (128; the disk only grows) and the
shared folders. Those are read when the guest starts; the
window says when a change waits for a restart. `UNDERLAY_SSH_PORT=2222` in the environment
forwards that port to the guest's SSH, for development: images built
with a key have sshd on; the shipped image, like a fresh Arch install,
has it off until the user enables it.

On first boot the guest asks for a user name, a password and a time zone
on the console; that user can use sudo, and root stays locked. Nothing
else is in the image: no desktop, no display manager.

Every key goes to the guest, Cmd-Q included. The app keeps a few chords:
Ctrl-Opt-Cmd-Q shuts the guest down and quits (pressed again while it
shuts down, stops it at once), Ctrl-Opt-Cmd-H hides the app to get back
to macOS, Ctrl-Opt-Cmd-comma opens the settings, Ctrl-Opt-Cmd-S suspends
the guest and leaves for macOS (coming back wakes it), Ctrl-Opt-Cmd-R
restarts it with the settings as they are, Ctrl-Opt-Cmd-T starts a frame
trace and ends it (a sound marks each; see the harness), and
Ctrl-Opt-Cmd-F shows or hides the frame rate and stutter figures
(`Stutter.swift`) at the top right. Holding Ctrl-Opt-Cmd alone for a
moment shows the list over the guest. While macOS is in front the same
acts are in the app's menu bar item (`Interface.swift`); the settings
window is macOS's side too, so the guest's screens are put away while it
shows and come back when it closes.

`Underlay --ui-snapshots DIR` writes pictures of the first run's pages,
the settings' tabs and the list of keys and exits, with no guest
(`Snapshots.swift`). `UNDERLAY_UI=FIFO` takes the same acts as lines
written to a FIFO, and fills in the first run's window, for testing an
install from a script (`Remote.swift`).

## Shared folders

The settings' Sharing tab (and the first run) picks folders of the Mac's
for the guest; each becomes a virtio-fs device tagged `mac-NAME`, and
underlay-guest's `underlay-shares.service` mounts every such tag at
`/mnt/mac/NAME` at boot. The set is fixed for a boot. Shares use
libkrun's simplified permissions: a file has the modes it has on the Mac
and nothing about Linux ownership is kept in extended attributes; any
guest user can do with it what the Mac's user can. A share can be
read-only.

Every file there has one owner in the guest, uid and gid 1000 (the first
account; `underlayd --share-owner UID:GID`). Stock libkrun says a file is
owned by whoever asks, and so can let the guest cache no attribute: each
open, stat and close then crosses to the VMM several times, about 28 µs a
crossing. Our patch (`patches/libkrun/0017`) gives one owner, lets
attributes stand for a second, tells the guest to keep its cached pages of
a file that is unchanged since it last opened it, and drops the flush at
each close. Measured in the dev VM, before and after: open, read and
close of a small file 205 µs to 66; `find` over 5000 files again 300 ms
to 7; `git status` there 78 ms to 1; creating 5000 files 1.35 s to 0.84.
Large files were never the cost (about 2 GB/s written, 4 GB/s read). The
price is that a change made on the Mac can take up to a second to show in
Linux. What is left is the open and the release, one crossing each;
FUSE's open-less mode would end those, and needs care over truncation
and append to be right.

The figures (`Stutter.swift`): frames shown in the last second and frames
the guest drew, a bar a frame for the last three seconds against the
display's refresh, the frame time's median, 99th percentile and worst, the
time from the guest's flush to the glass and its parts (`underlayd`'s
copy, the app, the wait for the vsync), how the guest was let go for its
frames (on the display's clock, or by the deadline), the hitches by cause,
and the GPU driver's count of pipelines compiled and draws that waited for
one.

A hitch is a late frame in a moving picture: a gap of more than two and a
half vsyncs between frames that came at the full rate on both sides. Such
a gap is not always a late frame (an animation ends, another begins), so
each is given a cause from what is known, and only a known cause counts:
`shader`, a draw waited for the driver to compile (the driver counts,
Mesa patch 0008, and `underlayd` reports it); `host`, the frame was here
more than a vsync before it showed, or the guest was let go late; `guest`,
the guest took long while two fingers were on the trackpad or a wheel
turned, which redraws at every step. The rest are `pauses`, counted apart.
Whether or not the figures show, every gap goes to the app's log as
`hitch on screen N` or `gap on screen N` with its cause, the pointer
reports sent meanwhile, and the way of the last five frames in
milliseconds after the vsync before the gap: when the guest was let go to
draw each (`go`, and whether on the vsync timeline or on the app's
report), when its flush reached `underlayd` (`flush`), when the app got
it (`got`) and gave it to the layer (`set`). With the Accessibility permission (asked once,
on first launch) system shortcuts such as Cmd-Tab, Cmd-Space and Mission
Control's Ctrl-arrows go to the guest too; without it macOS keeps them.
An ad hoc signed build is a new app to macOS each time, so the permission
has to be given again after rebuilding.

While Underlay is in front the guest owns the pointer. The trackpad goes
to it raw, as a multitouch touchpad of the trackpad's size ("Underlay
Touchpad"), so the guest's libinput does motion, tapping, scrolling and
gestures with the guest's own settings; underlay-guest gives it Apple's
defaults (two-finger click is a right click, natural scrolling) and
pairs it with the keyboard for disable-while-typing. Other mice are a
relative "Underlay Mouse". The Mac's cursor stays still and hidden, and
the app draws the guest's cursor where the guest puts it; leaving the app
gives the pointer back to macOS where the guest's cursor was. macOS's own
trackpad gestures (between Spaces, Mission Control) still work.
`UNDERLAY_INPUT_LOG=1` logs where pointer events go and the trackpad's
frame rate. `UNDERLAY_SYNTH=FIFO` takes two-finger strokes from a FIFO
(`scroll SECONDS RATE_HZ SPEED_MM_S [JITTER_MS]` a line), to measure
scrolling without a hand; real fingers silence it for three seconds. In a window
(`--windowed`, for development) the pointer stays the Mac's, as an
absolute pointer per display.

If `underlayd` ends without the guest having powered off (a crash, a
VM that would not start), the app says so in a window with the end of
`underlayd`'s log, kept in `~/Library/Logs/Underlay/underlayd.log` by the
bundled app, and offers to start the guest again. `--background` starts a
development run behind the other apps.

Quitting asks the guest's agent to power off, or, in a guest without the
agent, presses its power button, and waits up to 15 seconds for it before
stopping the VM. The agent powers off whatever holds the power key or a
shutdown inhibitor.

The window covers the whole panel, the rows beside the MacBook's notch
included, so the guest has every pixel and nothing is letterboxed; the
part the notch hides is published for the desktop to keep clear. The
agent serves it on the system bus:

```sh
busctl get-property org.underlay.Host /org/underlay/Host org.underlay.Host1 Notches
# a(uuuuu) 1 0 1327 0 370 64    scanout, x, y, width, height in pixels
```

Scanout n is the output the guest calls `Virtual-(n+1)`; the property
emits `PropertiesChanged` when a screen changes, and a screen without a
notch is left out. A bar can split around it, or a compositor reserve
it, for example Hyprland's `monitor = Virtual-1, addreserved, 64, 0, 0, 0`
to keep windows below it.

The Mac's battery is the guest's: the app reads AppleSmartBattery on
every power-source change and every 30 seconds, and the agent writes it
into `AC` and `BAT0`, power supplies of the kernel's `underlay_power`
module (kernel patch 0103), so UPower and any bar show the charge, the
draw and the time left as on a Linux laptop. A Mac without a battery
shows mains and no battery.

The guest has no sleep of its own: when the Mac sleeps the guest simply
stops, and the app sets its clock on wake. Suspending for real from
inside the guest would reset its virtio devices, which libkrun cannot
bring back. Suspend still works as a desktop expects, with its last step
replaced (decision 15): `systemctl suspend`, or an idle daemon's, runs
logind's whole suspend, lockers included, and puts the Mac to sleep; the
Mac going to sleep by itself has the guest suspend first, for up to eight
seconds. `defaults write <bundle id> guestSleepsMac -bool NO` keeps a
suspend in the guest from sleeping the Mac, and `UNDERLAY_SLEEP_DRYRUN=1`
logs what would sleep and wakes the guest two seconds later.

Sound: the guest has a virtio-snd card (one playback and one capture
stream) that plays through the Mac's default output, so the Mac's volume
and output device apply. Like any Arch install the image has no sound
server; `pipewire`, `wireplumber` and `pipewire-pulse` find the card as
a stereo sink and source. The microphone is the Mac's default input, in
use only while something in the guest records; macOS asks once for
access, and records silence if it is denied.

## The Mac and Linux together

Three things make the two feel like one machine; each is a switch in the
settings' Sharing tab, read when Linux starts.

**Ports.** The agent reads `/proc/net/tcp` and `tcp6` every second and
tells `underlayd` what listens, 1024 and up (`ports.rs`; agent protocol
8). `underlayd` asks gvproxy, through its API socket (`--forward`), to
listen on the Mac's `127.0.0.1` at the same port and pass connections to
the guest (`forward.rs`), and to stop when the listener goes. So
`python -m http.server` in Linux answers at `localhost:8000` in the Mac's
browser. A program that listens on the guest's localhost alone, as most
development servers do, cannot be reached from the network; the agent
relays for it from a port of its own. A port something on the Mac already
has stays the Mac's, and the log says so once.

**`underlay`.** `Contents/Helpers/underlay` (`crates/underlay-cli`; the
settings link it into `/usr/local/bin`) runs a command in the running
guest: `underlay` alone is a login shell, `underlay make -j8` a command
with the terminal, `tar c . | underlay tar x` one with pipes, and the exit
status is the command's. The agent listens on vsock port 1101, and libkrun
gives the host a Unix socket whose connections arrive there
(`--exec PATH`, in the app's folder in the temporary directory, where the
command looks). The agent starts the command with `systemd-run` as the
guest's first account (`-u NAME` for another), in its login shell, with
the session's bus and Wayland display when there is one, so a program with
a window opens on the desktop. Run from a folder the Mac shares, the
command starts in that folder under `/mnt/mac`. `UNDERLAY_EXEC=PATH` names
the socket of a VM started by hand.

**`mac-open`.** In the guest, `mac-open https://…` opens a web address in
the Mac's browser, and `mac-open PATH` (or nothing, for the folder you are
in) shows a file or folder of a shared folder in the Finder. It is the
agent's binary under another name; it connects to vsock port 1102, which
`underlayd --host-open` listens on (`hostopen.rs`), and `docs/SECURITY.md`
says what the host will and will not do for it.

**The Mac's applications.** The settings keep a list of applications
Linux may open (Sharing, Mac applications; `macApps` in the defaults, by
bundle identifier). When Linux starts the app writes their names, address
schemes and icons to a folder (`MacApps.swift`) that `underlayd --mac-apps
DIR` reads. The guest's agent asks for the list when it connects and writes
a desktop entry for each in `/usr/local/share/applications`
(`underlay-mac-ID.desktop`, icon beside it in
`/usr/local/share/underlay/mac-apps`), so every desktop's launcher lists
them; the entry runs `mac-open --app ID`, which opens the application or
brings it to the front (`open -b`), and is the handler for the
application's own address schemes (`spotify:`). `mac-open --apps` prints
the list. Nothing in this is one desktop's: a shell that wants a dock or a
key for a Mac application has the command and the entries to build on.

**Between the app and a desktop.** What the app and a Linux session say to
each other travels as bridge messages (`Bridge` in `underlay-proto`): a
topic and bytes, which `underlayd` carries between the control socket and
the agent without reading. So a new thing of this kind is Swift
(`Bridge.swift`) and the agent (`desk.rs`) only. The agent starts
`underlay-agent desk` as the user of each session that has a bus and a
compositor. It monitors the bus for `org.freedesktop.Notifications.Notify`
and sends each up as `notice`; the app shows it as a Mac notification while
Linux is not in front (`noticesOnMac`). And it is
`org.mpris.MediaPlayer2.underlay` while the Mac plays something: the app
hears Spotify and Music announce what they play and sends it down as
`media`; `media-cmd` comes back from a media key, a panel or `playerctl`,
and the app passes it to the player by AppleScript (`mediaInLinux`, off
unless switched on). `UNDERLAY_TRACE_BRIDGE=1` in the app's environment
logs each message. Neither is one desktop's: anything that speaks MPRIS or
posts notifications takes part.

**Touch ID.** With `touchID` on, the app tells the agent (`touch-config`),
which puts one line ahead of the password's in `/etc/pam.d/sudo` and
`/etc/pam.d/polkit-1` (and takes it out when switched off): `auth
sufficient pam_exec.so quiet /usr/lib/underlay/underlay-agent touch`. That
command asks the agent over `/run/underlay/touch.sock`, the agent asks the
app (`touch`), and the app asks for a finger (`LAContext`, biometrics only)
while Linux is in front. A yes ends PAM's question; anything else (no
sensor, no finger enrolled, the prompt dismissed, the app not in front, a
minute gone, no host at all) and PAM asks for Linux's password as before.
The password is never removed from the path, so a Mac without its
fingerprints is a Linux that asks for its password.

**An encrypted disk.** LUKS2 on the root partition, opened in the
initramfs as on any Arch install (`cryptdevice=`, mkinitcpio's `encrypt`).
Ours is where the key comes from: a hook, `underlay-unlock`, runs first
and asks the host over vsock (`DISK_PORT`; `underlayd`'s `diskkey` passes
the question to the app, `DiskLock.swift`). The volume has two key slots:
a random key in the Mac's keychain, handed over after Touch ID, and a
passphrase, which the app asks for when the keychain or the finger is not
there, and which `encrypt` asks for on the console when no host answers.
Either opens the disk with plain `cryptsetup` anywhere.

Encrypting is in place. Settings, Machine, Encrypt takes the passphrase
and has the agent get ready (`disk-prepare`: an mkinitcpio drop-in with
the two hooks, a rebuilt initramfs, a boot entry `arch-luks.conf` naming
the volume to be, made the default). On the next start the hook finds the
partition still plain, gets both keys, shrinks the filesystem by 32 MiB
for the header and runs `cryptsetup reencrypt --encrypt`, which goes on
where it stopped if interrupted. If it cannot begin, Linux starts as it
was. All of the disk is written once, so the disk's file on the Mac grows
to its full size until Linux's next `fstrim` gives back what is unused.
A disk made larger in the settings is larger in Linux from the second
start after: the first grows the partition under a volume opened at the
old size.

Without the app: `underlayd --disk-key-file FILE --disk-pass-file FILE`
answer in its place, and `underlay-agent disk-prepare VOLUME` (a UUID of
your choosing) is what the Encrypt button has the agent do.

## First run

With no disk yet, the bundled app first shows a window: what Underlay
is, the Linux account to make, a desktop to set up, the Accessibility and microphone
permissions (with what to do in System Settings while that is open, and a
tick once macOS has it), the folders and clipboard to share, the app's
keys, and then the making of the disk with its progress
(`Onboarding.swift`). The account goes to
the guest's agent once it connects, and `firstboot` (underlay-guest) makes
it before the console's login prompt, logging it in on tty1 if asked; a
guest whose app sends no account asks on the console instead.
`Underlay --onboarding --underlayd ...` shows the window in a
development run.

The desktop chosen there (KDE Plasma, Hyprland, GNOME or none) goes with
the account, and `firstboot` then runs `/usr/lib/underlay/setup-desktop`
on the console. It installs, from Arch's repositories, what every choice
gets (PipeWire with WirePlumber, NetworkManager in place of
systemd-networkd, fonts, Chromium) and the desktop with a few companions;
gives the account a starting configuration from
`/usr/share/underlay/desktop` where the desktop's defaults do not fit
(Hyprland's whole configuration, the trackpad's settings for Plasma and
GNOME), never over a file that is there; and writes the session's command
to `/etc/underlay/session`, which `/etc/profile.d/underlay-session.sh`
runs at a login on the first console. Only GNOME gets a display manager
(GDM, logging the account in if the first run said so): its shell starts
only in a session logind counts as graphical. A
set-up the network interrupts leaves the account and the console, and
says how to run it again; run by hand it adds a second desktop.

The image's locale is `en_US.UTF-8`, set by underlay-guest where the
stock `LANG=C` was still in place. Plasma and GNOME start with their idle
timers off (no dimming, lock or suspend after a while without input):
time spent in macOS would count as idle (decision 17). The set-up
installs rtkit, so PipeWire's threads run at realtime priority.

The agent follows the Mac's time zone and natural scrolling
(`prefs.rs`): the zone through systemd-timedated, scrolling in Hyprland
(checked every two seconds, so a config reload does not undo it) and
sway through their sockets, in KWin and GNOME through the session bus
(`underlay-agent scroll`, run as the session's user, once per login).
`defaults write <bundle id> followTimeZone -bool NO` and
`followScrolling -bool NO` leave each to the guest.

## Updating the guest's packages

The bundle carries our packages (`linux-underlay`, `underlay-agent`,
`underlay-guest`) as a pacman repository, made by `dist/repo.py` from
`bundle.sh -p DIR`. The app shares it read-only as `underlay-repo`; at
boot `underlay-repo.service` copies it to `/var/lib/underlay/repo` when it
changed, and pacman.conf's `[underlay]` section, added by underlay-guest
before the distribution's repositories, points there. A newer app
therefore updates the guest the Arch way: `pacman -Syu`. The local copy
keeps pacman working when the share is missing.

A disk made before underlay-guest 1-10 has no `[underlay]` section yet;
once, as root:

```sh
mount -t virtiofs -o ro underlay-repo /mnt && pacman -U /mnt/*.pkg.tar.* && umount /mnt
```

## The harness

Every claim of done carries a number from a suite. Each run writes
`local/results/<suite>-<label>-<unix time>.json` with the machine, the
macOS build, the commit (with `-dirty` when the tree had changes), the
image version and the power state. `local/` is not tracked: results,
baselines and working notes describe one machine, not the project.

powermetrics needs root. Either run the bench under sudo, or once run
`sudo dist/allow-powermetrics.sh`, which lets your account run a wrapper
that does nothing but read powermetrics the way the bench does; the bench
then uses it through `sudo -n`.

```sh
cargo build --release
# Native baseline: ten minutes, with powermetrics, so it counts for a gate.
./target/release/underlay-bench idle --label native --powermetrics
# The VMM against that baseline.
./target/release/underlay-bench idle --label underlay --target underlayd \
    --powermetrics --baseline local/results/idle-native-<time>.json
```

```sh
# Battery, unplugged, one hour: nothing running, then a light workload.
./target/release/underlay-bench drain --label native
./target/release/underlay-bench drain --label native --workload ./workload.sh
```

```sh
# Boot time of the bundled app, three boots.
./target/release/underlay-bench boot --label underlay
```

```sh
# Frame cadence while the guest animates; the app must be running. The
# workload runs for the whole recording and is killed after it.
./target/release/underlay-bench frames --label underlay \
    --workload "ssh guest 'timeout 75 es2gears_wayland -fullscreen'"
# Event to screen, with a terminal focused in the guest.
./target/release/underlay-bench latency --kind key
./target/release/underlay-bench latency --kind pointer
# Analyse a trace again.
./target/release/underlay-bench frames --trace local/results/frames-underlay-<time>.csv
```

A run shorter than ten minutes or without powermetrics is marked
unofficial in its result and in what it prints. Missing data is recorded as
missing, never as zero: a target that exits mid-run has gaps, not idle
samples.

| Suite | State |
|---|---|
| `idle` | Host CPU of the target, idle wakeups per process (`top -l -d`, no root), package power and kernel wakeups (`powermetrics`, root) |
| `drain`, `drain-light` | Battery charge, voltage and amperage from IOKit every minute for an hour, unplugged; refuses to start or continue on mains. `--workload` runs a command each minute and makes it `drain-light` |
| `frames` | The app records when each guest frame reached a layer and every vsync of its screen (SIGUSR2 starts and stops it); the suite works out which frame each vsync showed: frames shown per second, frame time percentiles, frames replaced unseen, repeated vsyncs, guest flush to app and to vsync. Counts for a gate with a workload and at least a minute |
| `boot` | Starts the app (or `--command`) and follows the guest's console: seconds to the kernel's first line, to systemd, to getty starting (when the screen shows a login prompt) and to the serial console's prompt (agetty waits a second more on a serial line), then the time to shut down on SIGTERM. Milestones the console does not show (a `quiet` kernel, systemd with `TERM=dumb`) are recorded as missing. Three runs or more count for a gate |
| `gpu` | Through a command that runs commands in the guest (`--guest "ssh ..."`), with a Hyprland session there: a Vulkan device that is not a CPU (`vulkaninfo`), the compositor's renderer on that device and not a software one (Hyprland's log), and vkcube in the session recorded by `frames`. Counts for a gate with at least a minute |
| `latency` | Posts key presses (`a` and Backspace by turns, into a terminal focused in the guest) or pointer motion at the HID level, with the app in front and its trace on; for each: event to the app sending it, to the guest's answer reaching the host (a frame's flush, or a move of its cursor), and to the vsync after the app committed it. Samples that land while the guest is already drawing are discarded, not credited. Needs the Accessibility permission for the terminal that runs it; 200 samples or more count |
| `scroll`, `wake`, `soak`, `io`, `net` | not started |
