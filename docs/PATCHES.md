# Patches

Patches carried on upstream projects, as a series under
`patches/<component>/` that applies with `git am` (`git apply` for Mesa)
on the base named here. They are rebased weekly, each with its upstream
pull request and its state; a patch stays here only while its review
runs.

## libkrun

Base: `stable-1.19.x` at 9624b41 (v1.19.8). Build with `EFI=1 GPU=1
INPUT=1` against the virglrenderer below.

| Patch | What | Upstream |
|---|---|---|
| `0001-rutabaga-map-shm-blobs…` | Map the shm fd upstream virglrenderer exports for a blob; that address goes to `hv_vm_map`. Unmapped at unref | not yet offered |
| `0002-virtio-gpu-accept-cursor…` | `UPDATE_CURSOR`/`MOVE_CURSOR` answer OK instead of panicking | not yet offered |
| `0003-virtio-gpu-handle-SET_SCANOUT_BLOB` | Scan out blob resources: validate, copy rows from the host mapping on flush, reconfigure only on mode changes | not yet offered |
| `0004-display-let-backends-show-blob-scanouts-in-place` | `KRUN_DISPLAY_FEATURE_BLOB_SCANOUT`: `present_blob` hands the backend the blob's host memory instead of copying it; `release_blob` before unmap. Older vtables still accepted | not yet offered |
| `0005-display-let-backends-connect-disconnect-and-resize-d` | `KRUN_DISPLAY_FEATURE_HOTPLUG`: `get_change_fd` and `query_display` let the backend connect, disconnect and re-mode displays while the guest runs; the GPU worker raises `VIRTIO_GPU_EVENT_DISPLAY` and honours `events_clear`. Older vtables still accepted | not yet offered |
| `0006-display-let-backends-hold-the-guest-s-flush-fence-un` | `KRUN_DISPLAY_FEATURE_PRESENT_FENCE`: `present_blob` may return `KRUN_DISPLAY_PRESENT_PENDING`; the worker then answers a fenced `RESOURCE_FLUSH` when the backend reports the scanout through `get_present_fd` and `take_presented`, so a guest can be paced by the host's display. A fenced flush the backend does not hold is answered at once, since with only Venus rutabaga has no timeline to fence it on. Older vtables still accepted | not yet offered |
| `0007-rutabaga-keep-non-context-3D-resources-in-a-2D-compo` | With virglrenderer running Venus alone, `RESOURCE_CREATE_3D` resources (the guest's dumb buffers, the console's framebuffer) go to a 2D component built beside it; backing, transfers, flushes and unref follow the resource's owner. Without it the console never shows | not yet offered |
| `0008-display-let-backends-show-the-guest-s-cursor-plane` | Services the virtio-gpu cursor queue, which was never read (a guest that set a hardware cursor eventually hung), and adds `KRUN_DISPLAY_FEATURE_CURSOR`: the cursor's image, hot spot and position go to the backend, which shows it as the host's cursor | not yet offered |
| `0009-net-drop-frames-the-proxy-cannot-take-and-reconnect-` | A frame the backend cannot send (the proxy exited) is dropped and completed instead of leaving the guest's transmit queue stuck; a unixgram backend reconnects to a proxy restarted on the same path | not yet offered |
| `0010-devices-make-the-shutdown-button-a-power-button` | The gpio-keys button behind the shutdown eventfd sends KEY_POWER rather than KEY_RESTART, so a guest asked to shut down powers off instead of rebooting | not yet offered |
| `0011-net-start-without-the-network-proxy-and-connect-when` | A unixgram backend whose proxy is not listening yet opens unconnected and connects from the guest's first frame, as after the proxy went away (0009), instead of failing activation, which panicked a vCPU and hung the guest | not yet offered; small and general, worth offering with 0009 |
| `0012-snd-play-through-Core-Audio-on-macOS` | virtio-snd had only a PipeWire backend, which does not build on macOS; a Core Audio backend plays each output stream through a default output unit, converting the guest's format and rate | not yet offered; macOS-only and self-contained, worth offering with 0013 |
| `0013-snd-record-from-the-default-input-on-macOS` | Capture streams record from the Mac's default input through an audio queue made only while the guest records, so the microphone is not held while idle | with 0012 |
| `0014-virtio-gpu-show-a-blob-cursor-as-the-spec-s-64x64` | A cursor resource that is a blob (what a compositor gets from GBM on virgl) has no width or height; the cursor queue takes it as the spec's 64×64 instead of sending the backend a 0×0 image | upstreamable |
| `0015-virtio-gpu-answer-a-command-whose-fence-cannot-be-ma` | With only Venus, rutabaga refuses a fence on context 0. A fenced transfer of a dumb buffer (a cursor a compositor draws in software) was answered with that error, which the guest logs at every cursor change though it signals the fence all the same; it is answered with the command's own response | upstreamable |
| `0016-rutabaga-keep-a-2D-resource-whole-when-a-transfer-of` | A 2D transfer that failed (no backing attached, out of bounds) returned without putting the resource's 2D info back, so every later transfer and read of it failed with "invalid 2D info" | upstreamable: a fix on its own |

