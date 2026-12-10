//! The display channel to the app: Mach messages to the service the app
//! checked in, laid out as `underlay_proto::display` describes.

use anyhow::{Context, Result, bail};
use mach2::bootstrap::{bootstrap_look_up, bootstrap_port};
use mach2::kern_return::KERN_SUCCESS;
use mach2::mach_port::mach_port_deallocate;
use mach2::message::*;
use mach2::port::{MACH_PORT_NULL, mach_port_t};
use mach2::traps::mach_task_self;
use std::ffi::CString;
use underlay_proto::display::{CURSOR, CURSOR_MAX, CURSOR_MOVE, DISABLED, FRAME, RING, SURFACES};

#[repr(C)]
struct SurfacesMsg {
    header: mach_msg_header_t,
    body: mach_msg_body_t,
    ports: [mach_msg_port_descriptor_t; RING],
    scanout: u32,
    generation: u32,
    width: u32,
    height: u32,
}

#[repr(C)]
struct FrameMsg {
    header: mach_msg_header_t,
    scanout: u32,
    generation: u32,
    index: u32,
    dropped: u32,
    seq: u64,
    flush_ns: u64,
    damage: [u32; 4],
    released_ns: u64,
    released_why: u32,
    reserved: u32,
}

#[repr(C)]
struct DisabledMsg {
    header: mach_msg_header_t,
    scanout: u32,
}

#[repr(C)]
struct CursorMsg {
    header: mach_msg_header_t,
    scanout: u32,
    width: u32,
    height: u32,
    hot_x: u32,
    hot_y: u32,
    pixels: [u8; CURSOR_MAX * CURSOR_MAX * 4],
}

#[repr(C)]
struct CursorMoveMsg {
    header: mach_msg_header_t,
    scanout: u32,
    x: i32,
    y: i32,
}

/// Surfaces must arrive; a frame that cannot be queued within this is
/// superseded by the next one anyway.
const SURFACES_TIMEOUT_MS: u32 = 1000;
const FRAME_TIMEOUT_MS: u32 = 2;

pub struct Sink {
    port: mach_port_t,
}

fn header(port: mach_port_t, id: i32, size: usize, complex: bool) -> mach_msg_header_t {
    let mut bits = MACH_MSGH_BITS(MACH_MSG_TYPE_COPY_SEND, 0);
    if complex {
        bits |= MACH_MSGH_BITS_COMPLEX;
    }
    mach_msg_header_t {
        msgh_bits: bits,
        msgh_size: size as mach_msg_size_t,
        msgh_remote_port: port,
        msgh_local_port: MACH_PORT_NULL,
        msgh_voucher_port: MACH_PORT_NULL,
        msgh_id: id,
    }
}

impl Sink {
    /// Looks up the service the app checked in.
    pub fn look_up(name: &str) -> Result<Sink> {
        let c = CString::new(name)?;
        let mut port = MACH_PORT_NULL;
        // SAFETY: valid C string and out pointer.
        let kr = unsafe { bootstrap_look_up(bootstrap_port, c.as_ptr(), &mut port) };
        if kr != KERN_SUCCESS {
            bail!("bootstrap_look_up({name}) failed: {kr:#x}");
        }
        Ok(Sink { port })
    }

    fn send<T>(&self, msg: &mut T, timeout_ms: u32) -> Result<(), mach_msg_return_t> {
        // SAFETY: `msg` is a complete message of size_of::<T>() bytes
        // starting with its header.
        let kr = unsafe {
            mach_msg(
                (msg as *mut T).cast(),
                MACH_SEND_MSG | MACH_SEND_TIMEOUT,
                size_of::<T>() as mach_msg_size_t,
                0,
                MACH_PORT_NULL,
                timeout_ms,
                MACH_PORT_NULL,
            )
        };
        if kr == MACH_MSG_SUCCESS { Ok(()) } else { Err(kr) }
    }

