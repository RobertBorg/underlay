//! Input devices the guest sees as virtio-input, fed by the app over the
//! control socket with evdev events already translated from macOS.

use crate::krun::{self, krun_input_absinfo, krun_input_device_ids, krun_input_event};
use anyhow::Result;
use std::collections::VecDeque;
use std::ffi::{CString, c_int, c_void};
use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::Mutex;
use underlay_proto::{ABS_MAX, Device, Event};

const EV_KEY: u8 = 0x01;
const EV_REL: u8 = 0x02;
const EV_ABS: u8 = 0x03;

const KEY_MAX: u16 = 0x2ff;
const BTN_MISC: u16 = 0x100;
const KEY_OK: u16 = 0x160;
const BTN_TRIGGER_HAPPY: u16 = 0x2c0;
const BTN_TRIGGER_HAPPY40: u16 = 0x2e7;
const BTN_LEFT: u16 = 0x110;
const BTN_EXTRA: u16 = 0x114;
const REL_HWHEEL: u16 = 0x06;
const REL_WHEEL: u16 = 0x08;
const REL_WHEEL_HI_RES: u16 = 0x0b;
const REL_HWHEEL_HI_RES: u16 = 0x0c;
const ABS_X: u8 = 0x00;
const ABS_Y: u8 = 0x01;

/// Events queued beyond this are dropped: the guest is not reading.
const QUEUE_MAX: usize = 8192;

pub struct InputDevice {
    device: Device,
    queue: Mutex<VecDeque<Event>>,
    // libkrun polls the read end; a byte on it means "events queued".
    ready_rx: OwnedFd,
    ready_tx: OwnedFd,
}

impl InputDevice {
    fn new(device: Device) -> Result<InputDevice> {
        let mut fds = [0; 2];
        // SAFETY: `fds` has room for the two descriptors pipe() writes.
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        for fd in fds {
            // SAFETY: plain fcntl on descriptors we just created.
            unsafe {
                libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK);
                libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
            }
        }
        // SAFETY: pipe() gave us these two descriptors to own.
        let (ready_rx, ready_tx) = unsafe {
            use std::os::fd::FromRawFd;
            (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1]))
        };
        Ok(InputDevice {
            device,
            queue: Mutex::new(VecDeque::new()),
            ready_rx,
            ready_tx,
        })
    }

    /// Queues a batch of events for the guest and wakes libkrun.
    pub fn push(&self, events: &[Event]) {
        {
            let mut q = self.queue.lock().unwrap();
            if q.len() + events.len() > QUEUE_MAX {
                log::warn!(
                    "{:?}: guest is not reading input; dropping {} events",
                    self.device,
                    events.len()
                );
                return;
            }
            q.extend(events.iter().copied());
        }
        // SAFETY: a one-byte write to our own non-blocking pipe. A full pipe
        // already means "ready", so EAGAIN is fine.
        unsafe { libc::write(self.ready_tx.as_raw_fd(), [1u8].as_ptr().cast(), 1) };
    }

    fn name(&self) -> CString {
        match self.device {
            Device::Keyboard => c"Underlay Keyboard".to_owned(),
            Device::Pointer(n) => CString::new(format!("Underlay Pointer {n}")).unwrap(),
        }
    }

    fn capabilities(&self, kind: u8, bits: &mut [u8]) {
        let mut set = |bit: u16| {
            if let Some(b) = bits.get_mut(bit as usize / 8) {
                *b |= 1 << (bit % 8);
            }
        };
        match (self.device, kind) {
            (Device::Keyboard, EV_KEY) => {
                // Every key, but no buttons: a button would make the guest
                // take the keyboard for a pointer or a joystick.
                (1..BTN_MISC)
                    .chain(KEY_OK..BTN_TRIGGER_HAPPY)
                    .chain(BTN_TRIGGER_HAPPY40 + 1..=KEY_MAX)
                    .for_each(&mut set);
            }
            (Device::Pointer(_), EV_KEY) => (BTN_LEFT..=BTN_EXTRA).for_each(&mut set),
            (Device::Pointer(_), EV_REL) => [REL_HWHEEL, REL_WHEEL, REL_WHEEL_HI_RES, REL_HWHEEL_HI_RES]
                .into_iter()
                .for_each(&mut set),
            (Device::Pointer(_), EV_ABS) => [ABS_X, ABS_Y].into_iter().for_each(|a| set(a as u16)),
            _ => {}
        }
    }
}

