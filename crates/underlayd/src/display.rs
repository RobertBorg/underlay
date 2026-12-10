//! libkrun display backend: guest scanouts land in IOSurfaces the app shows.
//!
//! Each scanout has a ring of IOSurfaces. A blob scanout (the guest's
//! compositor rendering through Venus) is copied into a free one by a GPU
//! blit straight from the guest's memory; a plain 2D scanout (the console
//! before the compositor starts) is written by libkrun into a locked one.
//! Either way the app is then told which surface is newest, over the
//! display channel.

use crate::krun::{self, krun_display_blob, krun_display_mode, krun_rect};
use crate::mach::Sink;
use crate::pacing::{self, Presents, now_ns};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_core_foundation::{CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_io_surface::{
    IOSurfaceLockOptions, IOSurfaceRef, kIOSurfaceBytesPerElement, kIOSurfaceBytesPerRow, kIOSurfaceHeight,
    kIOSurfacePixelFormat, kIOSurfaceWidth,
};
use objc2_foundation::NSString;
use objc2_metal::{
    MTLBlitCommandEncoder, MTLBuffer, MTLCommandBuffer, MTLCommandEncoder, MTLCommandQueue, MTLComputeCommandEncoder,
    MTLComputePipelineState, MTLCreateSystemDefaultDevice, MTLDevice, MTLLibrary, MTLOrigin, MTLPixelFormat,
    MTLResourceOptions, MTLSize, MTLStorageMode, MTLTexture, MTLTextureDescriptor, MTLTextureUsage,
};
use std::collections::{HashMap, VecDeque};
use std::ffi::{c_int, c_void};
use std::os::fd::{AsRawFd, OwnedFd};
use std::ptr::NonNull;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use underlay_proto::DisplayState;
use underlay_proto::display::RING;

const REPLUG_GAP: Duration = Duration::from_millis(300);

/// Which scanouts have a display, shared between the control socket, which
/// the app updates it from, and libkrun, which asks when woken.
pub struct Displays {
    states: Mutex<Vec<DisplayState>>,
    /// Counts updates, so a pending replug yields to a newer one.
    serial: AtomicU64,
    wake_rx: OwnedFd,
    wake_tx: OwnedFd,
}

impl Displays {
    pub fn new(states: Vec<DisplayState>) -> anyhow::Result<Displays> {
        let (wake_rx, wake_tx) = pacing::wake_pipe()?;
        Ok(Displays {
            states: Mutex::new(states),
            serial: AtomicU64::new(0),
            wake_rx,
            wake_tx,
        })
    }

    /// Applies the app's changes and wakes libkrun to pass them on.
    ///
    /// A connected display whose size changes is a different monitor on the
    /// same port, or a new mode chosen on the Mac. The guest sees that as an
    /// unplug and a replug: compositors pick a mode when a display connects,
    /// and keep the old one, which may no longer exist, when only the mode
    /// list changes.
    pub fn update(&'static self, changes: &[DisplayState]) {
        let serial = self.serial.fetch_add(1, Ordering::AcqRel) + 1;
        let mut replug = Vec::new();
        {
            let mut states = self.states.lock().unwrap();
            for c in changes {
                let Some(s) = states.get_mut(c.scanout as usize) else {
                    log::warn!("display {} does not exist; the guest has {}", c.scanout, states.len());
                    continue;
                };
                log::info!(
                    "display {}: {}",
                    c.scanout,
                    if c.enabled {
                        format!("{}x{}@{}", c.width, c.height, c.refresh_hz)
                    } else {
                        "off".into()
                    }
                );
                if s.enabled && c.enabled && (s.width, s.height) != (c.width, c.height) {
                    s.enabled = false;
                    replug.push(*c);
                } else {
                    *s = *c;
                }
            }
        }
        self.wake();
        if !replug.is_empty() {
            std::thread::spawn(move || {
                // Long enough for the guest to see the display go.
                std::thread::sleep(REPLUG_GAP);
                if self.serial.load(Ordering::Acquire) != serial {
                    return;
                }
                let mut states = self.states.lock().unwrap();
                for c in replug {
                    states[c.scanout as usize] = c;
                }
                drop(states);
                self.wake();
            });
        }
    }

    fn wake(&self) {
        pacing::wake(&self.wake_tx);
    }

    fn mode(&self, id: u32) -> Option<krun_display_mode> {
        let states = self.states.lock().unwrap();
        let s = states.get(id as usize)?;
        Some(krun_display_mode {
            enabled: s.enabled as u32,
            width: s.width,
            height: s.height,
            refresh_rate: s.refresh_hz,
            width_mm: s.width_mm,
            height_mm: s.height_mm,
            reserved: 0,
        })
    }
}

type Texture = Retained<ProtocolObject<dyn MTLTexture>>;

/// 'BGRA', the layout of the surfaces the app shows.
const PIXEL_FORMAT_BGRA: i32 = 0x42475241;
/// Copies a region of a scanout in another channel order into a surface:
/// texture reads and writes put the channels in each one's own order. A
/// scanout has no alpha, so the copy is opaque.
const CONVERT: &str = "#include <metal_stdlib>
using namespace metal;
kernel void convert(texture2d<float, access::read> src [[texture(0)]],
                    texture2d<float, access::write> dst [[texture(1)]],
                    constant uint2 &origin [[buffer(0)]],
                    uint2 gid [[thread_position_in_grid]]) {
    uint2 p = origin + gid;
    dst.write(float4(src.read(p).rgb, 1.0), p);
}";
/// How long to wait for the app to let go of a surface before dropping a frame.
const FREE_SURFACE_WAIT: Duration = Duration::from_millis(12);
const ROW_ALIGN: usize = 64;

struct Slot {
    surface: CFRetained<IOSurfaceRef>,
    texture: Texture,
    /// The frame the surface holds; 0 before its first.
    seq: u64,
}

/// A region of a scanout, as `[x0, x1) x [y0, y1)`.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Region {
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
}

