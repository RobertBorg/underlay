#!/bin/ash
# Builds the guest image: installs Arch Linux ARM onto the VM's empty disk,
# which then ships as is. Arch rolls, so any image catches up with one
# `pacman -Syu`; the image only has to boot. Runs in the builder's
# initramfs, as root, with a virtio-fs share holding:
#
#   /share/pkgs/*.pkg.tar.*   our packages (kernel, underlay-guest)
#   /share/image.conf         optional: settings below, as shell variables
#   /share/customize.sh       optional: run last, chrooted in the new system,
#                             with the share at /share (development images)
#
# The ALARM build system's key, which signs the tarball, is in the
# initramfs at /etc/underlay/archlinuxarm.gpg (archlinuxarm.asc here).
#
# Settings and their defaults:
#   DISK=/dev/vda  HOSTNAME=  USERNAME=  PASSWORD_HASH=  SSH_KEY=
#   EXTRA_PACKAGES=   from the repositories, for development images
#   ROOT_SSH_KEY=     lets that key log in as root, for development images
#   TARBALL_URL=http://os.archlinuxarm.org/os/ArchLinuxARM-aarch64-latest.tar.gz
#   ESP_MIB=512
# With no HOSTNAME, the tarball's stays. With no USERNAME, no user is made
# (the shipped image has none; underlay-guest makes one on first boot).
# Root stays locked either way. sshd, which the tarball enables, is left
# enabled only when a key is given (a development image); in the shipped
# image it is off, as on a fresh Arch install.
set -eu

log() { echo "underlay-image: $*" > /dev/console; }
die() { trap - EXIT; log "FAILED: $*"; sleep 2; poweroff -f; }
# A command that fails ends the script (set -e): say so on the console,
# where whoever started the build reads how it went, and power off.
trap 'rc=$?; [ "$rc" = 0 ] || die "a step failed (status $rc)"' EXIT

DISK=/dev/vda
HOSTNAME=
USERNAME=
PASSWORD_HASH=
SSH_KEY=
TARBALL_URL=http://os.archlinuxarm.org/os/ArchLinuxARM-aarch64-latest.tar.gz
ESP_MIB=512
EXTRA_PACKAGES=
ROOT_SSH_KEY=

mkdir -p /share
grep -q " /share " /proc/mounts || mount -t virtiofs image /share || die "no share tagged image"
# The builder's own copy of this script hands over to the checkout's, which
# dist/build-image.sh puts in the share, so a change here needs no new
# builder.
if [ -z "${UNDERLAY_IMAGE_SCRIPT:-}" ] && [ -f /share/build-image.sh ]; then
    UNDERLAY_IMAGE_SCRIPT=1 exec /bin/sh /share/build-image.sh
fi
[ -f /share/image.conf ] && . /share/image.conf

# Network: the VMM's network answers DHCP.
for i in /sys/class/net/*; do
    n=${i##*/}; [ "$n" = lo ] && continue
    ip link set "$n" up
    udhcpc -q -n -t 10 -i "$n" -s /usr/share/udhcpc/default.script >/dev/null && break
done

log "partitioning $DISK"
# GPT: an ESP and a root partition of the discoverable type for arm64, so
# the root can be found without naming it and grown later.
sfdisk --quiet --label gpt "$DISK" <<PARTS
size=${ESP_MIB}MiB, type=C12A7328-F81F-11D2-BA4B-00A0C93EC93B, name=esp
type=B921B045-1DF0-41C3-AF44-4C6F280D3FAE, name=root
PARTS
ESP=${DISK}1
ROOT=${DISK}2
sleep 1
mkfs.fat -F 32 -n ESP "$ESP" >/dev/null
mkfs.ext4 -q -L root "$ROOT"

mkdir -p /mnt
mount "$ROOT" /mnt
mkdir -p /mnt/boot
mount "$ESP" /mnt/boot

