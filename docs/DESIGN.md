# Design

The choices that shaped Underlay where there was a real alternative: the
options, the figures where there are any, what was chosen, and what would
make it worth choosing again.

## One Rust workspace; other toolchains get a directory each

The three parts build with different toolchains for different systems.
The tree could be split by component (`host/`, `vmm/`, `guest/`,
`bench/`) or by toolchain.

Rust goes in `crates/` whatever side it runs on (the VMM, the bench, the
command for the Mac's terminal, the guest agent, and a shared protocol
crate), under one workspace
with shared dependency versions and lints, so one `Cargo.lock` pins what
the host and guest agree on. Code built by other toolchains keeps a
directory of its own: `host/` (Swift), `guest/` (the kernel's recipe, the
guest's packages, the image builder), `dist/` (packaging).
Benchmark results are not committed.

Revisit if the guest crates' Linux-only dependencies make the workspace
awkward to check on the Mac.

## The harness reads `top` and `powermetrics`, not private frameworks

Per-process CPU and idle wakeups come from `top -l -d` (deltas once a
second, no root). Package power and the kernel's own wakeup counts come
from `powermetrics`, which needs root. The alternative, reading
`proc_pid_rusage` and IOReport directly, would let one process do it all
without root for CPU but still not for power, and ties the harness to
private API that changes between macOS builds.

A run without powermetrics is kept and marked unofficial. Revisit if
spawning `top` with every process listed costs enough to show in the
baseline (it is about 1% of one core in the smoke runs).

## The platform stops at standard Linux interfaces; the shell is not in scope

A desktop shell is something installed on top of the guest. Building
shell-specific overrides here would tie the platform to one shell and
make its targets depend on that shell's cost.

So the platform's contract is what any Linux laptop offers, and nothing
here names a shell:

- battery and mains through `power_supply` (UPower reads it), the panel
  through `/sys/class/backlight`, the keyboard light through `leds`, the
  lid through `SW_LID`, ambient light through IIO;
- Touch ID through PAM, ahead of the password in `sudo` and `polkit-1`;
- notifications and the Mac's player through the session bus's own
  interfaces (`org.freedesktop.Notifications`, MPRIS), the Mac's
  applications as desktop entries;
- what Linux has no standard device for, the notch's rectangle, from
  `underlay-agent` over a D-Bus service, `org.underlay.Host`, for
  whichever shell wants it.

The bench measures on Hyprland with no shell; a shell's cost is its own.

Revisit if a shell needs something from the host that a generic D-Bus
property or a standard device cannot carry.

## Build on libkrun `stable-1.19.x`, in a fork

libkrun `main` is 2.0: a new builder API, unstable by its own README, with
no virtio-snd, no bundled EDK2, and its dmabuf display path only reachable
through vhost-user, which is Linux-only. `stable-1.19.x` has the display,
input, sound and EFI pieces this project needs, though each needs work:
the display backend copies every frame through the CPU and has no fence,
`SET_SCANOUT_BLOB` is not handled, and sound has only a PipeWire backend.

The fork is `stable-1.19.x` with a patch queue (PATCHES.md).

Revisit when 2.0 is released, or when its display API gains a handle
type a macOS backend can present without a copy.

## The built-in panel and an external display are both targets

The Mac is used in clamshell mode with an external monitor as often as
with the lid open. Starting with the 120 Hz built-in panel alone would
leave the everyday setup for later; starting with the monitor alone
would leave the notch and ProMotion for later.

Both are in scope for the first display path: the host window follows
whichever screen is active, the guest sees a display hot-plug when it
changes, `frames` and `latency` are measured on each at its own refresh
rate, and with the lid closed the guest's lid switch reads closed while
logind is told to ignore it when docked.

## GPU: Venus on KosmicKrisp through upstream virglrenderer, GL through Zink, LINEAR dma-bufs

The guest needs Vulkan, GL for the compositor and most clients, and
dma-buf to share buffers between clients, the compositor and the display.
On the host, both Vulkan drivers (MoltenVK 1.4.2 and KosmicKrisp from
Mesa 26.3.1) run Venus, and neither has fd or dma-buf external memory,
DRM format modifiers or transform feedback. Both have
`VK_EXT_external_memory_host`.

The renderer could be slp's virglrenderer fork, which libkrun 1.19 was
written against, or upstream `main`. The fork caps the guest at a Vulkan
1.3 device without `VK_KHR_maintenance5`, which Zink requires. Upstream
gives Vulkan 1.4 and already backs host-visible memory with shm imported
as host memory, which is the memory the VMM can map into the guest and,
later, wrap as a Metal buffer. Upstream it is, with the render server in
thread mode so it stays one process.

dma-buf is emulated on top of that shm: the renderer advertises the fd,
dma-buf, foreign-queue and modifier extensions to the guest and keeps
them from the host driver, with `DRM_FORMAT_MOD_LINEAR` as the only
modifier. Linear is also what the host needs to show a guest buffer
without a copy. KosmicKrisp refuses color attachments on linear images
because it implements input attachments with array views, which Metal
does not allow on linear textures; it is patched to allow color
attachments and refuse input attachments instead, and the renderer drops
input attachment usage from modifier images.

GL is Zink on Venus. Without transform feedback Mesa caps it at GL 2.1
and GLES 2.0, which Hyprland cannot run on; the guest sets Mesa's version
overrides (GL 4.6, GLES 3.2) until KosmicKrisp has transform feedback.
Software rendering is not a fallback anywhere.

With this, Hyprland 0.57 runs at 2560×1440 on Zink/Venus/KosmicKrisp,
a GLES client draws at 120 frames a second, and the VMM sits at about 2%
of one core with the desktop idle (`top`).

Revisit if KosmicKrisp gains real dma-buf or modifier support, if a
client needs input attachments on shared buffers, or if the version
override breaks an application that relies on transform feedback.

## Frames reach the app as IOSurfaces over Mach; the guest's buffer is blitted once

The app owns the windows and `underlayd` owns the VM, so every frame
crosses a process boundary. The guest's scanout buffer is shm that
virglrenderer created and libkrun mapped; nothing outside `underlayd` can
see it, and an IOSurface cannot be made over existing memory with public
API.

Options were: `underlayd` draws into a `CAMetalLayer` that the app hosts
with `CALayerHost` (private API); `underlayd` blits each frame into an
IOSurface the app shows; or the guest renders straight into IOSurface
memory, which needs virglrenderer to allocate scanout-capable blobs from
IOSurfaces. The second is public API throughout and costs one GPU blit:
at 3024×1964 the whole present, blit and wait, holds the GPU worker
about 0.7 ms. The app sets the IOSurface as a layer's contents, which
WindowServer composites with no further copy, so the app does no
rendering and no work per frame beyond the assignment.

IOSurfaces travel as Mach ports, which a Unix socket cannot carry. The
app checks in a Mach service (`bootstrap_check_in` on a per-process name)
and passes its name to `underlayd`; surfaces are sent once per scanout
mode, frames as small messages naming one of them. Control stays on the
Unix socket. `underlayd` reuses a surface only when it is not the last one
sent and `IOSurfaceIsInUse` reports nobody showing it, so neither side
locks.

A CPU path, a row copy in libkrun and another into a `CGImage`, costs
`underlayd` 111% of one core at 120 fps; this one 43–56%, nearly all of
it the guest's own rendering.

Each frame carries what changed since the last one: the guest's damage,
which survives a page flip with kernel patch 0104. `underlayd` copies only
that, plus whatever the surface it draws into missed since it last held a
frame, so a blinking cursor costs a few pixels. WindowServer recomposites
a layer whenever its contents change, which for one full-screen layer
meant the whole panel every frame: 0.8 ms of GPU per frame at 120 fps for
a 40-pixel animation that costs Safari nothing measurable. The app
therefore shows a scanout as 256-pixel tiles and gives new contents only
to the tiles a frame changed. The rest stay on an older surface, the
anchor, which `underlayd` does not draw into while it is shown. The ring
has four surfaces for that: the newest, the anchor, one WindowServer has
not let go of yet (it releases a surface a commit stopped showing only at
the next commit), and one to draw into. The small animation now costs
WindowServer 0.14 ms a frame; a frame that changes nearly everything costs
what the single layer did.

A compositor can also put a full-screen client's own buffer on the plane
instead of drawing it into its own each frame. Clients draw in ARGB or,
from Vulkan and GLES, ABGR, so kernel patch 0105 offers those formats, and
`underlayd` copies an RGBA-ordered scanout with a compute kernel, since a
blit cannot reorder channels; it costs what the blit does. Full-screen
Chromium showing the WebGL aquarium (500 fish, 120 fps) then takes 46–49%
of the GPU instead of 52–54%. Hyprland 0.57 does not do it yet: it compares
a client's opaque region, in surface coordinates, with the buffer's size in
pixels, so at scale 2 no client whose buffer has alpha counts as opaque.
The figures are with that comparison fixed.

A shader the Mac has not compiled before stalls the frame that needs it:
Metal compiles the MSL that KosmicKrisp generates from the guest's SPIR-V
the first time it meets it, 10–50 ms for a Chromium page's shaders (118 ms
before Mesa patch 0004). Metal keeps the result in a cache later processes
find. KosmicKrisp logs every source it compiles (patch 0005) into a
directory the app owns, and `underlayd` compiles the whole log at start on
background threads, before the guest's desktop is up: 206 shaders in 36 ms
when cached, and after a macOS update empties the cache, the cost moves to
that start instead of to frames. The bundle can carry a starter log (`-s`)
gathered with the same Mesa, for a new install. Touring five sites with an
animation running beside them: 416 cold compiles and frequent stalls on
the first pass, one 29 ms stall (two new shaders) on the third. A shader
nothing has met yet still stalls once.

