# Decisions

One entry per choice that had a real alternative: the context, the
options, the numbers where there are any, the choice, and what would make
it worth revisiting. Newest last.

## 1. One Rust workspace; other toolchains get a directory each

*2026-12-09*

The three parts build with different toolchains for different systems.
The tree could be split by component (`host/`, `vmm/`, `guest/`,
`bench/`) or by toolchain.

Rust goes in `crates/` whatever side it runs on (the VMM, the bench, the
guest agent and probe, and a shared protocol crate), under one workspace
with shared dependency versions and lints, so one `Cargo.lock` pins what
the host and guest agree on. Code built by other toolchains keeps a
directory of its own: `host/` (Swift), `guest/` (a kernel module, a
libfprint driver in C, the image definition), `dist/` (packaging).
Benchmark results are not committed.

Revisit if the guest crates' Linux-only dependencies make the workspace
awkward to check on the Mac.

## 2. The harness reads `top` and `powermetrics`, not private frameworks

*2026-12-09*

Per-process CPU and idle wakeups come from `top -l -d` (deltas once a
second, no root). Package power and the kernel's own wakeup counts come
from `powermetrics`, which needs root. The alternative, reading
`proc_pid_rusage` and IOReport directly, would let one process do it all
without root for CPU but still not for power, and ties the harness to
private API that changes between macOS builds.

A run without powermetrics is kept and marked unofficial. Revisit if
spawning `top` with every process listed costs enough to show in the
baseline (it is about 1% of one core in the smoke runs).

## 3. The platform stops at standard Linux interfaces; the shell is not in scope

*2026-12-09*

A desktop shell is something installed on top of the guest. Building
shell-specific overrides here would tie the platform to one shell and
make its targets depend on that shell's cost.

So the platform's contract is what any Linux laptop offers, and nothing
here names a shell:

- battery and mains through `power_supply` (UPower reads it), the panel
  through `/sys/class/backlight`, the keyboard light through `leds`, the
  lid through `SW_LID`, ambient light through IIO;
- Touch ID through fprintd, so every PAM service has it: `sudo`,
  `polkit-1`, and any locker (swaylock is the reference);
- what Linux has no standard device for, the notch rect and the host's
  Wi-Fi and Bluetooth, from `underlay-agent` over a D-Bus service,
  `org.underlay.Host`, documented for whichever shell wants it.

The targets change with it. `idle`, `frames` and `gpu` are measured on
Hyprland with no shell, plus `underlay-probe` for a known static or
animated surface. A shell's cost is measured on top as a separate number,
reported but not gating. The Touch ID reference locker is swaylock.

Revisit if a shell needs something from the host that a generic D-Bus
property or a standard device cannot carry.

## 4. Build on libkrun `stable-1.19.x`, in a fork

*2026-12-09*

libkrun `main` is 2.0: a new builder API, unstable by its own README, with
no virtio-snd, no bundled EDK2, and its dmabuf display path only reachable
through vhost-user, which is Linux-only. `stable-1.19.x` has the display,
input, sound and EFI pieces this project needs, though each needs work:
the display backend copies every frame through the CPU and has no fence,
`SET_SCANOUT_BLOB` is not handled, and sound has only a PipeWire backend.

The fork tracks `stable-1.19.x` with a short patch queue (PATCHES.md).
Fixes are offered to the stable branch and, where 2.0 has the same code,
to `main`.

Revisit when 2.0 is released, or when its display API gains a handle
type a macOS backend can present without a copy.

## 5. The built-in panel and an external display are both targets from M1

*2026-12-09*

The Mac is used in clamshell mode with an external monitor as often as
with the lid open. Starting with the 120 Hz built-in panel alone would
leave the everyday setup for later; starting with the monitor alone
would leave the notch and ProMotion for later.

Both are in scope for the first display path: the host window follows
whichever screen is active, the guest sees a display hot-plug when it
changes, `frames` and `latency` are measured on each at its own refresh
rate, and with the lid closed the guest's lid switch reads closed while
logind is told to ignore it when docked.

Revisit if hot-plug in the virtio-gpu path costs enough to hold back M1;
then the external monitor goes first.


## 6. GPU: Venus on KosmicKrisp through upstream virglrenderer, GL through Zink, LINEAR dma-bufs

*2026-12-09*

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
a GLES client draws at 120 frames a second through the current CPU-copy
display path, and the VMM sits at about 2% of one core with the desktop
idle (`top`, unofficial).

Revisit if KosmicKrisp gains real dma-buf or modifier support, if a
client needs input attachments on shared buffers, or if the version
override breaks an application that relies on transform feedback.
