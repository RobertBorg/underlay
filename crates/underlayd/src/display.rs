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
use objc2_metal::{
    MTLBlitCommandEncoder, MTLBuffer, MTLCommandBuffer, MTLCommandEncoder, MTLCommandQueue,
    MTLCreateSystemDefaultDevice, MTLDevice, MTLPixelFormat, MTLResourceOptions, MTLStorageMode, MTLTexture,
    MTLTextureDescriptor, MTLTextureUsage,
};
use std::collections::HashMap;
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

/// 'BGRA', the only layout the guest is offered.
const PIXEL_FORMAT_BGRA: i32 = 0x42475241;
/// How long to wait for the app to let go of a surface before dropping a frame.
const FREE_SURFACE_WAIT: Duration = Duration::from_millis(12);
const ROW_ALIGN: usize = 64;

struct Slot {
    surface: CFRetained<IOSurfaceRef>,
    texture: Texture,
}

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
        })
    }

    fn scanout(&mut self, id: u32) -> Result<&mut Scanout, i32> {
        match self.scanouts.get_mut(id as usize) {
            Some(Some(s)) => Ok(s),
            _ => Err(krun::DISPLAY_ERR_INVALID_SCANOUT_ID),
        }
    }

    fn configure(&mut self, id: u32, width: u32, height: u32, format: u32) -> Result<(), i32> {
        if guest_format(format).is_none() || width == 0 || height == 0 {
            log::warn!("scanout {id}: unsupported {width}x{height} format {format}");
            return Err(krun::DISPLAY_ERR_INVALID_PARAM);
        }
        if let Ok(s) = self.scanout(id)
            && s.width == width
            && s.height == height
        {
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
            ring.push(Slot { surface, texture });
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

    /// Sends the frame to the app; its sequence number if it got there.
    fn publish(&mut self, id: u32, index: usize, flush_ns: u64) -> Option<u64> {
        let Ok(s) = self.scanout(id) else { return None };
        s.last = Some(index);
        s.seq += 1;
        let (generation, seq, dropped) = (s.generation, s.seq, s.dropped as u32);
        if let Some(sink) = &self.sink {
            match sink.frame(id, generation, index as u32, dropped, seq, flush_ns) {
                Ok(true) => return Some(seq),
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
        // which the window would take as fully transparent.
        let surface = &s.ring[index].surface;
        let pixels = surface.bytes_per_row() / 4 * s.height as usize;
        // SAFETY: the surface is locked since `alloc_frame` and holds
        // `pixels` 4-byte pixels, rows back to back (checked there).
        let px = unsafe { std::slice::from_raw_parts_mut(surface.base_address().as_ptr().cast::<u32>(), pixels) };
        for p in px {
            *p |= 0xff00_0000;
        }
        // SAFETY: unlocking the lock taken in `alloc_frame`.
        unsafe {
            s.ring[index]
                .surface
                .unlock(IOSurfaceLockOptions::empty(), std::ptr::null_mut())
        };
        self.publish(id, index, flush_ns);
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
                let mut pixels = unsafe { std::slice::from_raw_parts(c.pixels, len) }.to_vec();
                match c.format {
                    krun::DISPLAY_FORMAT_B8G8R8A8_UNORM => {}
                    krun::DISPLAY_FORMAT_B8G8R8X8_UNORM => {
                        pixels.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p[3] = 0xff)
                    }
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
    fn present_blob(&mut self, id: u32, b: &krun_display_blob) -> Result<bool, i32> {
        let flush_ns = now_ns();
        let source = self.blob_texture(b)?;
        let s = self.scanout(id)?;
        if (s.width, s.height) != (b.width, b.height) {
            return Err(krun::DISPLAY_ERR_INVALID_PARAM);
        }
        let Some(index) = Self::free_slot(s) else {
            s.dropped += 1;
            if s.dropped.is_power_of_two() {
                log::warn!("scanout {id}: no free surface; {} frames dropped", s.dropped);
            }
            return Ok(false);
        };
        let target = s.ring[index].texture.clone();
        let cb = self.queue.commandBuffer().ok_or(krun::DISPLAY_ERR_INTERNAL)?;
        let blit = cb.blitCommandEncoder().ok_or(krun::DISPLAY_ERR_INTERNAL)?;
        // SAFETY: same size and format, checked above.
        unsafe { blit.copyFromTexture_toTexture(&source, &target) };
        blit.endEncoding();
        cb.commit();
        // The guest may draw into its buffer again as soon as we return.
        cb.waitUntilCompleted();
        match (self.publish(id, index, flush_ns), self.presents) {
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
    _damage: *const krun_rect,
) -> i32 {
    // SAFETY: libkrun passes a valid blob description.
    let blob = unsafe { &*blob };
    objc2::rc::autoreleasepool(|_| match unsafe { display(instance) }.present_blob(id, blob) {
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
