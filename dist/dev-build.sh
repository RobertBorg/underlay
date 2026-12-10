#!/bin/sh
# Build underlayd and the app for development, and give underlayd the
# hypervisor entitlement (every link drops the signature).
set -e
cd "$(dirname "$0")/.."
cargo build --release -p underlayd -p underlay-cli
codesign -s - --entitlements dist/underlayd.entitlements -f target/release/underlayd
swift build -c release --package-path host