impl Region {
    fn full(width: u32, height: u32) -> Region {
        Region { x0: 0, y0: 0, x1: width, y1: height }
    }

    /// The guest's damage, clipped to the scanout; all of it when the guest
    /// gave none.
    fn damage(r: Option<&krun_rect>, width: u32, height: u32) -> Region {
        let Some(r) = r else { return Region::full(width, height) };
        let x0 = r.x.min(width);
        let y0 = r.y.min(height);
        Region { x0, y0, x1: r.x.saturating_add(r.width).min(width), y1: r.y.saturating_add(r.height).min(height) }
    }

    fn is_empty(&self) -> bool {
        self.x0 >= self.x1 || self.y0 >= self.y1
    }

    fn union(self, o: Region) -> Region {
        if self.is_empty() {
            return o;
        }
        if o.is_empty() {
            return self;
        }
        Region { x0: self.x0.min(o.x0), y0: self.y0.min(o.y0), x1: self.x1.max(o.x1), y1: self.y1.max(o.y1) }
    }
}

/// What a surface holding frame `held` needs copied to show the frame after
/// `last`, which changed `next`: the damage of every frame since `held`, or
/// `full` when that is not all in `history`.
fn stale(held: u64, last: u64, history: &VecDeque<(u64, Region)>, full: Region, next: Region) -> Region {
    if held == 0 {
        return full;
    }
    let covered = held == last || history.front().is_some_and(|&(first, _)| first <= held + 1);
    if !covered {
        return full;
    }
    history.iter().filter(|&&(seq, _)| seq > held).fold(next, |r, &(_, d)| r.union(d))
}

/// Frames whose damage is kept: enough to bring any surface of the ring up
/// to date.
const DAMAGE_HISTORY: usize = 2 * RING;

struct Scanout {
    width: u32,
    height: u32,
    generation: u32,
    ring: Vec<Slot>,
    /// Surface of the last frame sent, which the app may not have picked up yet.
    last: Option<usize>,
    /// Surface handed to libkrun by `alloc_frame`, locked until `present_frame`.
    writing: Option<usize>,
    seq: u64,
    dropped: u64,
    /// What changed in each recent frame, by sequence number.
    damage: VecDeque<(u64, Region)>,
    /// What changed in frames dropped since the last one sent.
    dropped_damage: Option<Region>,
    /// What changed in frames the app was not told of.
    unsent: Option<Region>,
    /// 2D frames come in RGBA order, to be put in the surfaces' BGRA.
    rgba: bool,
}

impl Scanout {
    /// What must be copied into `slot` for it to hold the next frame, whose
    /// own damage is `next`: everything that changed since the frame it
    /// holds.
    fn stale(&self, slot: usize, next: Region) -> Region {
        stale(self.ring[slot].seq, self.seq, &self.damage, Region::full(self.width, self.height), next)
    }

