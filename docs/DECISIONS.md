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
