#!/bin/bash
# Assembles Underlay.app: the app, underlayd, gvproxy and the underlay
# command as helpers, the
# vendored libraries with every non-system library they load, the Vulkan
# driver's manifest, the guest image packed for first run, our guest
# packages as a pacman repository the guest updates from, and Metal shader
# sources to compile at start. Signed ad hoc; a release signs again with a
# Developer ID.
#
#   dist/bundle.sh [-i disk.img | -k Image -b builder.img] [-p packages-dir]
#                  [-s shaders-dir] [-o target/Underlay.app]
#
# Run vendor/build.sh and dist/dev-build.sh first. -i packs an image into
# the bundle, some 500 MB of it. -k and -b put the image builder there
# instead (the kernel and guest/image/make-builder.sh's initramfs), and the
# app builds the image on first run from the network, with the packages of
# -p. With neither the bundle only runs with arguments. Without -p the guest
# keeps the packages it has. -s takes a shader log (underlayd --shader-log) gathered
# with the same Mesa; without it a new install compiles shaders as it
# meets them.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
prefix=$root/target/vendor/prefix
image= kernel= builder= packages= shaders= app=$root/target/Underlay.app
while getopts i:k:b:p:s:o: o; do
    case $o in i) image=$OPTARG ;; k) kernel=$OPTARG ;; b) builder=$OPTARG ;; p) packages=$OPTARG ;; s) shaders=$OPTARG ;; o) app=$OPTARG ;; *) exit 2 ;; esac
done

rm -rf "$app"
c=$app/Contents
mkdir -p "$c/MacOS" "$c/Helpers" "$c/Frameworks" "$c/Resources/vulkan"

cp "$root/host/.build/release/Underlay" "$c/MacOS/Underlay"
cp "$root/target/release/underlayd" "$root/target/release/underlay" "$prefix/bin/gvproxy" "$c/Helpers/"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -1)
cat > "$c/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleIdentifier</key><string>io.github.seg6.underlay</string>
    <key>CFBundleName</key><string>Underlay</string>
    <key>CFBundleExecutable</key><string>Underlay</string>
    <key>CFBundleIconFile</key><string>AppIcon</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>${version:-0.0.0}</string>
    <key>CFBundleVersion</key><string>${version:-0.0.0}</string>
    <key>LSMinimumSystemVersion</key><string>26.0</string>
    <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
    <key>NSHighResolutionCapable</key><true/>
    <key>NSAppleEventsUsageDescription</key><string>Linux's media keys and panels pause, play and skip what plays in this application.</string>
    <key>NSMicrophoneUsageDescription</key><string>Linux apps that record sound get the microphone while they record.</string>
</dict>
</plist>
EOF

# The icon, and the logo by itself for the menu bar.
iconset=$(mktemp -d)/AppIcon.iconset
swift "$root/dist/icon/icon.swift" "$root/dist/icon/archlinux-logo.svg" "$iconset"
iconutil -c icns "$iconset" -o "$c/Resources/AppIcon.icns"
rm -rf "$(dirname "$iconset")"
cp "$root/dist/icon/archlinux-logo.svg" "$c/Resources/logo.svg"

# Libraries: the vendored ones and, transitively, whatever they load from
# outside the system, each referred to as @rpath/<name>.
python3 - "$c" "$prefix/lib" <<'EOF'
import os, shutil, subprocess, sys
contents, vendor = sys.argv[1:]
fw = os.path.join(contents, "Frameworks")
def deps(path):
    out = subprocess.run(["otool", "-L", path], capture_output=True, text=True, check=True).stdout
    for line in out.splitlines()[1:]:
        d = line.strip().split(" (")[0]
        if not d.startswith(("/System/", "/usr/lib/")):
            yield d
def resolve(d, origin):
    if d.startswith("@rpath/"):
        return os.path.join(vendor, d[len("@rpath/"):])
    if d.startswith("@loader_path/"):
        return os.path.join(os.path.dirname(origin), d[len("@loader_path/"):])
    return d
queue = [os.path.join(vendor, n) for n in
         ("libkrun-efi.dylib", "libvirglrenderer.1.dylib", "libvulkan_kosmickrisp.dylib")]
done = {}
while queue:
    src = os.path.realpath(queue.pop())
    if src in done:
        continue
    done[src] = os.path.basename(src)
    for d in deps(src):
        real = os.path.realpath(resolve(d, src))
        if real != src:
            queue.append(real)