    /// Records that `slot` now holds the next frame, which changed `damage`.
    fn wrote(&mut self, slot: usize, damage: Region) {
        let seq = self.seq + 1;
        self.ring[slot].seq = seq;
        self.damage.push_back((seq, damage));
        while self.damage.len() > DAMAGE_HISTORY {
            self.damage.pop_front();
        }
    }
}

pub struct Display {
    displays: &'static Displays,
    /// Set when the guest's flushes wait for the app to show their frames.
    presents: Option<&'static Presents>,
    device: Retained<ProtocolObject<dyn MTLDevice>>,
    queue: Retained<ProtocolObject<dyn objc2_metal::MTLCommandQueue>>,
    sink: Option<Sink>,
    scanouts: Vec<Option<Scanout>>,
    /// Textures over guest memory, by virtio-gpu resource id.
    blobs: HashMap<u32, Texture>,
    generation: u32,
    /// Built when a scanout first comes in RGBA order.
    convert: Option<Retained<ProtocolObject<dyn MTLComputePipelineState>>>,
}

fn new_surface(width: u32, height: u32) -> Option<CFRetained<IOSurfaceRef>> {
    let row = (width as usize * 4).next_multiple_of(ROW_ALIGN);
    let num = |v: i64| CFNumber::new_i64(v);
    // SAFETY: the IOSurface keys are valid CFString statics.
    let keys: [&CFString; 5] = unsafe {
        [
            kIOSurfaceWidth,
            kIOSurfaceHeight,
            kIOSurfaceBytesPerElement,
            kIOSurfaceBytesPerRow,
            kIOSurfacePixelFormat,
        ]
    };
    let values = [
        num(width as i64),
        num(height as i64),
        num(4),
        num(row as i64),
        num(PIXEL_FORMAT_BGRA as i64),
    ];
    let values: Vec<&CFType> = values.iter().map(|v| v.as_ref()).collect();
    let dict = CFDictionary::from_slices(&keys, &values);
    // SAFETY: a dictionary of the documented keys with CFNumber values.
    unsafe { IOSurfaceRef::new(dict.as_opaque()) }
}

fn guest_format(format: u32) -> Option<MTLPixelFormat> {
    match format {
        krun::DISPLAY_FORMAT_B8G8R8A8_UNORM | krun::DISPLAY_FORMAT_B8G8R8X8_UNORM => Some(MTLPixelFormat::BGRA8Unorm),
        krun::DISPLAY_FORMAT_R8G8B8A8_UNORM | krun::DISPLAY_FORMAT_R8G8B8X8_UNORM => Some(MTLPixelFormat::RGBA8Unorm),
        _ => None,
    }
}

fn descriptor(format: MTLPixelFormat, width: u32, height: u32) -> Retained<MTLTextureDescriptor> {
    // SAFETY: plain constructor; sizes are non-zero, checked by callers.
    let d = unsafe {
        MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
            format,
            width as usize,
            height as usize,
            false,
        )
    };
    d.setStorageMode(MTLStorageMode::Shared);
    d.setUsage(MTLTextureUsage::ShaderRead);
    d
}

impl Display {
    pub fn new(
        displays: &'static Displays,
        presents: Option<&'static Presents>,
        sink: Option<Sink>,
    ) -> anyhow::Result<Display> {
        let device = MTLCreateSystemDefaultDevice().ok_or_else(|| anyhow::anyhow!("no Metal device"))?;
        let queue = device
            .newCommandQueue()
            .ok_or_else(|| anyhow::anyhow!("no Metal command queue"))?;
        Ok(Display {
            displays,
            presents,
            device,
            queue,
            sink,
            scanouts: Vec::new(),
            blobs: HashMap::new(),
            generation: 0,
            convert: None,
        })
    }

    fn convert(&mut self) -> Result<Retained<ProtocolObject<dyn MTLComputePipelineState>>, i32> {
        if let Some(c) = &self.convert {
            return Ok(c.clone());
        }
        let built = self
            .device
            .newLibraryWithSource_options_error(&NSString::from_str(CONVERT), None)
            .and_then(|l| {
                let f = l
                    .newFunctionWithName(&NSString::from_str("convert"))
                    .expect("the library defines convert");
                self.device.newComputePipelineStateWithFunction_error(&f)
            });
        let c = built.map_err(|e| {
            log::error!("RGBA scanouts unsupported: {e}");
            krun::DISPLAY_ERR_INTERNAL
        })?;
        self.convert = Some(c.clone());
        Ok(c)
    }

