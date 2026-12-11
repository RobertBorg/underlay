# Benchmarking

`underlay-bench` is the measurement harness. It produces the figures
quoted in the other documents and is the way to check a change for
regressions in idle cost, frame delivery, latency and boot time.

## Results

Each run of a suite writes one JSON file to
`local/results/<suite>-<label>-<unix time>.json`. The file records:

- the Mac's model and macOS build
- the commit, with a `-dirty` suffix if the tree had uncommitted changes
- the guest image version
- the power state
- the measurements

`local/` is not tracked. Results describe one machine and are not part of
the project.

A run that is too short, or that lacks a required data source, is marked
*unofficial* in its result file and in the printed summary. Missing data
is recorded as missing and never as zero. If the target exits during a
run, the result has gaps and not idle samples.

## Power measurements

Package power and kernel wakeup counts come from `powermetrics`, which
requires root. There are two ways to provide it:

- Run the harness under `sudo`.
- Run `sudo dist/allow-powermetrics.sh` once. It installs a wrapper that
  can only read `powermetrics` the way the harness does, and allows the
  current account to run it without a password.

## Suites

| Suite | Measures | Official run requires |
|---|---|---|
| `idle` | CPU use and idle wakeups of the target process from `top`, and package power and kernel wakeups from `powermetrics` | Ten minutes, with `powermetrics` |
| `drain` | Battery charge, voltage and current from IOKit once a minute for an hour. The suite refuses to run on mains power. | Running on battery |
| `drain-light` | The same as `drain`, with a workload command run once a minute (`--workload`) | Running on battery |
| `frames` | Which frame each vsync displayed: frames per second, frame time percentiles, frames replaced before being shown, repeated vsyncs, and the time from the guest's flush to the app and to the display | A workload, and at least one minute |
| `boot` | Seconds from launch to the kernel's first line, to systemd, to the login prompt on screen and to the serial console prompt, then the time to shut down | Three boots |
| `gpu` | That the guest has a hardware Vulkan device, that the compositor renders on it, and the frame delivery of `vkcube` | One minute |
| `latency` | For synthetic key presses or pointer motion: the time from the event to the app sending it, to the guest's response reaching the host, and to the following vsync | 200 samples |

## Usage

Build the harness:

```sh
cargo build --release
```

### Idle cost

```sh
# A native baseline: ten minutes with powermetrics.
./target/release/underlay-bench idle --label native --powermetrics

# The VMM, compared against that baseline.
./target/release/underlay-bench idle --label underlay --target underlayd \
    --powermetrics --baseline local/results/idle-native-<time>.json
```

### Battery drain

```sh
./target/release/underlay-bench drain --label native
./target/release/underlay-bench drain --label native --workload ./workload.sh
```

### Boot time

```sh
./target/release/underlay-bench boot --label underlay
```

Milestones that the console does not show, such as those of a kernel
booted with `quiet`, are recorded as missing.

### Frame delivery

The app must be running. It records when each guest frame reached a layer
and every vsync of its display. The workload runs for the duration of the
recording.

```sh
./target/release/underlay-bench frames --label underlay \
    --workload "ssh guest 'timeout 75 es2gears_wayland -fullscreen'"

# Analyse an existing trace again.
./target/release/underlay-bench frames --trace local/results/frames-underlay-<time>.csv
```

A trace can also be started and stopped by hand with ⌃⌥⌘T.

### Latency

A terminal must have focus in the guest, and the terminal that runs the
harness needs the Accessibility permission on the Mac.

```sh
./target/release/underlay-bench latency --kind key
./target/release/underlay-bench latency --kind pointer
```

Samples that arrive while the guest is already drawing a frame are
discarded.

### GPU

```sh
./target/release/underlay-bench gpu --guest "ssh guest"
```

`--guest` is a command that runs its arguments inside the guest. A
Hyprland session must be running there.
