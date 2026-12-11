//! The parts of libkrun's C API (`libkrun.h`, `libkrun_display.h`,
//! `libkrun_input.h`) that `underlayd` uses, as patched in `patches/libkrun`.
#![allow(non_camel_case_types)]

use std::ffi::{CStr, c_char, c_int, c_void};

pub const VIRGLRENDERER_THREAD_SYNC: u32 = 1 << 1;
pub const VIRGLRENDERER_VENUS: u32 = 1 << 6;
pub const VIRGLRENDERER_NO_VIRGL: u32 = 1 << 7;
pub const VIRGLRENDERER_USE_ASYNC_FENCE_CB: u32 = 1 << 8;
pub const VIRGLRENDERER_RENDER_SERVER: u32 = 1 << 9;

pub const KERNEL_FORMAT_RAW: u32 = 0;

pub const NET_FLAG_VFKIT: u32 = 1 << 0;
pub const COMPAT_NET_FEATURES: u32 =
    (1 << 0) | (1 << 1) | (1 << 7) | (1 << 8) | (1 << 10) | (1 << 11) | (1 << 12) | (1 << 14);

pub const DISPLAY_FEATURE_BASIC_FRAMEBUFFER: u64 = 1;
pub const DISPLAY_FEATURE_BLOB_SCANOUT: u64 = 2;
pub const DISPLAY_FEATURE_HOTPLUG: u64 = 4;
pub const DISPLAY_FEATURE_PRESENT_FENCE: u64 = 8;
pub const DISPLAY_FEATURE_CURSOR: u64 = 16;
pub const DISPLAY_PRESENT_PENDING: i32 = 1;

pub const DISPLAY_ERR_INTERNAL: i32 = -1;
pub const DISPLAY_ERR_METHOD_UNSUPPORTED: i32 = -2;
pub const DISPLAY_ERR_INVALID_SCANOUT_ID: i32 = -3;
pub const DISPLAY_ERR_INVALID_PARAM: i32 = -4;
pub const DISPLAY_ERR_OUT_OF_BUFFERS: i32 = -5;

pub const DISPLAY_FORMAT_B8G8R8A8_UNORM: u32 = 1;
pub const DISPLAY_FORMAT_B8G8R8X8_UNORM: u32 = 2;
pub const DISPLAY_FORMAT_R8G8B8A8_UNORM: u32 = 67;
pub const DISPLAY_FORMAT_R8G8B8X8_UNORM: u32 = 134;

pub const INPUT_ERR_INVALID_PARAM: i32 = -4;
pub const INPUT_CONFIG_FEATURE_QUERY: u64 = 1;
pub const INPUT_EVENT_PROVIDER_FEATURE_QUEUE: u64 = 1;

