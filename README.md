# underlay

Arch Linux ARM on an Apple silicon MacBook, booted so that after the
FileVault password the laptop is a Linux laptop. macOS stays underneath
for power management, drivers and the GPU, and is not seen.

It is three processes: a Swift app that owns the screen, the input devices
and the Mac's hardware; `underlayd`, a VMM on libkrun that turns each of
them into a virtio device; and the guest, stock Arch Linux ARM with our
kernel, shipped as a disk image that updates with pacman like any Arch
machine. The guest offers what any Linux laptop does (UPower, a
backlight, a lid switch, fprintd), so whatever desktop you install needs
nothing from this project but a D-Bus service for the notch and the
host's Wi-Fi.

It boots to a login prompt in under a second and runs a Wayland desktop
at the panel's 120 Hz on the Mac's GPU (Vulkan through Venus, GL through
Zink), with the keyboard, the trackpad as a multitouch touchpad, sound,
the microphone, the network, the battery, the clipboard and the Mac's
time zone. A server started in Linux answers at `localhost` on the Mac,
`underlay` in the Mac's terminal runs a command in Linux, and `mac-open`
in Linux opens a web address or shows a shared file on the Mac. Not there yet: Touch ID, the camera, hardware video decoding,
and a signed release; see the documents for what each part does today.

```sh
vendor/build.sh && dist/dev-build.sh      # libraries, underlayd, the app
dist/bundle.sh -k Image -b builder.img -p pkgs   # target/Underlay.app
```

| Document | What it holds |
|---|---|
| [development.md](docs/development.md) | Layout, building, the measurement harness |
| [DECISIONS.md](docs/DECISIONS.md) | Choices with a real alternative, and what would reopen them |
| [SECURITY.md](docs/SECURITY.md) | What the guest can make the host do, and the lock model |
| [PATCHES.md](docs/PATCHES.md) | Patches carried on libkrun and others, and their upstream state |
