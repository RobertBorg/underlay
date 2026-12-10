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
//!   u64 seq, u64 flush_ns, u32 x, u32 y, u32 width, u32 height,
//!   u64 released_ns, u32 released_why, u32 reserved`.
//!   `dropped` counts the guest's frames on this scanout that never got a
//!   surface; `flush_ns` is when the guest's flush reached `underlayd`, on
//!   the `CLOCK_UPTIME_RAW` clock (the clock of `mach_absolute_time` and
//!   Core Animation, in nanoseconds). The rectangle, in the scanout's
//!   pixels, holds everything that changed since the last frame sent: the
//!   surface holds the whole frame, so the app may keep showing older
//!   surfaces outside it. The first frame of a generation is to be shown
//!   whole. `released_ns` is when the flush before this one was let go,
//!   which is when the guest could start on this frame, and
//!   `released_why` how (1 on the vsync timeline, 2 on the app's report,
//!   3 at the deadline, 4 with nothing to show it; 0 when unpaced): they
//!   say whose time a late frame took.
//! - `DISABLED`: `u32 scanout`. The guest turned the scanout off.
//! - `CURSOR`: `u32 scanout, u32 width, u32 height, u32 hot_x, u32 hot_y`,
//!   then [`CURSOR_MAX`]² pixels of 4 bytes, of which the first `height`
//!   rows of `width` pixels (no padding) are the image: BGRA, alpha
//!   premultiplied, in the scanout's pixels. `width` 0 hides the cursor.
//!   The app shows it as the host's cursor over that scanout, or, while
//!   the guest owns the pointer, draws it where [`CURSOR_MOVE`] says.
//! - `CURSOR_MOVE`: `u32 scanout, i32 x, i32 y`: where the guest put the
//!   top left of its cursor image, in the scanout's pixels. Sent after
//!   every `CURSOR` and whenever the guest moves the cursor.

/// IOSurfaces per scanout: the newest, one the app may still show parts of,
/// one WindowServer has not let go of yet, and one to draw the next frame
/// into.
pub const RING: usize = 4;

pub const SURFACES: i32 = 0x5501;
pub const FRAME: i32 = 0x5502;
pub const DISABLED: i32 = 0x5503;
pub const CURSOR: i32 = 0x5504;
pub const CURSOR_MOVE: i32 = 0x5505;

/// The largest cursor side, in pixels; larger images are cropped.
pub const CURSOR_MAX: usize = 64;
