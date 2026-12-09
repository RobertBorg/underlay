#!/bin/bash
# Makes the image builder's initramfs. Runs on Arch Linux ARM with
# linux-underlay, dosfstools and gnupg installed; writes builder.img.
#   make-builder.sh [OUT]
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
out=${1:-$here/builder.img}
kver=$(basename /usr/lib/modules/*-underlay*)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
cp -r "$here/initcpio/install" "$here/initcpio/hooks" "$tmp/"
UNDERLAY_IMAGE_SRC=$here mkinitcpio -D "$tmp" -D /usr/lib/initcpio \
    -c "$here/builder.conf" -k "$kver" -g "$out"