Revisit for the zero-copy path (scanout blobs allocated as IOSurfaces) if
the blit shows up in the `frames` suite, and for pacing: the guest's flip
is still completed when the blit is, not when the frame is on the panel.

## The Mac's display paces the guest

The guest's compositor draws when its page flip completes, and the
virtio-gpu driver completes flips on a vblank timer of its own. That timer
runs at the guest's idea of 120 Hz, so its phase against the Mac's vsync
wanders (a full period in about five minutes). Measured with the `frames`
suite, a boot whose phase sat near the latch point showed 97 of 120 frames
a second, the rest replaced before any vsync showed them; a lucky boot
showed nearly all. Nothing about it is under the host's control.

The guest kernel (with `virtio_gpu.host_vblank=1`, patch 0101) fences
every flush of its screen and completes the flip when the host signals the
fence; libkrun (patch 0006) holds that fence while the display backend
says the frame is not on the screen yet; `underlayd` lets it go on the
screen's vsync timeline, which the app reports from a display link on each
screen. The guest is never more than one frame ahead of the Mac's display,
so two frames cannot land in one refresh.

Releasing at the vsync itself left the guest too little of the period: its
round trip (interrupt, flip event, compositing through Venus, the blit)
takes about 5 ms, and it missed up to 71 vsyncs in 30 s. Releasing 2 ms
before the vsync that shows the current frame gave 119.9 fps with no
missed vsyncs in each run; 3 and 4 ms were no better. Both are tunable
(`UNDERLAY_PACE_EARLY_US`, `UNDERLAY_PACE_LEAD_US`).