    fn scanout(&mut self, id: u32) -> Result<&mut Scanout, i32> {
        match self.scanouts.get_mut(id as usize) {
            Some(Some(s)) => Ok(s),
            _ => Err(krun::DISPLAY_ERR_INVALID_SCANOUT_ID),
        }
    }

    fn configure(&mut self, id: u32, width: u32, height: u32, format: u32) -> Result<(), i32> {
        let Some(pixel_format) = guest_format(format).filter(|_| width != 0 && height != 0) else {
            log::warn!("scanout {id}: unsupported {width}x{height} format {format}");
            return Err(krun::DISPLAY_ERR_INVALID_PARAM);
        };
        let rgba = pixel_format == MTLPixelFormat::RGBA8Unorm;
        if let Ok(s) = self.scanout(id)
            && s.width == width
            && s.height == height
        {
            s.rgba = rgba;
            return Ok(());
        }
        let mut ring = Vec::with_capacity(RING);
        for _ in 0..RING {
            let surface = new_surface(width, height).ok_or(krun::DISPLAY_ERR_INTERNAL)?;
            let d = descriptor(MTLPixelFormat::BGRA8Unorm, width, height);
            d.setUsage(MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite);
            let texture = self
                .device
                .newTextureWithDescriptor_iosurface_plane(&d, &surface, 0)
                .ok_or(krun::DISPLAY_ERR_INTERNAL)?;
            ring.push(Slot { surface, texture, seq: 0 });
        }
        self.generation += 1;
        let generation = self.generation;
        if let Some(sink) = &self.sink {
            let ports = std::array::from_fn(|i| ring[i].surface.create_mach_port());
            if let Err(e) = sink.surfaces(id, generation, width, height, ports) {
                log::error!("{e:#}");
            }
        }
        log::info!("scanout {id}: {width}x{height}, generation {generation}");
        if self.scanouts.len() <= id as usize {
            self.scanouts.resize_with(id as usize + 1, || None);
        }
        self.scanouts[id as usize] = Some(Scanout {
            width,
            height,
            generation,
            ring,
            last: None,
            writing: None,
            seq: 0,
            dropped: 0,
            damage: VecDeque::new(),
            dropped_damage: None,
            unsent: None,
            rgba,
        });
        Ok(())
    }

    fn disable(&mut self, id: u32) -> Result<(), i32> {
        // The guest disables scanouts it has not configured yet, at boot.
        let Some(slot) = self.scanouts.get_mut(id as usize) else {
            return Ok(());
        };
        if slot.take().is_some() {
            if let Some(sink) = &self.sink
                && let Err(e) = sink.disabled(id)
            {
                log::error!("{e:#}");
            }
            log::info!("scanout {id}: disabled");
            if let Some(p) = self.presents {
                p.release_now(id);
            }
        }
        Ok(())
    }

    /// Picks a surface the app is not showing and has not been sent yet.
    fn free_slot(s: &Scanout) -> Option<usize> {
        let deadline = Instant::now() + FREE_SURFACE_WAIT;
        loop {
            let free = (0..s.ring.len())
                .map(|k| (s.last.map_or(0, |l| l + 1) + k) % s.ring.len())
                .find(|&i| Some(i) != s.last && !s.ring[i].surface.is_in_use());
            if free.is_some() || Instant::now() >= deadline {
                return free;
            }
            std::thread::sleep(Duration::from_micros(500));
        }
    }

    /// Sends the frame, which changed `damage`, to the app; its sequence
    /// number if it got there.
    fn publish(&mut self, id: u32, index: usize, flush_ns: u64, damage: Region) -> Option<u64> {
        let Ok(s) = self.scanout(id) else { return None };
        s.last = Some(index);
        s.seq += 1;
        let (generation, seq, dropped) = (s.generation, s.seq, s.dropped as u32);
        // The app may show older surfaces wherever it is not told of a
        // change, so a frame it missed adds to the next one's damage.
        let damage = s.unsent.take().map_or(damage, |u| u.union(damage));
        s.unsent = Some(damage);
        let rect = [damage.x0, damage.y0, damage.x1 - damage.x0, damage.y1 - damage.y0];
        let released = self.presents.map_or((0, 0), |p| p.released(id));
        if let Some(sink) = &self.sink {
            match sink.frame(id, generation, index as u32, dropped, seq, flush_ns, rect, released) {
                Ok(true) => {
                    if let Ok(s) = self.scanout(id) {
                        s.unsent = None;
                    }
                    return Some(seq);
                }
                Ok(false) => log::debug!("scanout {id}: app busy, frame {seq} not queued"),
                Err(e) => {
                    // The app is gone; the control socket will stop the guest.
                    log::error!("{e:#}; no longer sending frames");
                    self.sink = None;
                }
            }
        }
        None
    }