/// The devices, in [`Device`] order. Lives for the whole process.
pub struct Inputs {
    devices: Vec<InputDevice>,
}

impl Inputs {
    pub fn get(&self, device: Device) -> Option<&InputDevice> {
        self.devices.get(device.to_u8() as usize)
    }
}

unsafe fn dev<'a>(instance: *mut c_void) -> &'a InputDevice {
    // SAFETY: every instance libkrun hands back is the `&InputDevice` we gave
    // it as userdata, and the devices live as long as the process.
    unsafe { &*(instance as *const InputDevice) }
}

unsafe extern "C" fn create(instance: *mut *mut c_void, userdata: *const c_void, _: *const c_void) -> i32 {
    // SAFETY: libkrun passes a valid out pointer.
    unsafe { *instance = userdata as *mut c_void };
    0
}

unsafe extern "C" fn device_name(instance: *mut c_void, buf: *mut u8, len: usize) -> i32 {
    // SAFETY: libkrun's buffer is `len` bytes long.
    unsafe { krun::write_name(&dev(instance).name(), buf, len) }
}

unsafe extern "C" fn serial_name(_: *mut c_void, _: *mut u8, _: usize) -> i32 {
    0
}

unsafe extern "C" fn device_ids(instance: *mut c_void, ids: *mut krun_input_device_ids) -> i32 {
    // SAFETY: as in `dev`; `ids` is a valid out pointer.
    let d = unsafe { dev(instance) };
    // virtio's PCI vendor, with a product per device.
    let product = 0x0100 + d.device.to_u8() as u16;
    unsafe {
        *ids = krun_input_device_ids {
            bustype: 0x06,
            vendor: 0x1af4,
            product,
            version: 1,
        }
    };
    0
}

unsafe extern "C" fn event_capabilities(instance: *mut c_void, kind: u8, buf: *mut u8, len: usize) -> i32 {
    // SAFETY: libkrun's bitmap buffer is `len` bytes long.
    let bits = unsafe { std::slice::from_raw_parts_mut(buf, len) };
    bits.fill(0);
    unsafe { dev(instance) }.capabilities(kind, bits);
    bits.iter().rposition(|&b| b != 0).map_or(0, |i| i as i32 + 1)
}

unsafe extern "C" fn abs_info(instance: *mut c_void, axis: u8, info: *mut krun_input_absinfo) -> i32 {
    // SAFETY: as in `dev`.
    if unsafe { dev(instance) }.device == Device::Keyboard || axis > ABS_Y {
        return krun::INPUT_ERR_INVALID_PARAM;
    }
    // SAFETY: `info` is a valid out pointer.
    unsafe {
        *info = krun_input_absinfo {
            min: 0,
            max: ABS_MAX as u32,
            fuzz: 0,
            flat: 0,
            res: 0,
        }
    };
    0
}

unsafe extern "C" fn properties(_: *mut c_void, buf: *mut u8, len: usize) -> i32 {
    // SAFETY: libkrun's bitmap buffer is `len` bytes long.
    unsafe { std::ptr::write_bytes(buf, 0, len) };
    0
}

unsafe extern "C" fn ready_fd(instance: *mut c_void) -> c_int {
    // SAFETY: as in `dev`.
    unsafe { dev(instance) }.ready_rx.as_raw_fd()
}