A frame the app never reports is let go after 50 ms, so a hidden window
slows the guest to 20 frames a second rather than stopping it. A guest
without the parameter, or `underlayd --pace guest`, keeps the old timer.

Revisit if the latency suite shows the extra hop costs more than it gains,
or when the guest's round trip shortens enough that releasing at the vsync
works.

## The guest is stock Arch Linux ARM, booted by EFI

A machine's disk is stock Arch Linux ARM: the official tarball, signature
checked, with the stock kernel replaced by ours and one settings package.
Nothing about the desktop is chosen here. It is made inside a VM with the
same VMM, because macOS has no ext4 or chroot.

The app can carry a finished image or the builder alone. With the
builder, which is the usual bundle, the first run downloads the tarball
and makes the disk: a network and a few minutes once, for a bundle a
quarter the size and an install that is current. With an image the first
run needs no network, and since Arch rolls, one `pacman -Syu` makes
whatever it holds current.

It boots through libkrun's embedded EDK2 and systemd-boot from its own
ESP, not by `underlayd` loading a kernel from the Mac. The kernel then
belongs to the guest: pacman updates it, mkinitcpio rebuilds its
initramfs, and nothing on the Mac has to match it. The cost is the
firmware, about 0.3 s: the screen shows a login prompt about 0.75 s after
launch (`boot` suite), the guest booting without an initramfs. Direct
kernel boot stays available for kernel work.

The disk is a sparse file with GPT, so it takes the space it uses and can
be made larger at any time; the guest grows its root partition and
filesystem at the next boot.

Our packages come with the app, as a pacman repository the guest reads
from a read-only share, so a newer app updates them with `pacman -Syu`.

## The guest's cursor is drawn by the host

A guest compositor that draws the pointer into its frames puts the whole
frame pipeline between the mouse and what is seen: the motion goes to the
guest, a frame is drawn, flushed and paced to the next vsync. It also
draws a frame for every motion. With virtio-gpu's cursor plane the guest
only says what the cursor looks like; `underlayd` sends that image to the
app, which draws it in a layer of its own where the guest puts it, and
the guest redraws nothing when the pointer moves. A compositor that draws
its own cursor still works.

