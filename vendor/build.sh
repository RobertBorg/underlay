#!/bin/bash
# Build the VMM's native dependencies from upstream at pinned commits with
# the series in patches/ applied: libkrun, virglrenderer and Mesa's
# KosmicKrisp Vulkan driver, and gvproxy, the guest's network until
# underlayd has its own. Everything lands in target/vendor/:
#   src/<name>   the patched checkouts
#   prefix/      lib/libkrun-efi.dylib, lib/libvirglrenderer.dylib,
#                lib/libvulkan_kosmickrisp.dylib and its ICD manifest,
#                bin/gvproxy
#
# Usage: vendor/build.sh [libkrun|virglrenderer|mesa|gvproxy ...]
# Needs Homebrew: meson ninja pkgconf llvm lld libepoxy vulkan-loader
# vulkan-headers glslang rust go; Python 3 with venv.
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/.." && pwd)
OUT=$ROOT/target/vendor
SRC=$OUT/src
PREFIX=$OUT/prefix
PATCHES=$ROOT/patches
BREW=$(brew --prefix)

# Everything is built for the oldest macOS the app runs on, and against that
# release's SDK when one is installed: a newer SDK offers functions (pipe2,
# for one) that the older system does not have, and a library that found
# them at build time does not load there.
export MACOSX_DEPLOYMENT_TARGET=26.0
sdk=$(ls -d /Library/Developer/CommandLineTools/SDKs/MacOSX26*.sdk 2>/dev/null | sort -V | tail -1)
[ -z "$sdk" ] || export SDKROOT=$sdk

LIBKRUN_URL=https://github.com/containers/libkrun.git
LIBKRUN_REV=9624b4126b6280cb95b883eed0a621f428281989 # stable-1.19.x, v1.19.8
VIRGL_URL=https://gitlab.freedesktop.org/virgl/virglrenderer.git
VIRGL_REV=b3a13ac753747f7d9d36190ca7ada3c1d44fb28b # main
MESA_URL=https://gitlab.freedesktop.org/mesa/mesa.git
MESA_REV=fec8830e9c94b1d67f3d8469467d5529fb2978cd # mesa-26.3.1
GVPROXY_URL=https://github.com/containers/gvisor-tap-vsock.git
GVPROXY_REV=e161590892af8049457a588201bead5788f604fc # v0.9.1

say() { printf '\033[1m==> %s\033[0m\n' "$*"; }