    fn alloc_frame(&mut self, id: u32) -> Result<(*mut u8, usize), i32> {
        let s = self.scanout(id)?;
        let Some(index) = Self::free_slot(s) else {
            s.dropped += 1;
            return Err(krun::DISPLAY_ERR_OUT_OF_BUFFERS);
        };
        let surface = &s.ring[index].surface;
        if surface.bytes_per_row() != s.width as usize * 4 {
            // libkrun writes rows back to back.
            log::error!(
                "scanout {id}: surface rows are padded; 2D scanout unsupported at width {}",
                s.width
            );
            return Err(krun::DISPLAY_ERR_INTERNAL);
        }
        // SAFETY: locking a surface we own; no seed wanted.
        unsafe { surface.lock(IOSurfaceLockOptions::empty(), std::ptr::null_mut()) };
        s.writing = Some(index);
        Ok((
            surface.base_address().as_ptr().cast(),
            surface.bytes_per_row() * s.height as usize,
        ))
    }

    fn present_frame(&mut self, id: u32) -> Result<(), i32> {
        let flush_ns = now_ns();
        let s = self.scanout(id)?;
        let index = s.writing.take().ok_or(krun::DISPLAY_ERR_INVALID_PARAM)?;
        // 2D frames (the console) are XRGB with the X byte usually zero,
        // which the window would take as fully transparent. RGBA-ordered
        // ones also swap red and blue.
        let surface = &s.ring[index].surface;
        let pixels = surface.bytes_per_row() / 4 * s.height as usize;
        // SAFETY: the surface is locked since `alloc_frame` and holds
        // `pixels` 4-byte pixels, rows back to back (checked there).
        let px = unsafe { std::slice::from_raw_parts_mut(surface.base_address().as_ptr().cast::<u32>(), pixels) };
        if s.rgba {
            for p in px {
                *p = 0xff00_0000 | (*p & 0xff00) | (*p >> 16 & 0xff) | (*p & 0xff) << 16;
            }
        } else {
            for p in px {
                *p |= 0xff00_0000;
            }
        }
        // SAFETY: unlocking the lock taken in `alloc_frame`.
        unsafe {
            s.ring[index]
                .surface
                .unlock(IOSurfaceLockOptions::empty(), std::ptr::null_mut())
        };
        let full = Region::full(s.width, s.height);
        s.dropped_damage = None;
        s.wrote(index, full);
        self.publish(id, index, flush_ns, full);
        Ok(())
    }

    fn set_cursor(&mut self, id: u32, cursor: Option<&krun::krun_display_cursor>) -> Result<(), i32> {
        let Some(sink) = &self.sink else { return Ok(()) };
        let image = match cursor {
            None => {
                log::debug!("scanout {id}: no cursor");
                None
            }
            Some(c) => {
                let len = c.width as usize * c.height as usize * 4;
                // SAFETY: libkrun passes `height` rows of `width` 4-byte pixels.
                let pixels = unsafe { std::slice::from_raw_parts(c.pixels, len) }.to_vec();
                match c.format {
                    // The guest's cursor plane takes only ARGB, but a dumb
                    // buffer under it is a resource created as XRGB: its
                    // fourth byte is alpha all the same. Made opaque, the
                    // cursor sits on a black square.
                    krun::DISPLAY_FORMAT_B8G8R8A8_UNORM | krun::DISPLAY_FORMAT_B8G8R8X8_UNORM => {}
                    f => {
                        log::warn!("cursor in format {f} is not shown");
                        return Err(krun::DISPLAY_ERR_INVALID_PARAM);
                    }
                }
                log::debug!(
                    "scanout {id}: cursor {}x{} format {}, {} pixels drawn",
                    c.width,
                    c.height,
                    c.format,
                    pixels.as_chunks::<4>().0.iter().filter(|p| p[3] != 0).count()
                );
                Some((c.width, c.height, c.hot_x, c.hot_y, pixels))
            }
        };
        let image = image.as_ref().map(|(w, h, x, y, p)| (*w, *h, *x, *y, p.as_slice()));
        if let Err(e) = sink.cursor(id, image) {
            log::warn!("{e:#}");
        }
        if let Some(c) = cursor {
            self.move_cursor(id, c.x, c.y);
        }
        Ok(())
    }