## A guest agent for what no device carries

Two things the guest has to be told have no standard device. Shutting
down: the power key is the only signal, and a desktop that takes it over
(GNOME and KDE ask the user, or suspend) turns the app's quit into a
dialog nobody answers before the app stops the VM anyway. The clock: the
guest's counter is the Mac's, which stops while the Mac sleeps, so the
guest wakes behind by however long it slept, until NTP catches up.

`underlay-agent`, a small daemon in the guest (its own package, a
dependency of `underlay-guest`), connects to the host over vsock and
does what `underlayd` asks: power off past any inhibitor, and set the
clock to the Mac's, which `underlayd` sends when the agent connects and
when the app reports that the Mac woke. libkrun gives the guest a vsock
device without TSI for it, connected to a Unix socket `underlayd`
listens on. With no agent connected (a guest that does not run it), the
power key is pressed as before.

The alternatives were a QEMU guest agent, which needs a virtio-serial
port libkrun does not have and a protocol much larger than this, and
nothing: NTP for the clock and the power key for shutdown, which leaves
both problems in place. The agent is also where the D-Bus service
lives, and everything else the Mac and Linux say to each other.

Revisit if something the agent does gets a standard device.

## The guest owns the pointer

The Mac's trackpad goes to the guest raw: the app turns its touches
(`NSTouch`, indirect) into a type B multitouch touchpad the size of the
trackpad, and its Force Touch click into the touchpad's one button, and
the guest's libinput does the rest. Tapping, scrolling, gestures and
acceleration then behave as on any Linux laptop and follow the guest's
settings, rather than macOS's interpretation of the trackpad translated
into mouse events. Other mice are a relative mouse.

The pointer then lives in the guest, so the Mac's cursor cannot be the
truth any more. While the app is in front, the Mac's cursor is detached
from the mouse (`CGAssociateMouseAndMouseCursorPosition`) and hidden, and
the app draws the guest's cursor plane where the guest moves it: virtio's
MOVE_CURSOR, forwarded by `underlayd`. That is one Core Animation commit
after the guest's input handling, not a whole frame of the guest's
compositor, and the guest redraws nothing when the pointer moves. When
the app goes to the back, macOS gets the pointer back where the guest's
cursor was.

Compositors that do not set the hotspot capability never see a virtio
cursor plane (DRM hides it from them) and draw the cursor into their
frames; kernel patch 0102 offers them the plane. Delivery from the app to
the guest's evdev takes under a millisecond, measured.

Revisit if macOS's own gestures get in the way: they cannot be taken from
the window server by an app.

## Media keys go to the guest; brightness stays with macOS

While the app is in front, the volume, mute and playback keys go to the
guest as the XF86 keys a Linux laptop's keyboard sends, and the function
row's Mission Control, Spotlight, Launchpad, Dictation and Do Not Disturb
keys go as their Linux counterparts, so the guest's desktop binds them as
it likes. macOS sends the media keys as system-defined events, not key
events; the event tap that already takes system shortcuts takes those
too.

Guest sound plays through the Mac's default output, so the guest's volume
is a level under the Mac's. That is how every Linux laptop's software
volume sits under its hardware, and it keeps the guest's own volume
display honest. The Mac's volume is still a keypress away with the app in
the back.

Brightness and the keyboard backlight stay with macOS: the guest has no
backlight to drive, and the Mac's display and keyboard are the ones that
change. Revisit if a guest backlight device is added that forwards to the
Mac's.

## The clipboard crosses when the user does

The Mac's pasteboard and the guest's Wayland selection are one clipboard,
synced at the moment the user crosses between them: the Mac's copy goes to
the guest when the app comes to the front, and the guest's newest copy goes
on the pasteboard when the app goes to the back. Nothing crosses while the
user stays on one side, so the guest does not see every password copied on
the Mac while it runs in the background, and a copy that never leaves its
side never crosses. One representation per copy, a PNG if there is a
picture and UTF-8 text otherwise, which covers nearly every copy between
two desktops; rich text arrives as plain text.

In the guest the clipboard belongs to the Wayland session, not to anything
running as root. The agent starts a helper as the user of every compositor
socket it finds in `/run/user`, and the helper uses the data-control
protocol, ext's or wlroots', as clipboard managers do. That works with any
compositor that has it (Hyprland, sway, niri, KDE) and needs no setup;
GNOME, which has neither, gets no clipboard. Copies cross in chunks under
the protocol's frame size, up to 32 MiB.

