# Design decisions

This document records the technical decisions that shaped Underlay where
there was a real alternative. Each entry gives the context, the decision,
the alternatives that were considered, and the conditions under which the
decision should be reconsidered.

Measurements were taken on a 14-inch MacBook Pro with an M4 Pro, using
the harness described in [benchmarking.md](benchmarking.md).

## Contents

**Platform**

1. [The guest is stock Arch Linux ARM, booted by EFI](#the-guest-is-stock-arch-linux-arm-booted-by-efi)
2. [The platform exposes standard Linux interfaces only](#the-platform-exposes-standard-linux-interfaces-only)
3. [The VMM is built on libkrun 1.19](#the-vmm-is-built-on-libkrun-119)
4. [A guest agent handles what no device covers](#a-guest-agent-handles-what-no-device-covers)
5. [The desktop is installed at first run](#the-desktop-is-installed-at-first-run)

**Graphics**

6. [Vulkan through Venus and KosmicKrisp](#vulkan-through-venus-and-kosmickrisp)
7. [Frames reach the app as IOSurfaces](#frames-reach-the-app-as-iosurfaces)
8. [Frame pacing is driven by the Mac's display](#frame-pacing-is-driven-by-the-macs-display)
9. [Built-in and external displays are both supported](#built-in-and-external-displays-are-both-supported)

**Input**

10. [The trackpad is passed through raw](#the-trackpad-is-passed-through-raw)
11. [The host draws the guest's cursor](#the-host-draws-the-guests-cursor)
12. [Media keys go to the guest](#media-keys-go-to-the-guest)

**Integration**

13. [The clipboard is synchronised on switching](#the-clipboard-is-synchronised-on-switching)
14. [Suspend goes through logind](#suspend-goes-through-logind)
15. [Idle timing belongs to the Mac](#idle-timing-belongs-to-the-mac)

**Project**

16. [One Cargo workspace for host and guest](#one-cargo-workspace-for-host-and-guest)
17. [The harness uses public tools only](#the-harness-uses-public-tools-only)

---

## The guest is stock Arch Linux ARM, booted by EFI

**Context.** The guest could be a purpose-built image with a kernel
loaded by the VMM, or an ordinary distribution that manages itself.

**Decision.** A machine's disk is the official Arch Linux ARM tarball,
signature checked, with the kernel replaced and one settings package
added. It boots through libkrun's embedded EDK2 firmware and systemd-boot
from its own EFI system partition.

**Consequences.**

- The kernel belongs to the guest. pacman updates it and mkinitcpio
  rebuilds its initramfs. Nothing on the Mac has to match it.
- The firmware adds about 0.3 seconds. A login prompt is on screen about
  0.75 seconds after launch.
- Because Arch is a rolling release, an image only needs to boot. The
  first `pacman -Syu` brings it up to date.
- The image is built inside a VM, since macOS cannot write ext4.
- The bundle normally carries only the image builder. The first run then
  needs a network connection and a few minutes, in exchange for a bundle
  a quarter of the size and an installation that is current.

**Alternatives.** Direct kernel boot is faster by the firmware's 0.3
seconds but ties the guest's kernel to the app. It remains available for
kernel development.

## The platform exposes standard Linux interfaces only

**Context.** A desktop shell is installed on top of the guest. Adding
shell-specific integration would tie the platform to one shell.

**Decision.** The platform offers what any Linux laptop offers, and
nothing in it names a shell:

| Capability | Interface |
|---|---|
| Battery and mains power | `power_supply`, read by UPower |
| Lid | `SW_LID` |
| Touch ID | PAM, ahead of the password in `sudo` and `polkit-1` |
| Notifications | `org.freedesktop.Notifications` |
| The Mac's media player | MPRIS |
| Mac applications | Desktop entries |
| The notch's rectangle | A D-Bus property on `org.underlay.Host`, because Linux has no standard device for it |

**Consequences.** Any desktop runs unchanged. Benchmarks are taken on
Hyprland without a shell, so a shell's cost is not attributed to the
platform.

**Reconsider if** a shell needs something from the host that neither a
standard device nor a generic D-Bus property can carry.

## The VMM is built on libkrun 1.19

**Context.** libkrun's `main` branch is version 2.0. It has a new builder
API that its own README describes as unstable, no virtio-snd, no bundled
EDK2, and a display path that is only reachable through vhost-user, which
is Linux-only.

**Decision.** Underlay builds on the `stable-1.19.x` branch with a patch
series, described in [patches.md](patches.md). That branch has the
display, input, sound and EFI support the project needs, although each
required work: the display backend copied every frame through the CPU and
had no fence, `SET_SCANOUT_BLOB` was not handled, and sound had only a
PipeWire backend.

**Reconsider when** 2.0 is released, or when its display API gains a
handle type that a macOS backend can present without a copy.

## A guest agent handles what no device covers

**Context.** Two things the guest must be told have no standard device.

- *Shutdown.* The power key is the only signal available, and desktops
  intercept it to show a dialog or to suspend.
- *The clock.* The guest's counter stops while the Mac sleeps, so the
  guest wakes with a clock that is behind until NTP corrects it.

**Decision.** `underlay-agent`, a small daemon in the guest, connects to
the host over vsock. It powers the guest off regardless of inhibitors and
sets the clock when it connects and after each wake. It is also where the
rest of the host and guest integration lives.

**Alternatives.**

- *The QEMU guest agent* needs a virtio-serial port, which libkrun does
  not provide, and a far larger protocol.
- *No agent*, relying on NTP and the power key, leaves both problems in
  place.

**Consequences.** A guest without the agent still works. The power key is
pressed for shutdown, and integration features are unavailable.

**Reconsider if** a function of the agent gains a standard device.

## The desktop is installed at first run

**Context.** A plain Arch console is the correct base image but a poor
first experience. Sound needs a server, and a desktop's network settings
need NetworkManager.

**Decision.** The image contains no desktop. The first run asks which
desktop to install (KDE Plasma, Hyprland, GNOME or none), and the guest
installs it from Arch's repositories on its first boot, together with a
sound server, NetworkManager, fonts and a browser.

**Alternatives.** Including one desktop in the image would make the
choice for everyone and would age with the image. Including three would
triple its size.

**Consequences.**

- What is installed is current. The cost is a download of one to two
  gigabytes and a few minutes, once.
- Each desktop receives a starting configuration only where its defaults
  do not suit the machine. Hyprland receives a complete one, because it
  ships without a bar, a launcher or usable key bindings. Plasma and
  GNOME receive trackpad settings. The files are written once, never over
  an existing file, and are not touched by updates.
- Plasma and Hyprland start from the login shell on the first console,
  without a display manager. GNOME uses GDM, because GNOME Shell requires
  a session that logind classifies as graphical.
- `setup-desktop` is a convenience. Removing it changes nothing else in
  the platform.

---

## Vulkan through Venus and KosmicKrisp

**Context.** The guest needs Vulkan, OpenGL for compositors and most
clients, and dma-buf to share buffers between clients, the compositor and
the display. Both Vulkan drivers available on macOS, MoltenVK and
KosmicKrisp, can run Venus. Neither supports fd or dma-buf external
memory, DRM format modifiers or transform feedback. Both support
`VK_EXT_external_memory_host`.

**Decision.**

- *Renderer.* Upstream virglrenderer, with the render server in thread
  mode so that it stays in one process. It provides Vulkan 1.4 and
  already backs host-visible memory with shared memory imported as host
  memory, which the VMM can map into the guest.
- *dma-buf.* Emulated on top of that shared memory. The renderer
  advertises the fd, dma-buf, foreign-queue and modifier extensions to
  the guest, with `DRM_FORMAT_MOD_LINEAR` as the only modifier. Linear
  buffers are also what the host needs to display a guest buffer without
  conversion.
- *OpenGL.* Zink on Venus. Without transform feedback, Mesa limits Zink
  to GL 2.1 and GLES 2.0, which Hyprland cannot run on. The guest sets
  Mesa's version overrides to GL 4.6 and GLES 3.2.

**Alternatives.** The virglrenderer fork that libkrun 1.19 was written
against limits the guest to a Vulkan 1.3 device without
`VK_KHR_maintenance5`, which Zink requires.

**Consequences.**

- KosmicKrisp rejects colour attachments on linear images, because it
  implements input attachments with array views, which Metal does not
  allow on linear textures. It is patched to allow colour attachments and
  reject input attachments instead.
- Hyprland runs at 2560×1440, a GLES client renders at 120 frames per
  second, and the VMM uses about 2% of one core with the desktop idle.
- There is no software rendering fallback.

**Reconsider if** KosmicKrisp gains dma-buf or modifier support, if a
client needs input attachments on shared buffers, or if the version
override breaks an application that depends on transform feedback.

## Frames reach the app as IOSurfaces

**Context.** The app owns the windows and `underlayd` owns the VM, so
every frame crosses a process boundary. The guest's scanout buffer is
shared memory that only `underlayd` can see, and an IOSurface cannot be
created over existing memory with public API.

**Decision.** `underlayd` blits each frame into an IOSurface and sends it
to the app, which assigns it to a Core Animation layer. IOSurfaces travel
as Mach ports, so the app registers a Mach service and passes its name to
`underlayd`. Surfaces are sent once per display mode, and each frame is a
small message that names one of them.

**Alternatives.**

| Option | Outcome |
|---|---|
| `underlayd` draws into a `CAMetalLayer` hosted by the app through `CALayerHost` | Rejected: private API |
| The guest renders directly into IOSurface memory | Deferred: requires virglrenderer to allocate scanout blobs from IOSurfaces |
| Copy rows on the CPU into a `CGImage` | Rejected: 111% of one core at 120 frames per second |
| GPU blit into an IOSurface | Chosen: 43 to 56% of one core, nearly all of it the guest's own rendering. The present holds the GPU worker for about 0.7 ms at 3024×1964. |

**Refinements.**

- *Damage.* Each frame carries the region that changed. `underlayd`
  copies only that region, so a blinking cursor costs a few pixels. A
  kernel patch keeps the damage intact across page flips.
- *Tiles.* WindowServer recomposites a layer whenever its contents
  change. With one full-screen layer, a 40-pixel animation cost 0.8 ms of
  GPU time per frame. The app therefore displays each scanout as
  256-pixel tiles and updates only the tiles a frame changed, which
  reduces the same animation to 0.14 ms per frame.
- *Direct scanout.* The kernel offers ARGB and ABGR formats on the
  primary plane, so a compositor can place a full-screen client's buffer
  on it directly. `underlayd` converts channel order with a compute
  kernel. Full-screen Chromium running the WebGL Aquarium at 120 frames
  per second then uses 46 to 49% of the GPU instead of 52 to 54%.
- *Shader cache.* Metal compiles each shader the first time it is used,
  which stalls a frame for 10 to 50 ms. KosmicKrisp logs every shader it
  compiles, and `underlayd` compiles the whole log on background threads
  at start: 206 shaders in 36 ms when they are already cached. A shader
  that has never been seen still stalls once.

**Reconsider** the zero-copy path if the blit becomes visible in the
`frames` suite.

## Frame pacing is driven by the Mac's display

**Context.** A compositor draws when its page flip completes. The
virtio-gpu driver completes flips on its own vblank timer, which runs at
the guest's notion of 120 Hz. Its phase drifts against the Mac's vsync by
a full period roughly every five minutes. Depending on the phase at boot,
between 97 and 120 of every 120 frames were displayed. The rest were
replaced before any vsync showed them.

**Decision.** The Mac's display paces the guest.

1. The guest kernel fences every flush of its primary plane and completes
   the page flip when the host signals the fence.
2. libkrun holds the fence until the display backend reports that the
   frame is on screen.
3. `underlayd` releases the fence on the display's vsync timeline, which
   the app reports from a display link.

The guest is never more than one frame ahead of the display, so two
frames cannot fall into one refresh.

**Tuning.** Releasing the guest exactly at the vsync left it too little
time. Its round trip takes about 5 ms, and it missed up to 71 vsyncs in
30 seconds. Releasing 2 ms before the vsync that shows the current frame
produced 119.9 frames per second with no missed vsyncs. Leads of 3 and
4 ms were no better.

**Consequences.** A frame that the app never reports is released after
50 ms, so a hidden window slows the guest to 20 frames per second and
does not stop it. A guest without the kernel parameter, or
`underlayd --pace guest`, uses the guest's timer as before.

**Reconsider if** the latency suite shows that the extra hop costs more
than it gains.

## Built-in and external displays are both supported

**Context.** A MacBook is used with its lid closed and an external
monitor about as often as with the lid open. Supporting only the built-in
panel would postpone the everyday desk setup. Supporting only an external
monitor would postpone the notch and ProMotion.

**Decision.** Both are supported by the same display path. The host
window follows the active screen, the guest receives a display hot-plug
event when it changes, and each display is paced at its own refresh rate.
With the lid closed, the guest's lid switch reports closed and logind is
configured to ignore it while docked.

---

## The trackpad is passed through raw

**Context.** The trackpad can be forwarded as the mouse events macOS
derives from it, or as the touches themselves.

**Decision.** The app converts the trackpad's touches into a multitouch
touchpad of the same physical size, and its Force Touch click into the
touchpad's single button. The guest's libinput does the rest.

**Consequences.**

- Tapping, scrolling, gestures and acceleration behave as on any Linux
  laptop and follow the guest's settings.
- Delivery from the app to the guest's evdev device takes under a
  millisecond.
- The pointer lives in the guest, so the Mac's cursor is detached from
  the mouse and hidden while the app is in front.

**Reconsider if** macOS's own trackpad gestures interfere. An application
cannot take them from the window server.

## The host draws the guest's cursor

**Context.** A compositor that draws the pointer into its own frames puts
the whole frame pipeline between the mouse and the screen, and renders a
frame for every motion.

**Decision.** The guest uses virtio-gpu's cursor plane. `underlayd`
forwards the cursor image and position to the app, which draws it in a
separate layer.

**Consequences.**

- Pointer motion is one Core Animation commit after the guest's input
  handling, and the guest redraws nothing.
- Compositors that do not set the hotspot capability are never offered a
  virtio cursor plane by DRM. A kernel patch offers it to them.
- A compositor that draws its own cursor still works.

## Media keys go to the guest

**Decision.** While the app is in front, the volume, mute and playback
keys are sent to the guest as the XF86 keys of a Linux laptop, and the
function row's Mission Control, Spotlight, Launchpad, Dictation and Do
Not Disturb keys are sent as their Linux counterparts. The guest's
desktop binds them as it sees fit.

Brightness and keyboard backlight keys stay with macOS. The guest has no
backlight device, and the Mac's display and keyboard are the ones that
change.

**Consequences.** Guest sound plays through the Mac's default output, so
the guest's volume is a level beneath the Mac's. This matches how
software volume sits beneath hardware volume on any Linux laptop.

**Reconsider if** a guest backlight device that forwards to the Mac is
added.

---

## The clipboard is synchronised on switching

**Context.** A shared clipboard can be synchronised continuously or at
defined moments.

**Decision.** The Mac's pasteboard is sent to the guest when the app
comes to the front, and the guest's most recent copy is placed on the
pasteboard when the app goes to the back. Nothing is transferred while
the user stays on one side.

**Consequences.**

- The guest does not see passwords copied on the Mac while it runs in the
  background.
- Each copy has one representation: PNG if it contains an image, UTF-8
  text otherwise. Rich text arrives as plain text.
- In the guest, a helper runs as the user of each Wayland session and
  uses the data-control protocol, as clipboard managers do. GNOME does
  not implement that protocol, so it has no shared clipboard.

## Suspend goes through logind

**Context.** The guest cannot suspend for real, because that resets its
virtio devices permanently. With suspend disabled, closing the lid does
not lock the session, and `systemctl suspend`, a desktop's suspend button
and an idle daemon's timeout all fail.

**Decision.** Suspend runs through logind, which is what lockers and idle
daemons listen to. Only the final step, which would write
`/sys/power/state`, is replaced: `systemd-suspend.service` runs
`underlay-agent suspend`, which tells the host that the guest is
suspended and returns when the host reports the wake.

- A suspend that starts in the guest makes the app put the Mac to sleep.
- A sleep that starts on the Mac is held for up to eight seconds while
  the agent asks logind to suspend.

**Alternatives.** Leaving suspend disabled, or locking from the agent
with `loginctl lock-sessions` when the Mac sleeps. The latter only
reaches lockers that listen for that signal and does nothing for a
suspend started in the guest.

**Consequences.** The guest can put the Mac to sleep, at most twice a
minute. A setting disables this.

**Reconsider if** the VMM learns to restore virtio devices after a real
suspend.

## Idle timing belongs to the Mac

**Context.** A desktop measures idleness by the input it receives, and
the guest receives none while the user works in macOS. Plasma's defaults
would lock the session after five minutes and suspend after fifteen, and
a suspend in the guest puts the Mac to sleep.

**Decision.**

1. A suspend that the guest starts on its own puts the Mac to sleep only
   while the guest has the screen and the keyboard. Otherwise the suspend
   is ended immediately.
2. The starting configurations of Plasma and GNOME disable their idle
   timers. Screen dimming, locking and sleep are left to the Mac.
3. While the guest is in front and has drawn at least twenty frames per
   second for half a minute, the app keeps the Mac's display awake. This
   covers video playback in the guest, which is not input to the Mac.

**Consequences.** An animation that never ends keeps the display on, as a
video would. That is the cost of not inspecting each desktop's idle
inhibitors. Users who want the guest's own timers can enable them in the
desktop's settings. The first rule prevents them from affecting a Mac
that is in use.

---

## One Cargo workspace for host and guest

**Context.** The three components are built with different toolchains
for different systems. The tree could be divided by component or by
toolchain.

**Decision.** All Rust code lives in `crates/` under one workspace,
whichever side it runs on. One `Cargo.lock` pins the versions that the
host and the guest must agree on, and lints are shared. Code built with
other toolchains has a top-level directory each: `host/` for Swift,
`guest/` for packaging and `dist/` for distribution.

**Reconsider if** the guest crates' Linux-only dependencies make the
workspace awkward to check on the Mac.

## The harness uses public tools only

**Context.** The benchmarking harness needs per-process CPU use, idle
wakeups and package power.

**Decision.** Per-process figures come from `top -l -d`, which needs no
privileges. Package power and kernel wakeup counts come from
`powermetrics`, which needs root. A run without `powermetrics` is kept
and marked unofficial.

**Alternatives.** Reading `proc_pid_rusage` and IOReport directly would
remove the dependency on `top`, but still requires root for power and
ties the harness to private API that changes between macOS releases.

**Reconsider if** running `top` becomes visible in the baseline. It
currently costs about 1% of one core.