log "downloading $TARBALL_URL"
mkdir -p /mnt/var/tmp
T=/mnt/var/tmp/alarm.tar.gz
# How far the download is, each second, for whoever shows it. The size
# is in the headers, the last of them after the redirects; 0 if the mirror
# does not say.
size() { grep -i '^content-length:' | tail -1 | grep -o '[0-9]*'; }
total=$(curl -fsSLI "$TARBALL_URL" 2>/dev/null | size)
( while sleep 1; do
      [ -f "$T" ] || continue
      [ "${total:-0}" -gt 0 ] 2>/dev/null || total=$(size < "$T.hdr" 2>/dev/null)
      log "downloaded $(( $(stat -c %s "$T") >> 20 )) of $(( ${total:-0} >> 20 )) MiB"
  done ) &
watch=$!
curl -fsSL --retry 3 -D "$T.hdr" -o "$T" "$TARBALL_URL" || { kill $watch; die "Arch Linux ARM could not be downloaded; is the Mac online?"; }
kill $watch 2>/dev/null || true
rm -f "$T.hdr"
curl -fsSL --retry 3 -o "$T.sig" "$TARBALL_URL.sig" || die "the download's signature could not be fetched"
gpgv --keyring /etc/underlay/archlinuxarm.gpg "$T.sig" "$T" 2>/dev/null || die "bad signature on the tarball"

log "extracting"
# The stock kernel's files in /boot are left out; its package is dropped
# from the database below and ours installs into the ESP.
bsdtar -xpf "$T" -C /mnt --exclude './boot/*' --exclude 'boot/*'
rm -f "$T" "$T.sig"

for d in proc sys dev run; do mount --rbind /$d /mnt/$d; done
mkdir -p /mnt/share && mount --bind /share /mnt/share
resolv=$(readlink /mnt/etc/resolv.conf || true)
rm -f /mnt/etc/resolv.conf
cp /etc/resolv.conf /mnt/etc/resolv.conf
chr() { chroot /mnt /usr/bin/env -i PATH=/usr/bin:/usr/sbin HOME=/root LANG=C.UTF-8 "$@"; }

log "updating"
chr pacman-key --init >/dev/null
chr pacman-key --populate archlinuxarm >/dev/null
# Ours replaces the stock kernel (whose /boot files were never extracted),
# with the module indexes generated for it.
if chr pacman -Qq linux-aarch64 >/dev/null 2>&1; then
    kmods=$(chr pacman -Qlq linux-aarch64 | grep -m1 '^/usr/lib/modules/[^/]*/$')
    chr pacman -Rdd --noconfirm --noscriptlet linux-aarch64 >/dev/null 2>&1
    rm -rf "/mnt${kmods:?}"
fi
# Firmware for hardware a virtual machine never has: over a gigabyte, and
# most of what the image would weigh. `pacman -S linux-firmware` brings it
# back for whoever passes a device through.
fw=$(chr pacman -Qq | grep '^linux-firmware' || true)
[ -n "$fw" ] && chr pacman -Rdd --noconfirm $fw >/dev/null
chr pacman -Syu --noconfirm || die "the system could not be updated from Arch's mirrors"
log "installing our packages"
chr sh -c 'pacman -U --noconfirm /share/pkgs/*.pkg.tar.*'
[ -n "$EXTRA_PACKAGES" ] && chr pacman -S --noconfirm --needed $EXTRA_PACKAGES
# pacman-key leaves a gpg-agent running, which would keep /mnt busy.
chr gpgconf --homedir /etc/pacman.d/gnupg --kill all 2>/dev/null || true

log "boot loader"
# systemd-boot, where the firmware looks by default and where bootctl
# updates it from.
for d in EFI/BOOT/BOOTAA64.EFI EFI/systemd/systemd-bootaa64.efi; do
    mkdir -p "/mnt/boot/${d%/*}"
    cp /mnt/usr/lib/systemd/boot/efi/systemd-bootaa64.efi "/mnt/boot/$d"
