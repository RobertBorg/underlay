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
    --kernel Image --initrd initramfs.img --disk root.img --net gvproxy.sock
```

The app adds a `--display` per screen, the control socket and the display
service to `underlayd`'s arguments. Ctrl+Option+Command+Q stops the guest.

## Layout

The tree is split by where code runs, since the three parts build with
different toolchains for different systems. Rust that runs on the Mac and
Rust that runs in the guest share one workspace in `crates/`; the guest
crates build for `aarch64-unknown-linux-gnu`.

| Path | Contents | State |
|---|---|---|
| `crates/underlay-bench` | Host side of the harness: one JSON result per suite run | `idle`, `drain`, `frames` |
| `crates/underlayd` | The VMM: libkrun, device wiring, the control socket | boots the guest; display, keyboard, pointer |
| `crates/underlay-proto` | Wire types between the app, `underlayd` and the guest agent | control socket, display channel |
| `crates/underlay-agent` | Guest service: notch, Wi-Fi and Bluetooth state, power, clipboard | not started |
| `crates/underlay-probe` | Guest Wayland client the harness drives for frames and latency | not started |
| `host/` | The Swift app: window, input capture, hardware sources, Touch ID | full-screen window per display, keyboard and pointer |
| `guest/macbridge` | `macbridge.ko`: battery, backlight, keyboard light, light sensor, lid | not started |
| `guest/libfprint-underlay` | The fingerprint reader whose scan is a Touch ID check on the host | not started |
| `guest/image` | The mkosi definition of the base image | not started |
| `guest/kernel` | The guest kernel: Arch Linux ARM's recipe with Underlay's config | builds, boots |
| `dist/` | Entitlements, launchd agent, signing | `underlayd`'s entitlements, a development build |
| `vendor/build.sh` | Builds libkrun, virglrenderer and KosmicKrisp from upstream at pinned commits with `patches/` applied, into `target/vendor/` | builds |
| `patches/` | Patch series for libkrun, virglrenderer and Mesa, described in `docs/PATCHES.md` | |
| `docs/` | The documents | |

Changes to the desktop itself go to `seg6/dotfiles` as pull requests, in a
`guest` package beside `workstation`, never here.

## The harness

Every claim of done carries a number from a suite. Each run writes
`local/results/<suite>-<label>-<unix time>.json` with the machine, the
macOS build, the commit (with `-dirty` when the tree had changes), the
image version and the power state. `local/` is not tracked: results,
baselines and working notes describe one machine, not the project.

```sh
cargo build --release
# Native baseline: ten minutes, with powermetrics, so it counts for a gate.
sudo ./target/release/underlay-bench idle --label native --powermetrics
# The VMM against that baseline.
sudo ./target/release/underlay-bench idle --label underlay --target underlayd \
    --powermetrics --baseline local/results/idle-native-<time>.json
```

```sh
# Battery, unplugged, one hour: nothing running, then a light workload.
./target/release/underlay-bench drain --label native
./target/release/underlay-bench drain --label native --workload ./workload.sh
```

```sh
# Frame cadence while the guest animates; the app must be running. The
# workload runs for the whole recording and is killed after it.
./target/release/underlay-bench frames --label underlay \
    --workload "ssh guest 'timeout 75 es2gears_wayland -fullscreen'"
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
| `latency`, `scroll`, `gpu`, `wake`, `boot`, `soak`, `io`, `net` | not started |