names = {}
for src, base in done.items():
    dst = os.path.join(fw, base)
    shutil.copy(src, dst)
    os.chmod(dst, 0o755)
    names[src] = base
def fix(path, is_lib):
    args = []
    for d in deps(path):
        real = os.path.realpath(resolve(d, path))
        if real in names:
            args += ["-change", d, "@rpath/" + names[real]]
    if is_lib:
        args += ["-id", "@rpath/" + os.path.basename(path)]
    if args:
        subprocess.run(["install_name_tool", *args, path], check=True, capture_output=True)
for base in names.values():
    fix(os.path.join(fw, base), True)
helper = os.path.join(contents, "Helpers", "underlayd")
fix(helper, False)
# The build's rpath points into target/; the bundle's points at Frameworks.
out = subprocess.run(["otool", "-l", helper], capture_output=True, text=True).stdout
for line in out.splitlines():
    line = line.strip()
    if line.startswith("path ") and vendor in line:
        subprocess.run(["install_name_tool", "-delete_rpath", line.split()[1], helper], check=True)
subprocess.run(["install_name_tool", "-add_rpath", "@executable_path/../Frameworks", helper], check=True)
for base in names.values():
    p = os.path.join(fw, base)
    subprocess.run(["install_name_tool", "-add_rpath", "@loader_path", p], capture_output=True)
print("libraries:", " ".join(sorted(names.values())))
EOF

# The ICD manifest names the driver relative to itself.
api=$(sed -n 's/.*"api_version": "\(.*\)".*/\1/p' "$prefix"/share/vulkan/icd.d/kosmickrisp_mesa_icd.*.json)
cat > "$c/Resources/vulkan/kosmickrisp_icd.json" <<EOF
{
    "file_format_version": "1.0.1",
    "ICD": {
        "library_path": "../../Frameworks/libvulkan_kosmickrisp.dylib",
        "api_version": "$api"
    }
}
EOF

if [ -n "$image" ]; then
    echo "packing $image"
    "$c/MacOS/Underlay" --pack-image "$image" "$c/Resources/disk.img.lzfse"
fi

if [ -n "$kernel$builder" ]; then
    [ -n "$kernel" ] && [ -n "$builder" ] && [ -n "$packages" ] || { echo "-k, -b and -p go together" >&2; exit 2; }
    echo "image builder from $kernel and $builder"
    mkdir -p "$c/Resources/builder"
    "$c/MacOS/Underlay" --pack-image "$kernel" "$c/Resources/builder/Image.lzfse"
    cp "$builder" "$c/Resources/builder/builder.img"
    cp "$root/guest/image/build-image.sh" "$c/Resources/builder/build-image.sh"
fi

if [ -n "$packages" ]; then
    echo "repository from $packages"
    python3 "$root/dist/repo.py" "$c/Resources/repo" "$packages"/*.pkg.tar.*
fi

if [ -n "$shaders" ]; then
    mkdir -p "$c/Resources/shaders"
    cp "$shaders"/*.metal "$c/Resources/shaders/"
    # The pipelines made of them, where the log has any.
    find "$shaders" -maxdepth 1 -name '*.pipeline' -exec cp {} "$c/Resources/shaders/" \;
    echo "$(ls "$c/Resources/shaders" | grep -c 'metal$') shaders to compile at start"
fi

# Signed ad hoc unless SIGN_IDENTITY names a certificate (its SHA-1, or its
# name), in SIGN_KEYCHAIN if that is set. macOS keeps an app's permissions
# (Accessibility, the microphone) by its signature: an ad hoc build is a
# new app to it each time, one signed with the same certificate is not.
sign=(-s "${SIGN_IDENTITY:--}" -f)
[ -n "${SIGN_KEYCHAIN:-}" ] && sign+=(--keychain "$SIGN_KEYCHAIN")
for f in "$c"/Frameworks/*.dylib "$c/Helpers/gvproxy" "$c/Helpers/underlay"; do
    codesign "${sign[@]}" "$f" 2>/dev/null
done
codesign "${sign[@]}" --entitlements "$root/dist/underlayd.entitlements" "$c/Helpers/underlayd"
codesign "${sign[@]}" "$app"
echo "built $app"