unsafe extern "C" fn next_event(instance: *mut c_void, out: *mut krun_input_event) -> i32 {
    // SAFETY: as in `dev`.
    let d = unsafe { dev(instance) };
    let mut q = d.queue.lock().unwrap();
    match q.pop_front() {
        Some(e) => {
            // SAFETY: `out` is a valid out pointer.
            unsafe {
                *out = krun_input_event {
                    kind: e.kind,
                    code: e.code,
                    value: e.value as u32,
                }
            };
            1
        }
        None => {
            // Drain the wakeups while holding the lock, so none is lost
            // between an empty queue and a push.
            let mut buf = [0u8; 64];
            // SAFETY: reads into a local buffer from our own non-blocking pipe.
            while unsafe { libc::read(d.ready_rx.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) } > 0 {}
            0
        }
    }
}

/// Creates the keyboard and a pointer per scanout and adds them to the VM.
pub fn add(ctx: u32, scanouts: u8) -> Result<&'static Inputs> {
    let devices = std::iter::once(Device::Keyboard)
        .chain((0..scanouts).map(Device::Pointer))
        .map(InputDevice::new)
        .collect::<Result<_>>()?;
    let inputs: &'static Inputs = Box::leak(Box::new(Inputs { devices }));
    for d in &inputs.devices {
        let userdata = d as *const InputDevice as *const c_void;
        let config = krun::krun_input_config {
            features: krun::INPUT_CONFIG_FEATURE_QUERY,
            create_userdata: userdata,
            create: Some(create),
            vtable: krun::krun_input_config_vtable {
                destroy: None,
                query_device_name: Some(device_name),
                query_serial_name: Some(serial_name),
                query_device_ids: Some(device_ids),
                query_event_capabilities: Some(event_capabilities),
                query_abs_info: Some(abs_info),
                query_properties: Some(properties),
            },
        };
        let events = krun::krun_input_event_provider {
            features: krun::INPUT_EVENT_PROVIDER_FEATURE_QUEUE,
            create_userdata: userdata,
            create: Some(create),
            vtable: krun::krun_input_event_provider_vtable {
                destroy: None,
                get_ready_efd: Some(ready_fd),
                next_event: Some(next_event),
            },
        };
        // SAFETY: both structs are complete and libkrun copies them.
        let ret =
            unsafe { krun::krun_add_input_device(ctx, &config, size_of_val(&config), &events, size_of_val(&events)) };
        krun::check(&format!("krun_add_input_device({:?})", d.device), ret)?;
    }
    Ok(inputs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bit(bits: &[u8], n: u16) -> bool {
        bits[n as usize / 8] & (1 << (n % 8)) != 0
    }

    #[test]
    fn keyboard_has_keys_but_no_buttons() {
        let d = InputDevice::new(Device::Keyboard).unwrap();
        let mut bits = [0u8; 96];
        d.capabilities(EV_KEY, &mut bits);
        assert!(bit(&bits, 30)); // KEY_A
        assert!(bit(&bits, 464)); // KEY_FN
        assert!(!bit(&bits, BTN_LEFT));
        assert!(!bit(&bits, BTN_TRIGGER_HAPPY));
        assert!(!bit(&bits, 0));
    }

    #[test]
    fn events_queue_and_drain() {
        let d = InputDevice::new(Device::Pointer(0)).unwrap();
        d.push(&[
            Event {
                kind: 3,
                code: 0,
                value: 5,
            },
            Event {
                kind: 0,
                code: 0,
                value: 0,
            },
        ]);
        let p = &d as *const InputDevice as *mut c_void;
        let mut e = krun_input_event {
            kind: 9,
            code: 9,
            value: 9,
        };
        assert_eq!(unsafe { next_event(p, &mut e) }, 1);
        assert_eq!((e.kind, e.code, e.value), (3, 0, 5));
        assert_eq!(unsafe { next_event(p, &mut e) }, 1);
        assert_eq!(unsafe { next_event(p, &mut e) }, 0);
    }
}