The launcher passes `VIRGLRENDERER_VENUS | VIRGLRENDERER_NO_VIRGL |
VIRGLRENDERER_RENDER_SERVER | VIRGLRENDERER_THREAD_SYNC |
VIRGLRENDERER_USE_ASYNC_FENCE_CB`. Without `THREAD_SYNC` upstream creates
no fence eventfd and no sync thread, and the guest waits on fences
forever.

## virglrenderer

Base: `main` at b3a13ac. Build with `-Dvenus=true -Dvrend=false
-Drender-server-mode=thread`; meson needs Python with `mako`.

| Patch | What | Upstream |
|---|---|---|
| `0001-venus-let-macOS-guests-share-memory-as-LINEAR-dma-bufs` | Emulated fd/dma-buf external memory and LINEAR-only DRM format modifiers over host-pointer shm (decision 6) | not yet offered |

## Mesa (KosmicKrisp)

Base: `mesa-26.3.1`. Build KosmicKrisp alone:
`-Dvulkan-drivers=kosmickrisp -Dgallium-drivers= -Dopengl=false
-Degl=disabled -Dglx=disabled -Dgbm=disabled -Dplatforms= -Dllvm=enabled`.

| Patch | What | Upstream |
|---|---|---|
| `0001-kosmickrisp-linear-color-attachments` | Allow color attachments on linear images; refuse input attachments on them instead, and keep their attachment views out of array types | not offered: Mesa takes no agent-written contributions; to be rewritten by hand first |
| `0002-kosmickrisp-unroll-ahead-of-the-render-pass` | Run the compute pass that unrolls a direct draw (primitive restart on lists, which every WebGL2 context turns on) in a Metal command buffer committed ahead of the render pass, instead of ending and reloading the render pass around every such draw | not offered: Mesa takes no agent-written contributions; to be rewritten by hand first |
| `0003-kosmickrisp-run-pre-pass-unrolls-side-by-side` | Drop the dispatch barriers between those unroll dispatches: each allocates its output with an atomic and reads only what the draw recorded, so they run side by side instead of draining the GPU between draws | not offered: Mesa takes no agent-written contributions; to be rewritten by hand first |
| `0004-kosmickrisp-compile-as-msl-4.0-first` | Compile each library as MSL 4.0 and only on failure in the version the OS offers. On macOS 27 a 4.1 compile of the same source takes about 2.5 times as long (a Chromium page's largest shaders: 118 ms against 48 ms), and the only feature 4.1 adds here, threadgroup float atomic add, is rare | not offered: as above; worth reporting the 4.1 compile time to Apple |
| `0005-kosmickrisp-log-the-shaders-it-compiles` | With `MESA_KK_SHADER_LOG=DIR`, write each MSL source that compiled to DIR once, named by its hash and compile options, so a process can compile them again ahead of need (`underlayd` warms Metal's cache from it at start) | not offered: as above; a debug-style option, likely unwanted upstream |
| `0006-kosmickrisp-compile-render-pipelines-on-a-pool` | Compile a graphics pipeline's Metal libraries and render state on a pool of four threads (a compiler each) instead of where the pipeline is created, and wait where a draw first sets it; a waiting draw takes its own job back if no thread has begun it. A venus guest does not wait for pipeline creation, so a frame's new pipelines compile side by side, and the context's other commands no longer queue behind each compile. Cold stripe.com in Chromium: 6.6 s in compiles on the context's thread before, 2.5 to 2.7 s waiting at draws after, longest wait 90 ms. `MESA_KK_COMPILE_THREADS` (0: as before), `MESA_KK_COMPILE_LOG=1`. A failed compile is reported late and its draws skipped | not offered: as above |
| `0007-kosmickrisp-compile-as-msl-2.4-first` | Try each source as MSL 2.4 with exact arithmetic before the newest version. Metal's compiler takes about 40 ms longer over any source that names a texture type when asked for MSL 3.2 or later, whatever the source's size: a fragment shader that samples is 42 ms as 4.0 and 12 ms as 2.4. Of 400 logged sources 394 compile as 2.4; the rest (`coherent`) fail in 4 ms and compile as before. Cold stripe.com in Chromium: 7.9 s in pipeline compiles before, 4.5 s after; waiting at draws 2.6 s before, 1.3 s after, longest wait 91 ms before, 47 ms after. `MESA_KK_MSL_FIRST` names another version (hex), 0 for none; underlayd warms the logged sources the same way | not offered: as above |
| `0008-kosmickrisp-count-compiles-for-the-host` | Counters for the process the driver runs in: render pipelines compiled, draws that waited for one, the time in each, and the last wait's end. `MESA_KK_COMPILE_STATS` holds the address of six `uint64_t` of the process's own that are added to as it happens; underlayd passes them on to the app, whose frame statistics name a hitch a compile caused | not offered: as above |
| `0009-kosmickrisp-log-render-pipelines` | The shader log also gets every render pipeline, as `HASH.pipeline`: its two libraries by their logged names with their entry points, and the state it was compiled for (topology, amplification, samples, colour formats). underlayd compiles them again at start after the libraries, so a pipeline the guest has needed before costs a hit in Metal's cache (0.6 ms, median) and not the 8 ms of its state on top of its libraries | not offered: as above |

## Guest kernel

`guest/kernel` is Arch Linux ARM's `linux-aarch64` 7.3.8 recipe as
`linux-underlay`, with `underlay.config` merged over its config. 7.2 or
later is required: `VIRTIO_GPU_F_BLOB_ALIGNMENT` makes the guest align
host-visible blobs to the 16 KiB pages Hypervisor.framework maps, and
without it `hv_vm_map` fails.

| Patch | What | Upstream |
|---|---|---|
| `0101-drm-virtio-let-the-host-pace-page-flips` | `virtio_gpu.host_vblank=1`: fence each flush of a blob primary plane and send the page flip event when the host signals that fence, instead of on the DRM vblank timer. With libkrun's `PRESENT_FENCE` and the app's display link, the compositor draws just after the Mac's vsync | not yet offered; upstream would want a feature bit, not a parameter |
| `0102-drm-virtio-offer-the-cursor-plane-to-every-compositor` | `virtio_gpu.cursor_hotspot=0`: leave out `DRIVER_CURSOR_HOTSPOT`, so the cursor plane is offered to atomic compositors that never set `DRM_CLIENT_CAP_CURSOR_PLANE_HOTSPOT` (aquamarine) and is placed by its top left, as on hardware. The app draws the cursor there | not offered: right for a host that follows the guest's cursor, wrong for one that follows its own pointer |
| `0103-power-supply-the-power-supplies-of-an-Underlay-host` | `underlay_power`: a mains supply `AC` and a battery `BAT0` whose state root writes through the power_supply sysfs files, each write raising a change uevent; the agent writes the Mac's | not for upstream as is: a host-specific driver; a virtio power device would be the general form |
| `0104-drm-virtio-keep-a-blob-s-damage-across-page-flips` | The plane check decides `ignore_damage_clips` afresh each time and sets it only when a dumb buffer is flipped to. It used to only ever set it, and duplicated plane states copy it, so after the first flip every flush covered the whole plane. A compositor's damage now reaches the host, which copies and shows only what changed | upstreamable: the stuck flag is a fix on its own; keeping a blob's clips across a flip follows from the host reading the blob itself |
| `0105-drm-virtio-scan-out-alpha-and-RGBA-ordered-framebuffers` | The primary plane offers ARGB8888, XBGR8888 and ABGR8888 besides XRGB8888, translates the RGBA-ordered two, and accepts framebuffers in them, so a compositor can put a full-screen client's own buffer on the plane (direct scanout) instead of drawing it into its own every frame. XRGB8888 stays first. `underlayd` copies the RGBA-ordered ones with a compute kernel | upstreamable if every host shows the formats offered; otherwise a device feature for them |

## Guest environment

Until KosmicKrisp has transform feedback, the guest sets
`MESA_LOADER_DRIVER_OVERRIDE=zink`, `MESA_GL_VERSION_OVERRIDE=4.6`,
`MESA_GLES_VERSION_OVERRIDE=3.2` and `MESA_GLSL_VERSION_OVERRIDE=460` for
every login. It also sets `VN_PERF=no_async_present`: Venus otherwise
presents on a thread of its own and drops the present after one that failed
there, which left Qt Quick programs (KDE's System Settings) without a window
when their first frame met a resize.