    /// The guest's position is the top left of the cursor plane, which a
    /// compositor puts left of and above the screen to show the hot spot
    /// of a cursor at its edge: a negative number in an unsigned field.
    fn move_cursor(&mut self, id: u32, x: u32, y: u32) {
        log::trace!("scanout {id}: cursor at {}, {}", x as i32, y as i32);
        let Some(sink) = &self.sink else { return };
        if let Err(e) = sink.cursor_move(id, x as i32, y as i32) {
            log::trace!("{e:#}");
        }
    }

    fn blob_texture(&mut self, b: &krun_display_blob) -> Result<Texture, i32> {
        let format = guest_format(b.format).ok_or(krun::DISPLAY_ERR_INVALID_PARAM)?;
        if let Some(t) = self.blobs.get(&b.resource_id)
            && t.width() == b.width as usize
            && t.height() == b.height as usize
            && t.pixelFormat() == format
        {
            return Ok(t.clone());
        }
        let end = b.offset as u64 + b.stride as u64 * b.height as u64;
        if b.width == 0 || b.height == 0 || (b.stride as u64) < b.width as u64 * 4 || end > b.size {
            return Err(krun::DISPLAY_ERR_INVALID_PARAM);
        }
        let ptr = NonNull::new(b.host_ptr).ok_or(krun::DISPLAY_ERR_INVALID_PARAM)?;
        // SAFETY: libkrun keeps the mapping (page aligned, `size` bytes)
        // until `release_blob`, where this buffer is dropped.
        let buffer = unsafe {
            self.device.newBufferWithBytesNoCopy_length_options_deallocator(
                ptr,
                b.size as usize,
                MTLResourceOptions::StorageModeShared,
                None,
            )
        }
        .ok_or(krun::DISPLAY_ERR_INTERNAL)?;
        let d = descriptor(format, b.width, b.height);
        let texture = buffer
            .newTextureWithDescriptor_offset_bytesPerRow(&d, b.offset as usize, b.stride as usize)
            .ok_or(krun::DISPLAY_ERR_INTERNAL)?;
        self.blobs.insert(b.resource_id, texture.clone());
        Ok(texture)
    }

