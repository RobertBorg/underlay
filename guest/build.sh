#!/bin/bash
# Builds the Linux side of a release in an Arch Linux ARM container: the
# kernel package, the two guest packages, and the image builder with the
# kernel it boots. For a machine that is not Arch Linux ARM itself, a
# release runner for one.
#
#   guest/build.sh container           # on the host: makes the image "alarm"
#   guest/build.sh kernel|packages     # inside it, as root
#
# Inside, the checkout is at /src (read only is enough) and results go to
# /out:
#
#   docker run --rm -v "$PWD":/src:ro -v "$PWD/out":/out alarm /src/guest/build.sh kernel
#   docker run --rm -v "$PWD":/src:ro -v "$PWD/out":/out alarm /src/guest/build.sh packages
#
# kernel writes /out/kernel/linux-underlay-*.pkg.tar.*, and does nothing if
# one is there. packages needs it, and writes /out/pkgs/ (what the app
# carries as its repository), /out/Image and /out/builder.img.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
TARBALL_URL=${TARBALL_URL:-http://os.archlinuxarm.org/os/ArchLinuxARM-aarch64-latest.tar.gz}

container() {
    local tmp
    tmp=$(mktemp -d)
    curl -fsSL -o "$tmp/root.tar.gz" "$TARBALL_URL"
    curl -fsSL -o "$tmp/root.tar.gz.sig" "$TARBALL_URL.sig"
    gpg --dearmor < "$here/image/archlinuxarm.asc" > "$tmp/key.gpg"
    gpgv --keyring "$tmp/key.gpg" "$tmp/root.tar.gz.sig" "$tmp/root.tar.gz"
    docker import "$tmp/root.tar.gz" alarm
    rm -rf "$tmp"
}

# The container as a build machine: current packages, the tools, and the
# sources where the unprivileged user makepkg insists on can write.
setup() {
    # pacman's own sandbox and its free space check need more of the
    # kernel than a container gives.
    sed -i -e 's/^CheckSpace/#CheckSpace/' -e '/^\[options\]/a DisableSandbox' /etc/pacman.conf
    pacman-key --init
    pacman-key --populate archlinuxarm
    # The stock kernel and its firmware are nothing to a container, and
    # linux-underlay takes the kernel's place.
    pacman -Rdd --noconfirm linux-aarch64 linux-firmware 2>/dev/null || true
    pacman -Syu --noconfirm --needed base-devel git rust bc kmod inetutils python xmlto docbook-xsl \
        mkinitcpio dosfstools e2fsprogs gnupg libarchive curl iproute2 util-linux zstd
    echo "MAKEFLAGS=\"-j$(nproc)\"" >> /etc/makepkg.conf
    mkdir -p /build /out
    (cd /src && cp -r Cargo.toml Cargo.lock rustfmt.toml crates guest /build/)
    chown -R alarm: /build
}

kernel() {
    mkdir -p /out/kernel
    if ls /out/kernel/linux-underlay-[0-9]*.pkg.tar.* >/dev/null 2>&1; then
        echo "kernel: already built"
        return
    fi
    setup
    (cd /build/guest/kernel && runuser -u alarm -- makepkg --noconfirm)
    cp /build/guest/kernel/linux-underlay-*.pkg.tar.* /out/kernel/
}

packages() {
    local k
    k=$(ls /out/kernel/linux-underlay-[0-9]*.pkg.tar.* | sort -V | tail -1)
    setup
    (cd /build/guest/underlay-agent && runuser -u alarm -- makepkg --noconfirm)
    # Files only: what it depends on is for the guest to have, not the builder.
    (cd /build/guest/underlay-guest && runuser -u alarm -- makepkg --noconfirm --nodeps)
    rm -rf /out/pkgs && mkdir -p /out/pkgs
    cp "$k" /build/guest/underlay-agent/*.pkg.tar.* /build/guest/underlay-guest/*.pkg.tar.* /out/pkgs/
    # The builder's initramfs holds this kernel's modules.
    pacman -U --noconfirm "$k"
    /build/guest/image/make-builder.sh /out/builder.img
    bsdtar -xOf "$k" boot/Image > /out/Image
    ls -la /out /out/pkgs
}

case "${1:-}" in
    container | kernel | packages) "$1" ;;
    *) sed -n '2,18p' "$0" >&2; exit 2 ;;
esac
