#!/bin/sh
# Build underlayd and the app for development, and give underlayd the
# hypervisor entitlement (every link drops the signature).
set -e
cd "$(dirname "$0")/.."
# For the oldest macOS the app runs on, as vendor/build.sh builds.
export MACOSX_DEPLOYMENT_TARGET=26.0
sdk=$(ls -d /Library/Developer/CommandLineTools/SDKs/MacOSX26*.sdk 2>/dev/null | sort -V | tail -1)
[ -z "$sdk" ] || export SDKROOT=$sdk
cargo build --release -p underlayd -p underlay-cli
codesign -s - --entitlements dist/underlayd.entitlements -f target/release/underlayd
swift build -c release --package-path host