    /// True when the frame's flush should wait for the app to show it.
    fn present_blob(&mut self, id: u32, b: &krun_display_blob, damage: Option<&krun_rect>) -> Result<bool, i32> {
        let flush_ns = now_ns();
        let source = self.blob_texture(b)?;
        // A blit copies bytes; channels in another order need a shader.
        let convert = match source.pixelFormat() {
            MTLPixelFormat::BGRA8Unorm => None,
            _ => Some(self.convert()?),
        };
        let s = self.scanout(id)?;
        if (s.width, s.height) != (b.width, b.height) {
            return Err(krun::DISPLAY_ERR_INVALID_PARAM);
        }
        let mut changed = Region::damage(damage, s.width, s.height);
        if let Some(d) = s.dropped_damage.take() {
            changed = changed.union(d);
        }
        let Some(index) = Self::free_slot(s) else {
            s.dropped_damage = Some(changed);
            s.dropped += 1;
            if s.dropped.is_power_of_two() {
                log::warn!("scanout {id}: no free surface; {} frames dropped", s.dropped);
            }
            return Ok(false);
        };
        // Only what changed since the surface's frame is copied: a blinking
        // cursor costs a few pixels, not the whole screen.
        let copy = s.stale(index, changed);
        s.wrote(index, changed);
        let target = s.ring[index].texture.clone();
        if !copy.is_empty() {
            let cb = self.queue.commandBuffer().ok_or(krun::DISPLAY_ERR_INTERNAL)?;
            let origin = MTLOrigin { x: copy.x0 as usize, y: copy.y0 as usize, z: 0 };
            let size =
                MTLSize { width: (copy.x1 - copy.x0) as usize, height: (copy.y1 - copy.y0) as usize, depth: 1 };
            if let Some(convert) = convert {
                let enc = cb.computeCommandEncoder().ok_or(krun::DISPLAY_ERR_INTERNAL)?;
                enc.setComputePipelineState(&convert);
                let at = [copy.x0, copy.y0];
                // SAFETY: the kernel's two textures and its origin, which
                // Metal copies before this returns.
                unsafe {
                    enc.setTexture_atIndex(Some(&source), 0);
                    enc.setTexture_atIndex(Some(&target), 1);
                    enc.setBytes_length_atIndex(NonNull::from(&at).cast(), size_of_val(&at), 0);
                }
                // The grid is the region, which lies within both textures.
                enc.dispatchThreads_threadsPerThreadgroup(size, MTLSize { width: 16, height: 16, depth: 1 });
                enc.endEncoding();
            } else {
                let blit = cb.blitCommandEncoder().ok_or(krun::DISPLAY_ERR_INTERNAL)?;
                // SAFETY: same size and format, checked above, and the
                // region lies within both.
                unsafe {
                    blit.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin(
                        &source, 0, 0, origin, size, &target, 0, 0, origin,
                    )
                };
                blit.endEncoding();
            }
            cb.commit();
            // The guest may draw into its buffer again as soon as we return.
            cb.waitUntilCompleted();
        }
        match (self.publish(id, index, flush_ns, changed), self.presents) {
            (Some(seq), Some(p)) => {
                p.pending(id, seq);
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// The backend description to give `krun_set_display_backend`. `self`
    /// must outlive the VM.
    pub fn backend(&'static mut self) -> krun::krun_display_backend {
        krun::krun_display_backend {
            features: krun::DISPLAY_FEATURE_BASIC_FRAMEBUFFER
                | krun::DISPLAY_FEATURE_BLOB_SCANOUT
                | krun::DISPLAY_FEATURE_HOTPLUG
                | krun::DISPLAY_FEATURE_CURSOR
                | if self.presents.is_some() {
                    krun::DISPLAY_FEATURE_PRESENT_FENCE
                } else {
                    0
                },
            create_userdata: self as *mut Display as *const c_void,
            create: Some(create),
            vtable: krun::krun_display_vtable {
                destroy: None,
                disable_scanout: Some(disable_scanout),
                configure_scanout: Some(configure_scanout),
                alloc_frame: Some(alloc_frame),
                present_frame: Some(present_frame),
                present_blob: Some(present_blob),
                release_blob: Some(release_blob),
                get_change_fd: Some(get_change_fd),
                query_display: Some(query_display),
                get_present_fd: Some(get_present_fd),
                take_presented: Some(take_presented),
                set_cursor: Some(set_cursor),
                move_cursor: Some(move_cursor),
            },
        }
    }
}

fn status(r: Result<(), i32>) -> i32 {
    r.err().unwrap_or(0)
}

unsafe fn display<'a>(instance: *mut c_void) -> &'a mut Display {
    // SAFETY: the instance is the `&'static mut Display` from `backend`, and
    // libkrun calls the backend from its GPU worker thread only.
    unsafe { &mut *(instance as *mut Display) }
}

unsafe extern "C" fn create(instance: *mut *mut c_void, userdata: *const c_void, _: *const c_void) -> i32 {
    // SAFETY: libkrun passes a valid out pointer.
    unsafe { *instance = userdata as *mut c_void };
    0
}

unsafe extern "C" fn configure_scanout(
    instance: *mut c_void,
    id: u32,
    _display_width: u32,
    _display_height: u32,
    width: u32,
    height: u32,
    format: u32,
) -> i32 {
    objc2::rc::autoreleasepool(|_| status(unsafe { display(instance) }.configure(id, width, height, format)))
}

unsafe extern "C" fn disable_scanout(instance: *mut c_void, id: u32) -> i32 {
    status(unsafe { display(instance) }.disable(id))
}

unsafe extern "C" fn alloc_frame(instance: *mut c_void, id: u32, buffer: *mut *mut u8, size: *mut usize) -> i32 {
    match unsafe { display(instance) }.alloc_frame(id) {
        Ok((p, n)) => {
            // SAFETY: libkrun passes valid out pointers.
            unsafe {
                *buffer = p;
                *size = n;
            }
            // The frame id is ignored by `present_frame`: one frame per
            // scanout is in flight at a time.
            0
        }
        Err(e) => e,
    }
}

unsafe extern "C" fn present_frame(instance: *mut c_void, id: u32, _frame: u32, _damage: *const krun_rect) -> i32 {
    status(unsafe { display(instance) }.present_frame(id))
}

unsafe extern "C" fn present_blob(
    instance: *mut c_void,
    id: u32,
    blob: *const krun_display_blob,
    damage: *const krun_rect,
) -> i32 {
    // SAFETY: libkrun passes a valid blob description, and a damage
    // rectangle or null.
    let (blob, damage) = unsafe { (&*blob, damage.as_ref()) };
    objc2::rc::autoreleasepool(|_| match unsafe { display(instance) }.present_blob(id, blob, damage) {
        Ok(true) => krun::DISPLAY_PRESENT_PENDING,
        Ok(false) => 0,
        Err(e) => e,
    })
}

unsafe extern "C" fn release_blob(instance: *mut c_void, resource_id: u32) -> i32 {
    unsafe { display(instance) }.blobs.remove(&resource_id);
    0
}

unsafe extern "C" fn get_change_fd(instance: *mut c_void) -> c_int {
    unsafe { display(instance) }.displays.wake_rx.as_raw_fd()
}

unsafe extern "C" fn query_display(instance: *mut c_void, id: u32, mode: *mut krun_display_mode) -> i32 {
    match unsafe { display(instance) }.displays.mode(id) {
        Some(m) => {
            // SAFETY: libkrun passes a valid out pointer.
            unsafe { *mode = m };
            0
        }
        None => krun::DISPLAY_ERR_INVALID_SCANOUT_ID,
    }
}

unsafe extern "C" fn get_present_fd(instance: *mut c_void) -> c_int {
    match unsafe { display(instance) }.presents {
        Some(p) => p.fd(),
        None => krun::DISPLAY_ERR_METHOD_UNSUPPORTED,
    }
}

unsafe extern "C" fn take_presented(instance: *mut c_void, scanouts: *mut u32) -> i32 {
    let shown = unsafe { display(instance) }.presents.map_or(0, |p| p.take());
    // SAFETY: libkrun passes a valid out pointer.
    unsafe { *scanouts = shown };
    0
}

unsafe extern "C" fn set_cursor(instance: *mut c_void, id: u32, cursor: *const krun::krun_display_cursor) -> i32 {
    // SAFETY: libkrun passes NULL or a cursor valid for the call.
    status(unsafe { display(instance) }.set_cursor(id, unsafe { cursor.as_ref() }))
}

unsafe extern "C" fn move_cursor(instance: *mut c_void, id: u32, x: u32, y: u32) -> i32 {
    // SAFETY: as in `display`.
    unsafe { display(instance) }.move_cursor(id, x, y);
    0
}

#[cfg(test)]
mod damage_tests {
    use super::*;

    fn r(x0: u32, y0: u32, x1: u32, y1: u32) -> Region {
        Region { x0, y0, x1, y1 }
    }

    #[test]
    fn clips_and_defaults_to_full() {
        assert_eq!(Region::damage(None, 100, 50), r(0, 0, 100, 50));
        let k = krun_rect { x: 90, y: 40, width: 20, height: 20 };
        assert_eq!(Region::damage(Some(&k), 100, 50), r(90, 40, 100, 50));
        assert!(Region::damage(Some(&krun_rect { x: 0, y: 0, width: 0, height: 0 }), 100, 50).is_empty());
    }

    #[test]
    fn copies_everything_since_the_surface_s_frame() {
        let full = r(0, 0, 100, 100);
        let h: VecDeque<_> = [(1, full), (2, r(0, 0, 10, 10)), (3, r(50, 50, 60, 60))].into();
        let next = r(20, 20, 30, 30);
        // Never written: all of it.
        assert_eq!(stale(0, 3, &h, full, next), full);
        // Holds frame 1: frames 2, 3 and the next.
        assert_eq!(stale(1, 3, &h, full, next), r(0, 0, 60, 60));
        // Holds frame 2: frame 3 and the next.
        assert_eq!(stale(2, 3, &h, full, next), r(20, 20, 60, 60));
        // Holds the newest: only the next.
        assert_eq!(stale(3, 3, &h, full, next), next);
    }

    #[test]
    fn falls_back_to_full_past_the_history() {
        let full = r(0, 0, 100, 100);
        let h: VecDeque<_> = [(5, r(0, 0, 1, 1)), (6, r(0, 0, 1, 1))].into();
        assert_eq!(stale(3, 6, &h, full, r(0, 0, 1, 1)), full);
        assert_eq!(stale(4, 6, &h, full, r(0, 0, 1, 1)), r(0, 0, 1, 1));
    }
}