# Check out $rev of $url into $SRC/$name with the patches under
# patches/$name applied, unless that exact state is already there.
checkout() {
    local name=$1 url=$2 rev=$3 apply=$4 dir=$SRC/$1
    local stamp
    stamp=$({ cat "$PATCHES/$name"/*.patch 2>/dev/null || true; } | shasum | cut -c1-16)
    if [ -f "$dir/.underlay-stamp" ] && [ "$(cat "$dir/.underlay-stamp")" = "$rev-$stamp" ]; then
        return
    fi
    say "$name: $rev + patches/$name"
    if [ ! -d "$dir/.git" ]; then
        git init -q "$dir"
        git -C "$dir" remote add origin "$url"
    fi
    git -C "$dir" fetch -q --depth 1 origin "$rev"
    git -C "$dir" -c advice.detachedHead=false checkout -q -f FETCH_HEAD
    git -C "$dir" clean -qfdx -e build
    shopt -s nullglob
    local p
    for p in "$PATCHES/$name"/*.patch; do
        if [ "$apply" = am ]; then
            git -C "$dir" -c user.name=underlay -c user.email=underlay@localhost \
                am -q --no-gpg-sign --committer-date-is-author-date "$p"
        else
            git -C "$dir" apply "$p"
        fi
    done
    shopt -u nullglob
    echo "$rev-$stamp" > "$dir/.underlay-stamp"
}

python_env() {
    if [ ! -x "$OUT/py/bin/python3" ]; then
        say "python: mako, pyyaml, packaging"
        python3 -m venv "$OUT/py"
        "$OUT/py/bin/pip" install -q mako pyyaml packaging
    fi
    export PATH=$OUT/py/bin:$PATH
}

build_virglrenderer() {
    checkout virglrenderer "$VIRGL_URL" "$VIRGL_REV" am
    python_env
    local dir=$SRC/virglrenderer
    # Linked to the Vulkan loader rather than dlopen()ing it by bare name,
    # which only searches the system paths and DYLD_* variables.
    export PKG_CONFIG_PATH=$BREW/opt/vulkan-loader/lib/pkgconfig
    if [ ! -f "$dir/build/build.ninja" ]; then
        meson setup "$dir/build" "$dir" --buildtype=release --prefix="$PREFIX" \
            -Dvenus=true -Dvrend=false -Drender-server-mode=thread -Dtests=false \
            -Dvulkan-dload=false
    fi
    meson compile -C "$dir/build"
    meson install -C "$dir/build" --quiet
}

build_libkrun() {
    checkout libkrun "$LIBKRUN_URL" "$LIBKRUN_REV" am
    local dir=$SRC/libkrun
    # The guest boots its own kernel and init from its disk, so libkrun's
    # init blob, and the Linux sysroot it is cross-built against, are left
    # out (the default feature).
    (
        cd "$dir"
        export PKG_CONFIG_PATH=$PREFIX/lib/pkgconfig
        export LIBRARY_PATH=$PREFIX/lib:$BREW/lib
        export RUSTFLAGS="-C link-arg=-Wl,-headerpad_max_install_names"
        cargo build -q --release -p libkrun --no-default-features --features efi,gpu,input,snd
    )
    mkdir -p "$PREFIX/lib" "$PREFIX/include"
    install -m 644 "$dir/target/release/libkrun.dylib" "$PREFIX/lib/libkrun-efi.dylib"
    install_name_tool -id "@rpath/libkrun-efi.dylib" "$PREFIX/lib/libkrun-efi.dylib"
    install -m 644 "$dir/include/libkrun.h" "$dir/include/libkrun_display.h" \
        "$dir/include/libkrun_input.h" "$PREFIX/include/"
}

build_mesa() {
    checkout mesa "$MESA_URL" "$MESA_REV" apply
    python_env
    local dir=$SRC/mesa
    export PATH=$BREW/opt/llvm/bin:$PATH
    if [ ! -f "$dir/build/build.ninja" ]; then
        meson setup "$dir/build" "$dir" --buildtype=release -Db_ndebug=true --prefix="$PREFIX" \
            -Dvulkan-drivers=kosmickrisp -Dgallium-drivers= -Dopengl=false \
            -Dgles1=disabled -Dgles2=disabled -Degl=disabled -Dglx=disabled -Dgbm=disabled \
            -Dplatforms= -Dllvm=enabled -Dshared-llvm=enabled -Dvideo-codecs= -Dtools= \
            -Dvulkan-layers=
    fi
    meson compile -C "$dir/build"
    meson install -C "$dir/build" --quiet
}

build_gvproxy() {
    checkout gvproxy "$GVPROXY_URL" "$GVPROXY_REV" am
    local dir=$SRC/gvproxy
    mkdir -p "$PREFIX/bin"
    (cd "$dir" && GOFLAGS=-trimpath go build -ldflags "-s -w -X github.com/containers/gvisor-tap-vsock/pkg/types.gitVersion=v0.9.1" \
        -o "$PREFIX/bin/gvproxy" ./cmd/gvproxy)
}

mkdir -p "$SRC" "$PREFIX"
targets=("$@")
[ ${#targets[@]} -gt 0 ] || targets=(virglrenderer libkrun mesa gvproxy)
for t in "${targets[@]}"; do
    case $t in
        virglrenderer | libkrun | mesa | gvproxy) "build_$t" ;;
        *) echo "unknown target: $t" >&2; exit 2 ;;
    esac
done
say "done: $PREFIX"
