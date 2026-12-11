<p align="center">
  <img src="site/media/icon.png" width="128" alt="">
</p>

<h1 align="center">Underlay</h1>

<p align="center">
  Arch Linux on an Apple silicon Mac, full screen, as a single Mac app.
</p>

Underlay runs stock Arch Linux ARM in a virtual machine and gives it the
whole display, the keyboard and the trackpad. Linux renders on the Mac's
GPU at the panel's refresh rate. macOS keeps running underneath and
provides the drivers, the GPU and power management, and it is one
keystroke away.

There is nothing to install besides the app. On first launch Underlay
asks for a Linux account and a desktop, downloads Arch Linux ARM from its
mirrors, builds the disk and boots it.

## Features

| Area | What Underlay provides |
|---|---|
| Display | A Wayland desktop at the panel's native resolution and 120 Hz, paced by the Mac's vsync. External displays are supported. |
| Graphics | Vulkan 1.4 on the Mac's GPU through Venus and KosmicKrisp, and OpenGL 4.6 through Zink. |
| Input | Every key reaches Linux, including system shortcuts and media keys. The trackpad is passed through as a multitouch touchpad, so scrolling, tapping and gestures are handled by libinput. |
| Boot | A login prompt in under a second. The guest boots by EFI and systemd-boot from its own disk. |
| Hardware | Sound, the microphone, the built-in camera, networking, the battery, the lid, sleep, the clock and the time zone. |
| Storage | A sparse disk image that grows on demand, with optional LUKS encryption unlocked by the Mac's keychain after Touch ID, or by a passphrase. |
| Shared folders | Selected Mac folders appear in Linux under `/mnt/mac`. |
| Clipboard | One clipboard for text and images, synchronised when switching between Linux and macOS. |
| Networking | A server that listens in Linux is reachable at `localhost` on the Mac. |
| Command line | `underlay CMD` runs a command in Linux from the Mac's terminal. `mac-open` in Linux opens a URL, a shared file or a Mac application. |
| Desktop integration | Mac applications in the Linux launcher, Linux notifications on the Mac, the Mac's media player exposed over MPRIS, and Touch ID for `sudo` and polkit. |
| Machines | Several independent Linux installations, one running at a time. The first run offers KDE Plasma, Hyprland, GNOME or a plain console. |

### Known limitations

- Video decoding is not hardware accelerated.
- Touch ID does not unlock Linux screen lockers.

## Requirements

- A Mac with Apple silicon
- macOS 26 or later
- A network connection for the first run, which downloads between 1 and 3 GB
  depending on the desktop chosen

## Installation

1. Download `Underlay.dmg` from the
   [latest release](https://github.com/seg6/underlay/releases/latest).
2. Drag Underlay to the Applications folder and open it.
3. macOS blocks the first launch. Allow it from Terminal:

   ```sh
   xattr -dr com.apple.quarantine /Applications/Underlay.app
   ```

   Or open System Settings, go to Privacy & Security and choose Open Anyway.
4. Follow the first-run window. Setup takes a few minutes, most of it
   downloading packages.

## Usage

Every key goes to Linux. Underlay reserves a small set of chords that use
Control-Option-Command:

| Shortcut | Action |
|---|---|
| ⌃⌥⌘H | Switch to macOS. Open Underlay again to return to Linux. |
| ⌃⌥⌘, | Open Underlay's settings |
| ⌃⌥⌘S | Suspend Linux and switch to macOS |
| ⌃⌥⌘R | Restart Linux |
| ⌃⌥⌘Q | Shut Linux down and quit |
| ⌃⌥⌘F | Show or hide the frame rate overlay |

Holding Control-Option-Command shows this list on screen.

To use the camera, turn on **Share the built-in camera with Linux** in
**Settings → Sharing**, grant macOS Camera access, and select **Underlay
Camera** in the Linux app.

If the Linux machine was created before camera support, start it with the
updated Underlay app, run `sudo pacman -Syu` inside Linux, then restart
Linux to load the new kernel and camera receiver.

From the Mac's terminal, once the command-line tool is installed from
the settings window:

```sh
underlay                  # a login shell in Linux
underlay make -j8         # run one command; the exit status is the command's
tar c . | underlay tar x  # pipes work in both directions
```

The guest is an ordinary Arch Linux installation. It is updated with
`pacman -Syu`, kernel included.

## Building from source

Building needs Xcode's command-line tools, Rust and a few Homebrew
packages on the Mac, and an Arch Linux ARM machine for the guest kernel
and packages. [docs/building.md](docs/building.md) has the full
instructions.

```sh
vendor/build.sh     # libkrun, virglrenderer and KosmicKrisp with this project's patches
dist/dev-build.sh   # underlayd and the app
```

## Documentation

| Document | Contents |
|---|---|
| [Architecture](docs/architecture.md) | The components, the repository layout and how each subsystem works |
| [Building](docs/building.md) | Building the host, the guest packages, the disk image and the app bundle |
| [Design decisions](docs/design.md) | The significant technical choices and the alternatives that were considered |
| [Security](docs/security.md) | The trust boundary between the guest and the host |
| [Patches](docs/patches.md) | The patches carried on libkrun, virglrenderer, Mesa and the Linux kernel |
| [Benchmarking](docs/benchmarking.md) | The measurement harness and its suites |

## Licence

Underlay is licensed under the GNU General Public License, version 3. See
[LICENSE](LICENSE).

The patch series modify other projects and remain under those projects'
licences: `patches/libkrun` is Apache-2.0, `patches/mesa` and
`patches/virglrenderer` are MIT, and the kernel patches in `guest/kernel`
are GPL-2.0.

Underlay is an independent project. It is not affiliated with Arch Linux,
Arch Linux ARM or Apple.
