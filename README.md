# Underlay

Arch Linux ARM on an Apple silicon Mac, full screen, at the speed of the
machine. macOS stays underneath for the drivers, the GPU and power
management; while Underlay is in front the Mac is a Linux laptop.

It is three parts:

- **The app** (Swift, `host/`) owns the screens, the keyboard and
  trackpad, and the Mac's hardware.
- **`underlayd`** (Rust, `crates/underlayd`) is a VMM on
  [libkrun](https://github.com/containers/libkrun) that turns each of
  those into a virtio device.
- **The guest** is stock Arch Linux ARM with our kernel and two small
  packages. It updates with pacman like any Arch machine, and offers what
  any Linux laptop does (a battery in UPower, a touchpad in libinput, a
  suspend in logind), so any desktop runs on it unchanged.

## What it does

| | |
|---|---|
| Display | A Wayland desktop at the panel's 120 Hz, paced by the Mac's vsync; every pixel, the rows beside the notch included; external displays |
| GPU | Vulkan 1.4 through Venus on the Mac's GPU, GL 4.6 through Zink |
| Input | Every key, system shortcuts included; the trackpad raw, as a multitouch touchpad; media keys |
| Boot | A login prompt in under a second, by EFI and systemd-boot from the guest's own disk |
| Hardware | Sound and the microphone, the network, the battery, the lid and sleep, the clock and time zone |
| Disk | A sparse file that grows; LUKS, opened by the Mac's keychain after Touch ID or by a passphrase |
| Files | The Mac's folders in Linux under `/mnt/mac`, cached by the guest |
| Clipboard | One clipboard, text and pictures, crossing when you do |
| Network | A server started in Linux answers at `localhost` on the Mac |
| Commands | `underlay CMD` in the Mac's terminal runs in Linux; `mac-open` in Linux opens an address, a shared file or a Mac application |
| Desktop | The Mac's applications in Linux's launcher; Linux's notifications on the Mac; the Mac's player as an MPRIS player; Touch ID for `sudo` and polkit |
| Machines | Several Linux installations, one running at a time; the first run offers KDE Plasma, Hyprland, GNOME or a bare console |

Not there: the camera, hardware video decoding, Touch ID on a lock
screen, and a notarized release.

## Building

On an Apple silicon Mac with macOS 26 or later, Xcode's tools, Rust and Homebrew's `meson
ninja pkgconf llvm lld libepoxy vulkan-loader vulkan-headers glslang`:

```sh
vendor/build.sh       # libkrun, virglrenderer and KosmicKrisp, patched
dist/dev-build.sh     # underlayd and the app
```

The guest's kernel and packages build on Arch Linux ARM (`makepkg` in
`guest/kernel`, `guest/underlay-agent`, `guest/underlay-guest`), and
`guest/image/make-builder.sh` makes the image builder there. With those:

```sh
dist/bundle.sh -k Image -b builder.img -p pkgs    # target/Underlay.app
dist/dmg.sh                                       # target/Underlay.dmg
```

[development.md](docs/development.md) has the details.

## Keys

Every key goes to Linux. The app keeps Ctrl-Option-Command chords: Q
shuts Linux down and quits, H leaves for macOS, comma opens the settings,
S suspends, R restarts. Holding the three alone shows the list.

## Documents

| Document | What it holds |
|---|---|
| [development.md](docs/development.md) | Layout, building, how each part works, the measurement harness |
| [DESIGN.md](docs/DESIGN.md) | The choices with a real alternative, and why they went as they did |
| [SECURITY.md](docs/SECURITY.md) | What the guest can make the host do, and what the host gives it |
| [PATCHES.md](docs/PATCHES.md) | The patches carried on libkrun, virglrenderer, Mesa and the kernel |

## Licence

Underlay is under the GNU General Public License, version 3
([LICENSE](LICENSE)). The patch series are changes to other projects and
stay under those projects' licences: `patches/libkrun` Apache-2.0,
`patches/mesa` and `patches/virglrenderer` MIT, `guest/kernel` GPL-2.0.