Each direction has a switch in the settings; `defaults write <bundle id>
clipboard -bool NO` turns both off.

## Suspend is logind's; the sleep is the Mac's

The guest cannot sleep: a real suspend resets its virtio devices for
good. With sleep simply off in the guest, the Mac's own sleep stops it,
and two things a laptop does are left undone: closing the lid does not
lock the session, because no locker hears of a suspend, and
`systemctl suspend`, a desktop's suspend button and an idle daemon's
timeout all fail.

So both go through logind, which is what lockers and idle daemons listen
to, and only the step that would write `/sys/power/state` is replaced:
`systemd-suspend.service` runs `underlay-agent suspend`, which has the
agent tell the host that the guest is suspended and returns when the host
reports the wake. A suspend that starts in the guest makes the app put
the Mac to sleep. A sleep that starts on the Mac (the lid, the menu, the
idle timer) is held while the agent asks logind to suspend, and let go
when the same message arrives, or after eight seconds without it. The
guest's clocks stop with its vCPUs, so the suspend looks to it as long as
any other.

The alternatives were to leave sleep off, and to lock from the agent with
`loginctl lock-sessions` when the Mac sleeps, which locks only lockers
that listen for that signal and gives the guest's own suspend nothing.

The guest can put the Mac to sleep with this, at most twice a minute; a
setting turns it off. Revisit if the VMM learns to bring virtio devices
back from a real suspend.

## The first run offers a desktop; the image has none

A bare Arch console is the right image and the wrong first minute: sound
needs a server, a desktop's network settings need NetworkManager, and a
desktop installed by hand finds neither. The first run asks which
desktop to set up, KDE Plasma, Hyprland, GNOME or none, and the guest
installs it on its first boot from Arch's repositories, with a sound
server, NetworkManager, fonts and a browser whichever it is.

The image stays bare. Baking one desktop in would choose for
everyone and age with the image; baking three in would triple it. What is
installed at first boot is current, and costs a gigabyte or two of
download and a few minutes once.

Each desktop gets a starting configuration only where its own defaults
do not fit this machine or leave nothing to start from: all of Hyprland's
(it ships no bar, launcher or terminal binding worth keeping), and the
trackpad's behaviour for the other two. The files are written once into
the account's home, never over one that is there, and are not touched by
an update: they are the user's from the first login.

This narrows the platform's contract without undoing it. The platform still offers
only what any Linux laptop does and no part of it depends on a shell;
`setup-desktop` is a convenience that names three of them, and removing
it changes nothing else. Plasma and Hyprland start from the login shell
on the first console, with no display manager: the account is already
logged in there, and one less service stands between the boot and the
desktop. GNOME gets GDM, because its shell will not start in a session
that logind does not count as graphical.

## Idle is the Mac's to time

A desktop times idleness by the input it sees, and the guest sees none
while its user works in macOS. Plasma's defaults then lock the session
after five minutes and suspend after fifteen, and a suspend in the guest
puts the Mac to sleep: the Mac would go to sleep under the hands of
someone using it, for having left Linux in the background.

Two rules. A suspend the guest starts by itself sleeps the Mac only
while the guest has the screen and the keyboard; otherwise the Mac is in
use, the suspend is ended at once, and the guest carries on. And the
starting configurations of Plasma and GNOME turn their own
idle timers off: no dimming, no turning the screen off, no lock and no
suspend after a while without input. The screen and the sleep are the
Mac's, and so is the time after which they go; its lock is the machine's
lock. What stays is what a laptop does when the lid closes: the Mac
sleeps, the guest goes through logind's suspend, and its locker locks.

The other way round, a film in the guest is no input to the Mac, and
what holds a Linux desktop's idle timer back (a player, a browser) never
reaches the Mac's. The app goes by the picture: while the guest is in
front and has drawn twenty frames a second or more for half a minute,
the Mac's screen is kept on, and given back to the Mac's timer ten
seconds after the guest comes to rest. An animation that never ends
keeps the screen on like a film would; that is the cost of not reaching
into each desktop for its inhibitors.

Whoever wants the guest's own timers back sets them in the desktop's
settings; the first rule keeps them from reaching the Mac when it is
in use.

The Mac's scrolling direction, followed in Hyprland and sway through
their sockets, is followed in KWin and GNOME as well: the agent runs
itself as the session's user to reach the session bus, where KWin has a
property per input device and GNOME its settings.
