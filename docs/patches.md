# Patches

Underlay carries patches on four upstream projects. Each series is kept
under `patches/<project>/` (or `guest/kernel/` for the kernel) and is
applied to the base listed below.

| Project | Base | Patches | Applied by |
|---|---|---|---|
| [libkrun](#libkrun) | `stable-1.19.x` at `9624b41` (v1.19.8) | 17 | `vendor/build.sh`, with `git am` |
| [virglrenderer](#virglrenderer) | `main` at `b3a13ac` | 1 | `vendor/build.sh`, with `git am` |
| [Mesa](#mesa-kosmickrisp) | `mesa-26.3.1` | 9 | `vendor/build.sh`, with `git apply` |
| [Linux](#linux-kernel) | Arch Linux ARM's `linux-aarch64` 7.3.8 | 5 | `guest/kernel/PKGBUILD` |

## libkrun

Built with `EFI=1 GPU=1 INPUT=1` against the virglrenderer build
described below.

### Graphics and display

| Patch | Purpose |
|---|---|
| `0001` Map shm blobs | Maps the shared memory fd that upstream virglrenderer exports for a blob, and passes that address to `hv_vm_map`. |
| `0003` Handle `SET_SCANOUT_BLOB` | Allows blob resources to be scanned out. |
| `0004` Blob scanouts in place | Adds `KRUN_DISPLAY_FEATURE_BLOB_SCANOUT`. The display backend receives the blob's host memory directly and no longer gets a copy. |
| `0005` Display hot-plug | Adds `KRUN_DISPLAY_FEATURE_HOTPLUG`. The backend can connect, disconnect and change the mode of displays while the guest runs. |
| `0006` Present fence | Adds `KRUN_DISPLAY_FEATURE_PRESENT_FENCE`. The backend can hold the fence of a guest's flush until the frame is on screen, which allows the host's display to pace the guest. |
| `0007` 2D resources beside Venus | When virglrenderer runs Venus only, resources created with `RESOURCE_CREATE_3D` outside a context, such as dumb buffers and the console framebuffer, are handled by a 2D component. Without this the console never appears. |
| `0016` Keep 2D resources intact | A failed 2D transfer no longer leaves the resource unusable for every later transfer. |

### Cursor

| Patch | Purpose |
|---|---|
| `0002` Accept cursor commands | `UPDATE_CURSOR` and `MOVE_CURSOR` return success and no longer cause a panic. |
| `0008` Cursor plane | Services the virtio-gpu cursor queue, which was never read, and adds `KRUN_DISPLAY_FEATURE_CURSOR` so the backend receives the cursor's image, hotspot and position. |
| `0014` Blob cursors | A cursor resource that is a blob has no dimensions of its own. It is treated as the 64×64 image the specification requires. |
| `0015` Fenced cursor transfers | A fenced transfer on context 0 is answered with the command's own response and not with an error that the guest logs on every cursor change. |

### Networking

| Patch | Purpose |
|---|---|
| `0009` Tolerate a missing proxy | A frame that cannot be sent because the proxy has exited is dropped, so the guest's transmit queue does not stall. The backend reconnects when the proxy restarts. |
| `0011` Start without the proxy | The backend opens unconnected if the proxy is not yet listening and connects on the guest's first frame. Previously, activation failed and the guest hung. |

### Sound

| Patch | Purpose |
|---|---|
| `0012` Core Audio playback | Adds a Core Audio backend to virtio-snd, which previously had only a PipeWire backend that does not build on macOS. |
| `0013` Core Audio capture | Records from the Mac's default input through an audio queue that exists only while the guest is recording. |

### Other

| Patch | Purpose |
|---|---|
| `0010` Power button | The shutdown button sends `KEY_POWER` and not `KEY_RESTART`, so a guest that is asked to shut down powers off. |
| `0017` Cacheable shares | Adds `krun_set_virtiofs_simplified_owner`. A simplified share's files have one fixed owner, which allows the guest to cache attributes for a second and to keep cached pages of unchanged files. |

### Renderer flags

`underlayd` initialises virglrenderer with:

```
VIRGLRENDERER_VENUS | VIRGLRENDERER_NO_VIRGL | VIRGLRENDERER_RENDER_SERVER |
VIRGLRENDERER_THREAD_SYNC | VIRGLRENDERER_USE_ASYNC_FENCE_CB
```

`THREAD_SYNC` is required. Without it, upstream creates neither a fence
eventfd nor a sync thread, and the guest waits on fences indefinitely.

## virglrenderer

Built with `-Dvenus=true -Dvrend=false -Drender-server-mode=thread`.
Meson needs a Python installation that has `mako`.

| Patch | Purpose |
|---|---|
| `0001` LINEAR dma-bufs on macOS | Emulates fd and dma-buf external memory and LINEAR-only DRM format modifiers on top of shared memory imported through `VK_EXT_external_memory_host`. See [design.md](design.md#vulkan-through-venus-and-kosmickrisp). |

## Mesa (KosmicKrisp)

Only KosmicKrisp is built:

```
-Dvulkan-drivers=kosmickrisp -Dgallium-drivers= -Dopengl=false -Degl=disabled
-Dglx=disabled -Dgbm=disabled -Dplatforms= -Dllvm=enabled
```

### Correctness

| Patch | Purpose |
|---|---|
| `0001` Linear colour attachments | Allows colour attachments on linear images and rejects input attachments on them instead. |

### Draw performance

| Patch | Purpose |
|---|---|
| `0002` Unroll ahead of the render pass | The compute pass that unrolls a draw with primitive restart, which every WebGL 2 context enables, runs in a command buffer committed before the render pass. Previously the render pass was ended and reloaded around each such draw. |
| `0003` Parallel unrolls | Removes the barriers between those compute dispatches, so they no longer drain the GPU between draws. |

### Shader compilation

| Patch | Purpose | Measured effect |
|---|---|---|
| `0004` Compile as MSL 4.0 first | Tries MSL 4.0 before the version the OS offers | A page's largest shaders compile in 48 ms, down from 118 ms |
| `0007` Compile as MSL 2.4 first | Tries MSL 2.4 before newer versions. 394 of 400 logged shaders compile as 2.4. | A sampling fragment shader compiles in 12 ms, down from 42 ms |
| `0006` Compile on a thread pool | Compiles a pipeline's libraries and render state on four worker threads, and waits only where a draw first uses the pipeline | Loading a shader-heavy page cold: 2.5 to 2.7 s waiting at draws, down from 6.6 s on the context's thread |
| `0005` Log compiled shaders | With `MESA_KK_SHADER_LOG=DIR`, writes each compiled MSL source to a directory, so that `underlayd` can compile them again at start | — |
| `0009` Log render pipelines | Also logs each render pipeline with its state, so that a pipeline seen before costs a cache hit | 0.6 ms median, down from about 8 ms |
| `0008` Compile counters | Exposes counts of pipelines compiled and draws that waited to the host process, for the app's frame statistics | — |

The thread pool can be tuned with `MESA_KK_COMPILE_THREADS` and observed
with `MESA_KK_COMPILE_LOG=1`. `MESA_KK_MSL_FIRST` selects a different
first version.

## Linux kernel

`guest/kernel` is Arch Linux ARM's `linux-aarch64` recipe, packaged as
`linux-underlay`, with `underlay.config` merged over its configuration.

Linux 7.2 or later is required. `VIRTIO_GPU_F_BLOB_ALIGNMENT` makes the
guest align host-visible blobs to the 16 KiB pages that
Hypervisor.framework maps. Without it, `hv_vm_map` fails.

| Patch | Purpose | Enabled by |
|---|---|---|
| `0101` Host-paced page flips | Fences each flush of a blob primary plane and sends the page flip event when the host signals the fence, in place of the DRM vblank timer | `virtio_gpu.host_vblank=1` |
| `0102` Cursor plane for every compositor | Omits `DRIVER_CURSOR_HOTSPOT`, so atomic compositors that do not set the hotspot capability are still offered the cursor plane | `virtio_gpu.cursor_hotspot=0` |
| `0103` Power supplies | Adds the `underlay_power` module: a mains supply `AC` and a battery `BAT0` whose state root writes through sysfs | Module load |
| `0104` Damage across page flips | Recomputes `ignore_damage_clips` on each plane check. Previously it stayed set after the first flip, so every flush covered the whole plane. | Always |
| `0105` Additional scanout formats | The primary plane accepts ARGB8888, XBGR8888 and ABGR8888 in addition to XRGB8888, which allows direct scanout of a full-screen client's buffer | Always |

Patches `0001` to `0005` in the same directory come from Arch Linux ARM's
recipe and are not part of Underlay.

## Guest environment

The guest sets the following environment variables for every login.

| Variable | Value | Reason |
|---|---|---|
| `MESA_LOADER_DRIVER_OVERRIDE` | `zink` | Selects Zink for OpenGL |
| `MESA_GL_VERSION_OVERRIDE` | `4.6` | Zink reports GL 2.1 without transform feedback, which KosmicKrisp does not yet provide |
| `MESA_GLES_VERSION_OVERRIDE` | `3.2` | As above |
| `MESA_GLSL_VERSION_OVERRIDE` | `460` | As above |
| `VN_PERF` | `no_async_present` | Venus otherwise presents on a separate thread and drops presents after one failure, which left Qt Quick applications without a window if their first frame coincided with a resize |
