//! Mach messages on the display channel, `underlayd` to the app.
//!
//! Each scanout has a ring of [`RING`] IOSurfaces. `underlayd` announces a
//! ring with [`SURFACES`] whenever a scanout is (re)configured, which starts
//! a new generation; [`FRAME`] then names which surface of that generation
//! holds the newest frame. The app shows a surface by making it a layer's
//! contents and must drop a generation's surfaces when the next one is
//! announced. `underlayd` only draws into a surface nobody is using
//! (`IOSurfaceIsInUse`), so the app needs no locking.
//!
//! Layouts after the `mach_msg_header_t` (24 bytes):
//!
//! - `SURFACES`: complex. `mach_msg_body_t` (4) with [`RING`] port
//!   descriptors (12 each, `MACH_MSG_TYPE_MOVE_SEND` of
//!   `IOSurfaceCreateMachPort`), then `u32 scanout, u32 generation,
//!   u32 width, u32 height`.
//! - `FRAME`: `u32 scanout, u32 generation, u32 index, u32 dropped,
//!   u64 seq, u64 flush_ns`. `dropped` counts the guest's frames on this
//!   scanout that never got a surface; `flush_ns` is when the guest's flush
//!   reached `underlayd`, on the `CLOCK_UPTIME_RAW` clock (the clock of
//!   `mach_absolute_time` and Core Animation, in nanoseconds).
//! - `DISABLED`: `u32 scanout`. The guest turned the scanout off.

/// IOSurfaces per scanout.
pub const RING: usize = 3;

pub const SURFACES: i32 = 0x5501;
pub const FRAME: i32 = 0x5502;
pub const DISABLED: i32 = 0x5503;