pub type create_fn = unsafe extern "C" fn(*mut *mut c_void, *const c_void, *const c_void) -> i32;
pub type destroy_fn = unsafe extern "C" fn(*mut c_void) -> i32;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct krun_rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct krun_display_cursor {
    pub width: u32,
    pub height: u32,
    pub format: u32,
    pub hot_x: u32,
    pub hot_y: u32,
    pub x: u32,
    pub y: u32,
    pub reserved: u32,
    pub pixels: *const u8,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct krun_display_blob {
    pub resource_id: u32,
    pub format: u32,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub offset: u32,
    pub host_ptr: *mut c_void,
    pub size: u64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct krun_display_mode {
    pub enabled: u32,
    pub width: u32,
    pub height: u32,
    pub refresh_rate: u32,
    pub width_mm: u16,
    pub height_mm: u16,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Default)]
pub struct krun_display_vtable {
    pub destroy: Option<destroy_fn>,
    pub disable_scanout: Option<unsafe extern "C" fn(*mut c_void, u32) -> i32>,
    pub configure_scanout: Option<unsafe extern "C" fn(*mut c_void, u32, u32, u32, u32, u32, u32) -> i32>,
    pub alloc_frame: Option<unsafe extern "C" fn(*mut c_void, u32, *mut *mut u8, *mut usize) -> i32>,
    pub present_frame: Option<unsafe extern "C" fn(*mut c_void, u32, u32, *const krun_rect) -> i32>,
    pub present_blob: Option<unsafe extern "C" fn(*mut c_void, u32, *const krun_display_blob, *const krun_rect) -> i32>,
    pub release_blob: Option<unsafe extern "C" fn(*mut c_void, u32) -> i32>,
    pub get_change_fd: Option<unsafe extern "C" fn(*mut c_void) -> c_int>,
    pub query_display: Option<unsafe extern "C" fn(*mut c_void, u32, *mut krun_display_mode) -> i32>,
    pub get_present_fd: Option<unsafe extern "C" fn(*mut c_void) -> c_int>,
    pub take_presented: Option<unsafe extern "C" fn(*mut c_void, *mut u32) -> i32>,
    pub set_cursor: Option<unsafe extern "C" fn(*mut c_void, u32, *const krun_display_cursor) -> i32>,
    pub move_cursor: Option<unsafe extern "C" fn(*mut c_void, u32, u32, u32) -> i32>,
}

#[repr(C)]
pub struct krun_display_backend {
    pub features: u64,
    pub create_userdata: *const c_void,
    pub create: Option<create_fn>,
    pub vtable: krun_display_vtable,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct krun_input_event {
    pub kind: u16,
    pub code: u16,
    pub value: u32,
}

#[repr(C)]
pub struct krun_input_device_ids {
    pub bustype: u16,
    pub vendor: u16,
    pub product: u16,
    pub version: u16,
}

#[repr(C)]
pub struct krun_input_absinfo {
    pub min: u32,
    pub max: u32,
    pub fuzz: u32,
    pub flat: u32,
    pub res: u32,
}

#[repr(C)]
#[derive(Default)]
pub struct krun_input_config_vtable {
    pub destroy: Option<destroy_fn>,
    pub query_device_name: Option<unsafe extern "C" fn(*mut c_void, *mut u8, usize) -> i32>,
    pub query_serial_name: Option<unsafe extern "C" fn(*mut c_void, *mut u8, usize) -> i32>,
    pub query_device_ids: Option<unsafe extern "C" fn(*mut c_void, *mut krun_input_device_ids) -> i32>,
    pub query_event_capabilities: Option<unsafe extern "C" fn(*mut c_void, u8, *mut u8, usize) -> i32>,
    pub query_abs_info: Option<unsafe extern "C" fn(*mut c_void, u8, *mut krun_input_absinfo) -> i32>,
    pub query_properties: Option<unsafe extern "C" fn(*mut c_void, *mut u8, usize) -> i32>,
}

#[repr(C)]
pub struct krun_input_config {
    pub features: u64,
    pub create_userdata: *const c_void,
    pub create: Option<create_fn>,
    pub vtable: krun_input_config_vtable,
}

#[repr(C)]
#[derive(Default)]
pub struct krun_input_event_provider_vtable {
    pub destroy: Option<destroy_fn>,
    pub get_ready_efd: Option<unsafe extern "C" fn(*mut c_void) -> c_int>,
    pub next_event: Option<unsafe extern "C" fn(*mut c_void, *mut krun_input_event) -> i32>,
}

#[repr(C)]
pub struct krun_input_event_provider {
    pub features: u64,
    pub create_userdata: *const c_void,
    pub create: Option<create_fn>,
    pub vtable: krun_input_event_provider_vtable,
}

unsafe extern "C" {
    pub fn krun_set_log_level(level: u32) -> i32;
    pub fn krun_create_ctx() -> i32;
    pub fn krun_set_vm_config(ctx: u32, vcpus: u8, ram_mib: u32) -> i32;
    pub fn krun_set_gpu_options2(ctx: u32, virgl_flags: u32, shm_size: u64) -> i32;
    pub fn krun_add_display(ctx: u32, width: u32, height: u32) -> i32;
    pub fn krun_display_set_refresh_rate(ctx: u32, display: u32, hz: u32) -> i32;
    pub fn krun_set_display_backend(ctx: u32, backend: *const c_void, size: usize) -> i32;
    pub fn krun_add_input_device(
        ctx: u32,
        config: *const krun_input_config,
        config_size: usize,
        events: *const krun_input_event_provider,
        events_size: usize,
    ) -> i32;
    pub fn krun_add_disk(ctx: u32, id: *const c_char, path: *const c_char, read_only: bool) -> i32;
    pub fn krun_add_vsock_port(ctx: u32, port: u32, path: *const c_char) -> i32;
    pub fn krun_add_vsock_port2(ctx: u32, port: u32, path: *const c_char, listen: bool) -> i32;
    pub fn krun_set_snd_device(ctx: u32, enable: bool) -> i32;
    pub fn krun_add_net_unixgram(
        ctx: u32,
        path: *const c_char,
        fd: c_int,
        mac: *mut u8,
        features: u32,
        flags: u32,
    ) -> i32;
    pub fn krun_set_virtiofs_simplified_owner(uid: u32, gid: u32) -> i32;
    pub fn krun_add_virtiofs4(
        ctx: u32,
        tag: *const c_char,
        path: *const c_char,
        shm_size: u64,
        read_only: bool,
        semantics: u32,
    ) -> i32;
    pub fn krun_set_reset_exit_code(ctx: u32, code: u8) -> i32;
    pub fn krun_set_kernel(
        ctx: u32,
        path: *const c_char,
        format: u32,
        initramfs: *const c_char,
        cmdline: *const c_char,
    ) -> i32;
    pub fn krun_set_console_output(ctx: u32, path: *const c_char) -> i32;
    pub fn krun_get_shutdown_eventfd(ctx: u32) -> i32;
    pub fn krun_start_enter(ctx: u32) -> i32;
}

/// Turns a negative errno from libkrun into an error naming the call.
pub fn check(what: &str, ret: i32) -> anyhow::Result<i32> {
    if ret < 0 {
        anyhow::bail!("{what}: {}", std::io::Error::from_raw_os_error(-ret));
    }
    Ok(ret)
}

/// Copies `s` into a C name buffer of `len` bytes, returning the length.
///
/// # Safety
/// `buf` must be valid for `len` bytes of writes.
pub unsafe fn write_name(s: &CStr, buf: *mut u8, len: usize) -> i32 {
    let b = s.to_bytes();
    let n = b.len().min(len);
    // SAFETY: the caller vouches for `buf`; `n` is at most `len`.
    unsafe { std::ptr::copy_nonoverlapping(b.as_ptr(), buf, n) };
    n as i32
}

/// libkrun.h: ownership is whoever asks, permissions the host's.
pub const KRUN_SEMANTICS_LINUX_SIMPLIFIED: u32 = 1;