done
ROOT_UUID=$(blkid -s UUID -o value "$ROOT")
ROOT_PARTUUID=$(blkid -s PARTUUID -o value "$ROOT")
mkdir -p /mnt/boot/loader/entries
cat > /mnt/boot/loader/loader.conf <<CONF
default arch.conf
timeout 0
editor no
CONF
# No initramfs: virtio-blk and ext4 are built into the kernel, so it mounts
# the root itself (read-only, for systemd to check and remount), and the
# initramfs stage, over a second of it waiting out systemd's mount rate
# limit, is skipped. The entry with the initramfs stays for recovery
# (bootctl set-oneshot arch-initramfs.conf).
#
# TERM=dumb is for PID 1 only (gettys set their own): otherwise systemd asks
# the console for its size and name with escape sequences, and the serial
# console, a log file on the Mac, never answers. Each wait cost a second.
cat > /mnt/boot/loader/entries/arch.conf <<CONF
title   Arch Linux ARM
linux   /Image
options root=PARTUUID=$ROOT_PARTUUID ro rootwait console=hvc0 quiet TERM=dumb
CONF
cat > /mnt/boot/loader/entries/arch-initramfs.conf <<CONF
title   Arch Linux ARM (initramfs)
linux   /Image
initrd  /initramfs-linux.img
options root=UUID=$ROOT_UUID rw console=hvc0 TERM=dumb
CONF
ESP_UUID=$(blkid -s UUID -o value "$ESP")
# underlay-esp.service mounts /boot early; see there for why not a mount unit.
cat > /mnt/etc/fstab <<CONF
UUID=$ROOT_UUID / ext4 rw,relatime,x-systemd.growfs 0 1
UUID=$ESP_UUID /boot vfat rw,relatime,fmask=0077,dmask=0077,noauto 0 2
CONF

log "system"
[ -n "$HOSTNAME" ] && echo "$HOSTNAME" > /mnt/etc/hostname
chr passwd -l root >/dev/null
chr sh -c 'id alarm >/dev/null 2>&1 && userdel -r alarm' 2>/dev/null || true
if [ -n "$USERNAME" ]; then
    chr useradd -m -G wheel,video,input,audio -s /bin/bash "$USERNAME"
    # root is locked: the user administers the system through sudo.
    chr pacman -S --noconfirm --needed sudo >/dev/null
    echo "%wheel ALL=(ALL:ALL) ALL" > /mnt/etc/sudoers.d/10-wheel
    chmod 440 /mnt/etc/sudoers.d/10-wheel
    [ -n "$PASSWORD_HASH" ] && chr usermod -p "$PASSWORD_HASH" "$USERNAME"
    if [ -n "$SSH_KEY" ]; then
        mkdir -p "/mnt/home/$USERNAME/.ssh"
        echo "$SSH_KEY" > "/mnt/home/$USERNAME/.ssh/authorized_keys"
        chr chown -R "$USERNAME:$USERNAME" "/home/$USERNAME/.ssh"
        chmod 700 "/mnt/home/$USERNAME/.ssh"
    fi
fi
if [ -n "$ROOT_SSH_KEY" ]; then
    mkdir -p /mnt/root/.ssh
    echo "$ROOT_SSH_KEY" > /mnt/root/.ssh/authorized_keys
    chmod 700 /mnt/root/.ssh
fi
if [ -n "$SSH_KEY$ROOT_SSH_KEY" ]; then
    chr systemctl enable sshd.service >/dev/null 2>&1
else
    chr systemctl disable sshd.service >/dev/null 2>&1 || true
fi
if [ -x /share/customize.sh ]; then
    log "customizing"
    chr /share/customize.sh
fi
rm -f /mnt/etc/resolv.conf
[ -n "$resolv" ] && ln -s "$resolv" /mnt/etc/resolv.conf

umount /mnt/share
rmdir /mnt/share
# pacman's downloads; `pacman -Scc --noconfirm` answers its own question
# with no and keeps them.
rm -rf /mnt/var/cache/pacman/pkg/*
# Hand freed blocks (the tarball, pacman's downloads) back to the host, so
# the disk file holds only what the system uses and packs small.
fstrim /mnt/boot >/dev/null 2>&1 || true
fstrim /mnt >/dev/null 2>&1 || true
umount -R /mnt || { log "unmounting lazily"; umount -R -l /mnt; }
sync
log "done"