    /// Announces a scanout's surfaces. Takes the send rights in `ports`.
    pub fn surfaces(
        &self,
        scanout: u32,
        generation: u32,
        width: u32,
        height: u32,
        ports: [mach_port_t; RING],
    ) -> Result<()> {
        let mut msg = SurfacesMsg {
            header: header(self.port, SURFACES, size_of::<SurfacesMsg>(), true),
            body: mach_msg_body_t {
                msgh_descriptor_count: RING as u32,
            },
            ports: ports.map(|p| mach_msg_port_descriptor_t::new(p, MACH_MSG_TYPE_MOVE_SEND)),
            scanout,
            generation,
            width,
            height,
        };
        self.send(&mut msg, SURFACES_TIMEOUT_MS).map_err(|kr| {
            // A message that was not sent leaves its rights with us.
            for p in ports {
                // SAFETY: we own these send rights.
                unsafe { mach_port_deallocate(mach_task_self(), p) };
            }
            anyhow::anyhow!("sending scanout {scanout}'s surfaces: {kr:#x}")
        })
    }

    /// Says which surface holds the newest frame. False if it was dropped.
    pub fn frame(
        &self,
        scanout: u32,
        generation: u32,
        index: u32,
        dropped: u32,
        seq: u64,
        flush_ns: u64,
        damage: [u32; 4],
        released: (u64, u32),
    ) -> Result<bool> {
        let mut msg = FrameMsg {
            header: header(self.port, FRAME, size_of::<FrameMsg>(), false),
            scanout,
            generation,
            index,
            dropped,
            seq,
            flush_ns,
            damage,
            released_ns: released.0,
            released_why: released.1,
            reserved: 0,
        };
        match self.send(&mut msg, FRAME_TIMEOUT_MS) {
            Ok(()) => Ok(true),
            Err(MACH_SEND_TIMED_OUT) => Ok(false),
            Err(kr) => Err(anyhow::anyhow!("sending a frame: {kr:#x}")),
        }
    }

    pub fn disabled(&self, scanout: u32) -> Result<()> {
        let mut msg = DisabledMsg {
            header: header(self.port, DISABLED, size_of::<DisabledMsg>(), false),
            scanout,
        };
        self.send(&mut msg, SURFACES_TIMEOUT_MS)
            .map_err(|kr| anyhow::anyhow!("sending scanout {scanout} disabled: {kr:#x}"))
            .context("display channel")
    }

    /// Sets the scanout's cursor from `rows` of BGRA pixels, or hides it.
    pub fn cursor(&self, scanout: u32, image: Option<(u32, u32, u32, u32, &[u8])>) -> Result<()> {
        let mut msg = Box::new(CursorMsg {
            header: header(self.port, CURSOR, size_of::<CursorMsg>(), false),
            scanout,
            width: 0,
            height: 0,
            hot_x: 0,
            hot_y: 0,
            pixels: [0; CURSOR_MAX * CURSOR_MAX * 4],
        });
        if let Some((width, height, hot_x, hot_y, pixels)) = image {
            let (w, h) = (width.min(CURSOR_MAX as u32), height.min(CURSOR_MAX as u32));
            for y in 0..h as usize {
                let src = &pixels[y * width as usize * 4..][..w as usize * 4];
                msg.pixels[y * w as usize * 4..][..w as usize * 4].copy_from_slice(src);
            }
            (msg.width, msg.height, msg.hot_x, msg.hot_y) = (w, h, hot_x.min(w - 1), hot_y.min(h - 1));
        }
        self.send(&mut *msg, SURFACES_TIMEOUT_MS)
            .map_err(|kr| anyhow::anyhow!("sending scanout {scanout}'s cursor: {kr:#x}"))
    }

    /// Where the guest put its cursor. A move the app cannot take at once
    /// is dropped: the next one supersedes it.
    pub fn cursor_move(&self, scanout: u32, x: i32, y: i32) -> Result<()> {
        let mut msg = CursorMoveMsg {
            header: header(self.port, CURSOR_MOVE, size_of::<CursorMoveMsg>(), false),
            scanout,
            x,
            y,
        };
        self.send(&mut msg, FRAME_TIMEOUT_MS)
            .map_err(|kr| anyhow::anyhow!("sending scanout {scanout}'s cursor position: {kr:#x}"))
    }
}
