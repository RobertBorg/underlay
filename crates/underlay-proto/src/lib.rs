//! Wire formats between the app and `underlayd`.
//!
//! Two channels, both opened by the app before it starts `underlayd`:
//!
//! - **Control**, a Unix stream socket the app listens on and passes as
//!   `--control`. Both ways; [`Frame`]s of a fixed header and a payload.
//!   Input, display feedback and lifecycle.
//! - **Display**, a Mach service the app checks in with `bootstrap_check_in`
//!   and passes as `--display-service`. `underlayd` to the app only, because
//!   IOSurfaces cross processes as Mach ports, which a socket cannot carry.
//!   Messages are described in [`display`].
//!
//! Everything is little-endian. The Swift side mirrors this file; change
//! both together and bump [`VERSION`] on any incompatible change.
//!
//! A third channel, between `underlayd` and the agent in the guest, is
//! described in [`agent`].

pub mod agent;
pub mod clip;
pub mod display;
pub mod exec;

pub use clip::Clip;

/// A separate stream for the native camera receiver. Port 1104 is used by
/// the standalone webcam relay's TLS protocol.
pub const WEBCAM_PORT: u32 = 1105;

/// Bumped on every incompatible change to either channel.
pub const VERSION: u32 = 8;

/// Control frame header: payload length, kind, and two reserved bytes.
pub const HEADER_LEN: usize = 8;

/// underlayd's exit status when the guest reset itself rather than powering
/// off, so the app starts it again.
pub const RESET_EXIT_CODE: u8 = 100;

/// underlayd's exit status when another VM holds the disk.
pub const DISK_IN_USE_EXIT_CODE: u8 = 101;

/// Largest payload either side sends or accepts.
pub const MAX_PAYLOAD: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u16)]
pub enum Kind {
    /// Both ways, first frame on the socket: `u32 version, u32 pid`.
    Hello = 1,
    /// App to VMM: `u8 device, 3 bytes reserved`, then evdev events of
    /// `u16 type, u16 code, i32 value`, each batch ending in its own
    /// `SYN_REPORT`.
    Input = 2,
    /// App to VMM: a vsync has passed since frame `seq` reached its layer,
    /// so it is on screen. `u32 scanout, u32 generation, u32 index,
    /// u32 refresh period in ns, u64 seq, u64 host time in ns` (the vsync,
    /// as the display link's timestamp, on `CLOCK_UPTIME_RAW`). Sent once
    /// per frame shown, newest only; with the period it also gives the
    /// screen's vsync timeline.
    Shown = 3,
    /// App to VMM: shut the guest down. No payload.
    Stop = 4,
    /// App to VMM: which scanouts have a display, at what mode. A
    /// [`DisplayState`] per scanout that changed.
    Displays = 5,
    /// App to VMM: the Mac woke from sleep, so the guest's clock is behind.
    /// No payload.
    Wake = 6,
    /// App to VMM: the notch of the screen showing one scanout, a
    /// [`Notch`]; sent with every display change. A zero height means the
    /// screen has none.
    Notch = 7,
    /// App to VMM: the Mac's power supplies, a [`Power`]; sent when they
    /// change.
    Power = 8,
    /// Both ways: a chunk of a copy to the clipboard, a [`Clip`]. The app
    /// sends the Mac's when the user comes to the guest; underlayd sends the
    /// guest's whenever it changes, and the app puts it on the Mac's
    /// pasteboard when the user leaves.
    Clip = 9,
    /// App to VMM: the Mac's settings the guest follows, a [`Prefs`]; sent
    /// at start and when one changes.
    Prefs = 10,
    /// App to VMM: the account to make on a new guest's first boot, an
    /// [`Account`]. The guest makes it only if it has no account yet.
    Account = 11,
    /// App to VMM: the Mac is about to sleep. The guest suspends as far as
    /// its desktop is concerned (lockers lock), and [`Kind::Suspended`]
    /// answers.
    Sleep = 12,
    /// VMM to app: the guest is suspended and waits for [`Kind::Wake`].
    /// After a [`Kind::Sleep`] the Mac may go on to sleep; without one the
    /// guest suspended by itself, and the app puts the Mac to sleep.
    Suspended = 13,
    /// VMM to app: the GPU driver's shader compiles so far, a [`Stats`],
    /// whenever they changed; for the app's frame statistics.
    Stats = 14,
    /// Both ways: a [`Bridge`], between the app and the guest's agent.
    /// underlayd passes it on as it is.
    Bridge = 15,
}

impl Kind {
    pub fn from_u16(v: u16) -> Option<Kind> {
        Some(match v {
            1 => Kind::Hello,
            2 => Kind::Input,
            3 => Kind::Shown,
            4 => Kind::Stop,
            5 => Kind::Displays,
            6 => Kind::Wake,
            7 => Kind::Notch,
            8 => Kind::Power,
            9 => Kind::Clip,
            10 => Kind::Prefs,
            11 => Kind::Account,
            12 => Kind::Sleep,
            13 => Kind::Suspended,
            14 => Kind::Stats,
            15 => Kind::Bridge,
            _ => return None,
        })
    }
}

/// Input devices `underlayd` creates for the guest, by the `device` byte of
/// an [`Kind::Input`] frame: 0 is the keyboard, `1 + n` the pointer of
/// scanout `n`, then the touchpad and the mouse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Device {
    Keyboard,
    /// Absolute pointer over the whole of one scanout: `ABS_X`/`ABS_Y` in
    /// `0..=ABS_MAX`, three buttons, wheel. The guest maps it to that output.
    Pointer(u8),
    /// The Mac's trackpad, raw: a multitouch touchpad (type B slots, up to
    /// [`TOUCH_SLOTS`]) and its one button, in hundredths of a millimetre
    /// over the size `underlayd` was given. The guest's own touchpad
    /// driver does motion, taps, scrolling and gestures.
    Touchpad,
    /// Relative mouse for other pointing devices: `REL_X`/`REL_Y`, five
    /// buttons, wheels.
    Mouse,
}

/// Scanouts, and so pointers, there can be.
pub const MAX_SCANOUTS: u8 = 16;

/// Touches the touchpad tracks at once.
pub const TOUCH_SLOTS: i32 = 10;

const TOUCHPAD_BYTE: u8 = 0x40;
const MOUSE_BYTE: u8 = 0x41;

impl Device {
    pub fn from_u8(v: u8) -> Option<Device> {
        match v {
            0 => Some(Device::Keyboard),
            n if n <= MAX_SCANOUTS => Some(Device::Pointer(n - 1)),
            TOUCHPAD_BYTE => Some(Device::Touchpad),
            MOUSE_BYTE => Some(Device::Mouse),
            _ => None,
        }
    }

    pub fn to_u8(self) -> u8 {
        match self {
            Device::Keyboard => 0,
            Device::Pointer(n) => n + 1,
            Device::Touchpad => TOUCHPAD_BYTE,
            Device::Mouse => MOUSE_BYTE,
        }
    }
}

/// Range of the pointer's absolute axes.
pub const ABS_MAX: i32 = 32767;

/// One evdev event, as the guest's input layer takes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Event {
    pub kind: u16,
    pub code: u16,
    pub value: i32,
}

pub const EVENT_LEN: usize = 8;

/// One scanout's display: `u32 scanout, u32 enabled, u32 width, u32 height,
/// u32 refresh Hz, u16 width mm, u16 height mm`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DisplayState {
    pub scanout: u32,
    pub enabled: bool,
    pub width: u32,
    pub height: u32,
    pub refresh_hz: u32,
    pub width_mm: u16,
    pub height_mm: u16,
}

pub const DISPLAY_STATE_LEN: usize = 24;

/// The part of a scanout the Mac's screen cannot show, the camera housing at
/// the top of a MacBook's panel: a rectangle in the scanout's pixels, origin
/// top left. The guest's windows can be there, but nothing in that rectangle
/// is seen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Notch {
    pub scanout: u32,
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

pub const NOTCH_LEN: usize = 20;

/// The Mac's settings the guest follows; `None` leaves the guest's own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prefs {
    /// The Mac's time zone, an IANA name such as `Europe/Berlin`.
    pub timezone: Option<String>,
    /// Content follows the fingers (macOS's "natural" scrolling), for
    /// trackpads and mice alike, as macOS has one setting for both.
    pub natural_scroll: Option<bool>,
}

impl Prefs {
    /// The longest time zone name carried; IANA's are under 40 bytes.
    pub const MAX_TIMEZONE: usize = 64;

    /// `u8 flags` (bit 0: natural scrolling, bit 1: bit 0 is meant),
    /// `u8 length`, the time zone's name in UTF-8, empty for none.
    pub fn to_bytes(&self) -> Vec<u8> {
        let tz = self.timezone.as_deref().unwrap_or("").as_bytes();
        let tz = &tz[..tz.len().min(Self::MAX_TIMEZONE)];
        let flags = match self.natural_scroll {
            None => 0,
            Some(n) => 2 | n as u8,
        };
        let mut b = vec![flags, tz.len() as u8];
        b.extend_from_slice(tz);
        b
    }

    pub fn from_bytes(b: &[u8]) -> Option<Prefs> {
        let (&flags, rest) = b.split_first()?;
        let (&len, tz) = rest.split_first()?;
        if tz.len() != len as usize || tz.len() > Self::MAX_TIMEZONE || flags > 3 || flags == 1 {
            return None;
        }
        let tz = std::str::from_utf8(tz).ok()?;
        Some(Prefs {
            timezone: (!tz.is_empty()).then(|| tz.to_owned()),
            natural_scroll: (flags & 2 != 0).then_some(flags & 1 != 0),
        })
    }

    /// Whether a time zone is a plain IANA name: letters, digits and `_+-`
    /// in `/`-separated parts, none empty or starting with a dot.
    pub fn plain_timezone(tz: &str) -> bool {
        !tz.is_empty()
            && tz.split('/').all(|part| {
                !part.is_empty()
                    && !part.starts_with('.')
                    && part.bytes().all(|c| c.is_ascii_alphanumeric() || b"_+-".contains(&c))
            })
    }
}

/// The first account of a new guest, as the app's first run asks for it.
/// The password crosses once, in memory; the guest keeps only its hash.
#[derive(Clone, PartialEq, Eq)]
pub struct Account {
    pub name: String,
    pub password: String,
    /// Logs the account in on the first console without asking.
    pub autologin: bool,
    /// What the guest sets up for the account on its first boot.
    pub desktop: Desktop,
    /// The guest's host name, the machine's name in the app; empty leaves
    /// the image's.
    pub host: String,
}

/// A desktop the guest can set itself up with (`setup-desktop` in the
/// guest package), or none: the console, as Arch installs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Desktop {
    #[default]
    None = 0,
    Hyprland = 1,
    Plasma = 2,
    Gnome = 3,
}

impl Desktop {
    /// The name `setup-desktop` takes; empty for none.
    pub fn name(self) -> &'static str {
        match self {
            Desktop::None => "",
            Desktop::Hyprland => "hyprland",
            Desktop::Plasma => "plasma",
            Desktop::Gnome => "gnome",
        }
    }

    fn from_bits(b: u8) -> Desktop {
        match b & 3 {
            1 => Desktop::Hyprland,
            2 => Desktop::Plasma,
            3 => Desktop::Gnome,
            _ => Desktop::None,
        }
    }
}

impl std::fmt::Debug for Account {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Account")
            .field("name", &self.name)
            .field("autologin", &self.autologin)
            .field("desktop", &self.desktop)
            .finish_non_exhaustive()
    }
}

impl Account {
    /// `u8 flags` (bit 0: autologin; bits 1 and 2: the [`Desktop`]), `u8 name length`, `u16 password
    /// length`, the name, the password; UTF-8. Then, where there is a host
    /// name, `u8 length` and the name; a frame may end before it.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut b = vec![self.autologin as u8 | (self.desktop as u8) << 1, self.name.len() as u8];
        b.extend_from_slice(&(self.password.len() as u16).to_le_bytes());
        b.extend_from_slice(self.name.as_bytes());
        b.extend_from_slice(self.password.as_bytes());
        if !self.host.is_empty() {
            b.push(self.host.len() as u8);
            b.extend_from_slice(self.host.as_bytes());
        }
        b
    }

    pub fn from_bytes(b: &[u8]) -> Option<Account> {
        if b.len() < 4 || b[0] > 7 {
            return None;
        }
        let name_len = b[1] as usize;
        let pw_len = u16::from_le_bytes([b[2], b[3]]) as usize;
        let end = 4 + name_len + pw_len;
        let host = match b.get(end..)? {
            [] => "",
            [len, host @ ..] if host.len() == *len as usize => std::str::from_utf8(host).ok()?,
            _ => return None,
        };
        let a = Account {
            name: std::str::from_utf8(&b[4..4 + name_len]).ok()?.to_owned(),
            password: std::str::from_utf8(&b[4 + name_len..end]).ok()?.to_owned(),
            autologin: b[0] & 1 == 1,
            desktop: Desktop::from_bits(b[0] >> 1),
            host: host.to_owned(),
        };
        a.valid().then_some(a)
    }

    /// A name `useradd` takes without question (lower-case letters,
    /// digits, `-` and `_`, starting with a letter or `_`, at most 32), and
    /// a password that is not empty and has no line break, as `chpasswd`
    /// reads lines.
    pub fn valid(&self) -> bool {
        let n = self.name.as_bytes();
        (1..=32).contains(&n.len())
            && (n[0].is_ascii_lowercase() || n[0] == b'_')
            && n.iter().all(|&c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-' || c == b'_')
            && !self.password.is_empty()
            && self.password.len() <= 1024
            && !self.password.contains(['\n', '\r', '\0'])
            && Self::host_valid(&self.host)
    }

    /// Empty, or a host name's one label: letters, digits and hyphens
    /// inside it, at most 63.
    fn host_valid(h: &str) -> bool {
        let b = h.as_bytes();
        b.len() <= 63
            && b.iter().all(|&c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
            && b.first() != Some(&b'-')
            && b.last() != Some(&b'-')
    }
}

/// The Mac's mains and battery, in the units of Linux's power_supply class,
/// for the guest's `AC` and `BAT0` (see the agent).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Power {
    pub ac_online: bool,
    /// False on a Mac without a battery; the rest is then meaningless.
    pub present: bool,
    pub status: BatteryStatus,
    /// Percent, as macOS shows it.
    pub capacity: u32,
    pub energy_now_uwh: u32,
    pub energy_full_uwh: u32,
    /// Drawn or taken, whichever way it flows.
    pub power_now_uw: u32,
    pub voltage_now_uv: u32,
    /// Zero when unknown.
    pub time_to_empty_s: u32,
    pub time_to_full_s: u32,
}

/// Linux's POWER_SUPPLY_STATUS_*, which is also what the guest writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u32)]
pub enum BatteryStatus {
    #[default]
    Unknown = 0,
    Charging = 1,
    Discharging = 2,
    NotCharging = 3,
    Full = 4,
}

impl BatteryStatus {
    pub fn from_u32(v: u32) -> BatteryStatus {
        match v {
            1 => BatteryStatus::Charging,
            2 => BatteryStatus::Discharging,
            3 => BatteryStatus::NotCharging,
            4 => BatteryStatus::Full,
            _ => BatteryStatus::Unknown,
        }
    }

    /// The text power_supply's sysfs takes.
    pub fn as_sysfs(self) -> &'static str {
        match self {
            BatteryStatus::Unknown => "Unknown",
            BatteryStatus::Charging => "Charging",
            BatteryStatus::Discharging => "Discharging",
            BatteryStatus::NotCharging => "Not charging",
            BatteryStatus::Full => "Full",
        }
    }
}

pub const POWER_LEN: usize = 40;

impl Power {
    pub fn to_bytes(self) -> [u8; POWER_LEN] {
        let mut b = [0; POWER_LEN];
        let fields = [
            self.ac_online as u32,
            self.present as u32,
            self.status as u32,
            self.capacity,
            self.energy_now_uwh,
            self.energy_full_uwh,
            self.power_now_uw,
            self.voltage_now_uv,
            self.time_to_empty_s,
            self.time_to_full_s,
        ];
        for (i, v) in fields.into_iter().enumerate() {
            b[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
        b
    }

    pub fn from_bytes(b: &[u8]) -> Option<Power> {
        (b.len() == POWER_LEN).then(|| Power {
            ac_online: u32_at(b, 0) != 0,
            present: u32_at(b, 4) != 0,
            status: BatteryStatus::from_u32(u32_at(b, 8)),
            capacity: u32_at(b, 12).min(100),
            energy_now_uwh: u32_at(b, 16),
            energy_full_uwh: u32_at(b, 20),
            power_now_uw: u32_at(b, 24),
            voltage_now_uv: u32_at(b, 28),
            time_to_empty_s: u32_at(b, 32),
            time_to_full_s: u32_at(b, 36),
        })
    }
}

impl Notch {
    pub fn to_bytes(self) -> [u8; NOTCH_LEN] {
        let mut b = [0; NOTCH_LEN];
        for (i, v) in [self.scanout, self.x, self.y, self.width, self.height].into_iter().enumerate() {
            b[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
        b
    }

    pub fn from_bytes(b: &[u8]) -> Option<Notch> {
        (b.len() == NOTCH_LEN).then(|| Notch {
            scanout: u32_at(b, 0),
            x: u32_at(b, 4),
            y: u32_at(b, 8),
            width: u32_at(b, 12),
            height: u32_at(b, 16),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Frame {
    Hello {
        version: u32,
        pid: u32,
    },
    Input {
        device: Device,
        events: Vec<Event>,
    },
    Shown {
        scanout: u32,
        generation: u32,
        index: u32,
        period_ns: u32,
        seq: u64,
        host_time_ns: u64,
    },
    Stop,
    Displays(Vec<DisplayState>),
    Wake,
    Notch(Notch),
    Power(Power),
    Clip(Clip),
    Prefs(Prefs),
    Account(Account),
    Sleep,
    Suspended,
    Stats(Stats),
    Bridge(Bridge),
}

/// A message between the app and the guest's agent that underlayd only
/// carries: what the two share that is the Mac's and the desktop's
/// business, not the machine's (a notice, what is playing, a question for
/// Touch ID). `topic` says which; the rest is that topic's own. A topic
/// either end does not know is dropped, so one can be added without the
/// other end, or underlayd, changing.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Bridge {
    /// Lower-case letters, digits and `-`; at most [`Bridge::MAX_TOPIC`].
    pub topic: String,
    pub data: Vec<u8>,
}

impl Bridge {
    pub const MAX_TOPIC: usize = 32;

    pub fn new(topic: &str, data: impl Into<Vec<u8>>) -> Bridge {
        Bridge {
            topic: topic.to_string(),
            data: data.into(),
        }
    }

    /// The data as text fields with a NUL between each.
    pub fn fields(&self) -> Vec<&str> {
        std::str::from_utf8(&self.data).map(|s| s.split('\0').collect()).unwrap_or_default()
    }

    /// `u8` topic length, the topic, the data.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = vec![self.topic.len() as u8];
        out.extend_from_slice(self.topic.as_bytes());
        out.extend_from_slice(&self.data);
        out
    }

    pub fn from_bytes(b: &[u8]) -> Option<Bridge> {
        let (&len, rest) = b.split_first()?;
        let len = len as usize;
        if len == 0 || len > Self::MAX_TOPIC || rest.len() < len {
            return None;
        }
        let topic = std::str::from_utf8(&rest[..len]).ok()?;
        topic
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
            .then(|| Bridge {
                topic: topic.to_string(),
                data: rest[len..].to_vec(),
            })
    }
}

/// What the GPU driver has compiled since the guest started, and what of
/// it the guest's drawing waited for: a pipeline a draw needs before its
/// compile is done holds that draw, and so its frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Stats {
    /// Render pipelines compiled, and the time in them.
    pub compiles: u64,
    pub compile_ns: u64,
    /// Draws that waited for a compile, and the time they waited.
    pub waits: u64,
    pub wait_ns: u64,
    /// The newest wait: when it ended (the host's CLOCK_UPTIME_RAW) and
    /// how long it was.
    pub last_wait_end_ns: u64,
    pub last_wait_ns: u64,
}

impl Stats {
    pub const LEN: usize = 48;

    pub fn fields(&self) -> [u64; 6] {
        [self.compiles, self.compile_ns, self.waits, self.wait_ns, self.last_wait_end_ns, self.last_wait_ns]
    }

    pub fn from_fields(f: [u64; 6]) -> Stats {
        Stats { compiles: f[0], compile_ns: f[1], waits: f[2], wait_ns: f[3], last_wait_end_ns: f[4], last_wait_ns: f[5] }
    }

    /// Six `u64`, little-endian, in the order of the fields.
    pub fn to_bytes(&self) -> Vec<u8> {
        self.fields().iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    pub fn from_bytes(b: &[u8]) -> Option<Stats> {
        if b.len() != Self::LEN {
            return None;
        }
        let mut f = [0u64; 6];
        for (i, v) in f.iter_mut().enumerate() {
            *v = u64::from_le_bytes(b[i * 8..i * 8 + 8].try_into().ok()?);
        }
        Some(Stats::from_fields(f))
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// More bytes are needed before a frame can be decoded.
    Short,
    TooLong(usize),
    UnknownKind(u16),
    UnknownDevice(u8),
    BadPayload(Kind),
    /// A message on the agent channel of the wrong length for its kind.
    BadAgentPayload(u16),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Short => write!(f, "incomplete frame"),
            Error::TooLong(n) => write!(f, "payload of {n} bytes is over {MAX_PAYLOAD}"),
            Error::UnknownKind(k) => write!(f, "unknown frame kind {k}"),
            Error::UnknownDevice(d) => write!(f, "unknown input device {d}"),
            Error::BadPayload(k) => write!(f, "malformed {k:?} payload"),
            Error::BadAgentPayload(k) => write!(f, "malformed agent message of kind {k}"),
        }
    }
}

impl std::error::Error for Error {}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

fn u64_at(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}

impl Frame {
    pub fn kind(&self) -> Kind {
        match self {
            Frame::Hello { .. } => Kind::Hello,
            Frame::Input { .. } => Kind::Input,
            Frame::Shown { .. } => Kind::Shown,
            Frame::Stop => Kind::Stop,
            Frame::Displays(_) => Kind::Displays,
            Frame::Wake => Kind::Wake,
            Frame::Notch(_) => Kind::Notch,
            Frame::Power(_) => Kind::Power,
            Frame::Clip(_) => Kind::Clip,
            Frame::Prefs(_) => Kind::Prefs,
            Frame::Account(_) => Kind::Account,
            Frame::Sleep => Kind::Sleep,
            Frame::Suspended => Kind::Suspended,
            Frame::Stats(_) => Kind::Stats,
            Frame::Bridge(_) => Kind::Bridge,
        }
    }

    /// Appends the encoded frame to `out`.
    pub fn encode(&self, out: &mut Vec<u8>) {
        let start = out.len();
        out.extend_from_slice(&[0; HEADER_LEN]);
        match self {
            Frame::Hello { version, pid } => {
                out.extend_from_slice(&version.to_le_bytes());
                out.extend_from_slice(&pid.to_le_bytes());
            }
            Frame::Input { device, events } => {
                out.extend_from_slice(&[device.to_u8(), 0, 0, 0]);
                for e in events {
                    out.extend_from_slice(&e.kind.to_le_bytes());
                    out.extend_from_slice(&e.code.to_le_bytes());
                    out.extend_from_slice(&e.value.to_le_bytes());
                }
            }
            Frame::Shown {
                scanout,
                generation,
                index,
                period_ns,
                seq,
                host_time_ns,
            } => {
                for v in [*scanout, *generation, *index, *period_ns] {
                    out.extend_from_slice(&v.to_le_bytes());
                }
                out.extend_from_slice(&seq.to_le_bytes());
                out.extend_from_slice(&host_time_ns.to_le_bytes());
            }
            Frame::Stop | Frame::Wake | Frame::Sleep | Frame::Suspended => {}
            Frame::Stats(s) => out.extend_from_slice(&s.to_bytes()),
            Frame::Bridge(b) => out.extend_from_slice(&b.to_bytes()),
            Frame::Notch(n) => out.extend_from_slice(&n.to_bytes()),
            Frame::Power(p) => out.extend_from_slice(&p.to_bytes()),
            Frame::Clip(c) => out.extend_from_slice(&c.to_bytes()),
            Frame::Prefs(s) => out.extend_from_slice(&s.to_bytes()),
            Frame::Account(a) => out.extend_from_slice(&a.to_bytes()),
            Frame::Displays(states) => {
                for d in states {
                    for v in [d.scanout, d.enabled as u32, d.width, d.height, d.refresh_hz] {
                        out.extend_from_slice(&v.to_le_bytes());
                    }
                    out.extend_from_slice(&d.width_mm.to_le_bytes());
                    out.extend_from_slice(&d.height_mm.to_le_bytes());
                }
            }
        }
        let len = (out.len() - start - HEADER_LEN) as u32;
        out[start..start + 4].copy_from_slice(&len.to_le_bytes());
        out[start + 4..start + 6].copy_from_slice(&(self.kind() as u16).to_le_bytes());
    }

    /// Decodes one frame from the front of `buf`, returning it and the
    /// number of bytes it took. [`Error::Short`] means read more.
    pub fn decode(buf: &[u8]) -> Result<(Frame, usize), Error> {
        if buf.len() < HEADER_LEN {
            return Err(Error::Short);
        }
        let len = u32_at(buf, 0) as usize;
        if len > MAX_PAYLOAD {
            return Err(Error::TooLong(len));
        }
        let raw = u16::from_le_bytes([buf[4], buf[5]]);
        let kind = Kind::from_u16(raw).ok_or(Error::UnknownKind(raw))?;
        if buf.len() < HEADER_LEN + len {
            return Err(Error::Short);
        }
        let p = &buf[HEADER_LEN..HEADER_LEN + len];
        let bad = Error::BadPayload(kind);
        let frame = match kind {
            Kind::Hello => {
                if p.len() != 8 {
                    return Err(bad);
                }
                Frame::Hello {
                    version: u32_at(p, 0),
                    pid: u32_at(p, 4),
                }
            }
            Kind::Input => {
                if p.len() < 4 || !(p.len() - 4).is_multiple_of(EVENT_LEN) {
                    return Err(bad);
                }
                let device = Device::from_u8(p[0]).ok_or(Error::UnknownDevice(p[0]))?;
                let events = p[4..]
                    .as_chunks::<EVENT_LEN>()
                    .0
                    .iter()
                    .map(|e| Event {
                        kind: u16::from_le_bytes([e[0], e[1]]),
                        code: u16::from_le_bytes([e[2], e[3]]),
                        value: i32::from_le_bytes([e[4], e[5], e[6], e[7]]),
                    })
                    .collect();
                Frame::Input { device, events }
            }
            Kind::Shown => {
                if p.len() != 32 {
                    return Err(bad);
                }
                Frame::Shown {
                    scanout: u32_at(p, 0),
                    generation: u32_at(p, 4),
                    index: u32_at(p, 8),
                    period_ns: u32_at(p, 12),
                    seq: u64_at(p, 16),
                    host_time_ns: u64_at(p, 24),
                }
            }
            Kind::Stop => {
                if !p.is_empty() {
                    return Err(bad);
                }
                Frame::Stop
            }
            Kind::Displays => {
                if !p.len().is_multiple_of(DISPLAY_STATE_LEN) {
                    return Err(bad);
                }
                let states = p
                    .as_chunks::<DISPLAY_STATE_LEN>()
                    .0
                    .iter()
                    .map(|d| DisplayState {
                        scanout: u32_at(d, 0),
                        enabled: u32_at(d, 4) != 0,
                        width: u32_at(d, 8),
                        height: u32_at(d, 12),
                        refresh_hz: u32_at(d, 16),
                        width_mm: u16::from_le_bytes([d[20], d[21]]),
                        height_mm: u16::from_le_bytes([d[22], d[23]]),
                    })
                    .collect();
                Frame::Displays(states)
            }
            Kind::Wake => {
                if !p.is_empty() {
                    return Err(bad);
                }
                Frame::Wake
            }
            Kind::Notch => Frame::Notch(Notch::from_bytes(p).ok_or(bad)?),
            Kind::Power => Frame::Power(Power::from_bytes(p).ok_or(bad)?),
            Kind::Clip => Frame::Clip(Clip::from_bytes(p).ok_or(bad)?),
            Kind::Prefs => Frame::Prefs(Prefs::from_bytes(p).ok_or(bad)?),
            Kind::Account => Frame::Account(Account::from_bytes(p).ok_or(bad)?),
            Kind::Sleep if p.is_empty() => Frame::Sleep,
            Kind::Suspended if p.is_empty() => Frame::Suspended,
            Kind::Sleep | Kind::Suspended => return Err(bad),
            Kind::Stats => Frame::Stats(Stats::from_bytes(p).ok_or(bad)?),
            Kind::Bridge => Frame::Bridge(Bridge::from_bytes(p).ok_or(bad)?),
        };
        Ok((frame, HEADER_LEN + len))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bridge_carries_a_topic_and_whatever_follows() {
        roundtrip(Frame::Bridge(Bridge::new("media", "playing\0Song\0Band")));
        roundtrip(Frame::Bridge(Bridge::new("ready", Vec::new())));
        let b = Bridge::new("notice", "app\0summary\0body");
        assert_eq!(b.fields(), ["app", "summary", "body"]);
        assert!(Bridge::from_bytes(b"\x05Media").is_none());
        assert!(Bridge::from_bytes(b"\x09media").is_none());
        assert!(Bridge::from_bytes(b"\x00").is_none());
        assert!(Bridge::from_bytes(b"").is_none());
    }

    fn roundtrip(f: Frame) {
        let mut buf = Vec::new();
        f.encode(&mut buf);
        buf.extend_from_slice(&[9, 9]);
        let (g, n) = Frame::decode(&buf).unwrap();
        assert_eq!(g, f);
        assert_eq!(n, buf.len() - 2);
        assert_eq!(Frame::decode(&buf[..n - 1]), Err(Error::Short));
    }

    #[test]
    fn prefs_round_trip() {
        for (timezone, natural_scroll) in [
            (Some("America/Argentina/Buenos_Aires".to_owned()), Some(true)),
            (None, Some(false)),
            (Some("UTC".to_owned()), None),
        ] {
            roundtrip(Frame::Prefs(Prefs {
                timezone,
                natural_scroll,
            }));
        }
        assert!(Prefs::from_bytes(&[1, 0]).is_none());
        assert!(Prefs::from_bytes(&[4, 0]).is_none());
        assert!(Prefs::from_bytes(&[0, 3, b'U', b'T']).is_none());
        let plain = Prefs::plain_timezone;
        assert!(plain("Etc/GMT+5") && plain("UTC") && plain("America/Port-au-Prince"));
        assert!(!plain("../etc/passwd") && !plain("Europe//Berlin") && !plain("") && !plain("Europe/Ber lin"));
    }

    #[test]
    fn account_round_trips() {
        let a = Account {
            name: "ada".into(),
            password: "correct horse".into(),
            autologin: true,
            desktop: Desktop::Plasma,
            host: "work-2".into(),
        };
        roundtrip(Frame::Account(a.clone()));
        let old = Account { host: String::new(), ..a.clone() };
        roundtrip(Frame::Account(old.clone()));
        assert_eq!(Account::from_bytes(&old.to_bytes()), Some(old));
        assert!(!Account { host: "-x".into(), ..a.clone() }.valid() && !Account { host: "A b".into(), ..a.clone() }.valid());
        let mut cut = a.to_bytes();
        cut.pop();
        assert_eq!(Account::from_bytes(&cut), None);
        assert!(!format!("{a:?}").contains("horse"));
        let bad = |name: &str, password: &str| {
            !Account {
                name: name.into(),
                password: password.into(),
                autologin: false,
                desktop: Desktop::None,
                host: String::new(),
            }
            .valid()
        };
        assert!(bad("Ada", "x") && bad("1ada", "x") && bad("ada", "") && bad("ada", "a\nroot:x") && bad("", "x"));
        assert!(bad(&"a".repeat(33), "x"));
    }

    #[test]
    fn power_round_trips() {
        roundtrip(Frame::Clip(Clip::chunks(7, "image/png", &[1, 2, 3])[0].clone()));
        roundtrip(Frame::Sleep);
        roundtrip(Frame::Suspended);
        roundtrip(Frame::Stats(Stats::from_fields([1, 2, 3, 4, 5, 6])));
        roundtrip(Frame::Power(Power {
            ac_online: false,
            present: true,
            status: BatteryStatus::Discharging,
            capacity: 94,
            energy_now_uwh: 60_470_000,
            energy_full_uwh: 67_630_000,
            power_now_uw: 16_710_000,
            voltage_now_uv: 12_517_000,
            time_to_empty_s: 24_180,
            time_to_full_s: 0,
        }));
    }

    #[test]
    fn a_notch_round_trips() {
        roundtrip(Frame::Notch(Notch {
            scanout: 1,
            x: 1312,
            y: 0,
            width: 400,
            height: 74,
        }));
        let mut buf = Vec::new();
        Frame::Notch(Notch::default()).encode(&mut buf);
        buf[0] = 16;
        assert_eq!(Frame::decode(&buf[..HEADER_LEN + 16]), Err(Error::BadPayload(Kind::Notch)));
    }

    #[test]
    fn frames_roundtrip() {
        roundtrip(Frame::Hello {
            version: VERSION,
            pid: 42,
        });
        roundtrip(Frame::Input {
            device: Device::Pointer(1),
            events: vec![
                Event {
                    kind: 3,
                    code: 0,
                    value: 16000,
                },
                Event {
                    kind: 2,
                    code: 8,
                    value: -1,
                },
                Event {
                    kind: 0,
                    code: 0,
                    value: 0,
                },
            ],
        });
        roundtrip(Frame::Shown {
            scanout: 1,
            generation: 3,
            period_ns: 8_333_333,
            index: 2,
            seq: 99,
            host_time_ns: 1 << 40,
        });
        roundtrip(Frame::Stop);
        roundtrip(Frame::Displays(vec![
            DisplayState {
                scanout: 0,
                enabled: false,
                ..Default::default()
            },
            DisplayState {
                scanout: 1,
                enabled: true,
                width: 2560,
                height: 1440,
                refresh_hz: 120,
                width_mm: 597,
                height_mm: 336,
            },
        ]));
    }

    #[test]
    fn device_bytes() {
        assert_eq!(Device::from_u8(0), Some(Device::Keyboard));
        assert_eq!(Device::from_u8(2), Some(Device::Pointer(1)));
        assert_eq!(Device::from_u8(MAX_SCANOUTS + 1), None);
        assert_eq!(Device::Pointer(3).to_u8(), 4);
        for d in [Device::Keyboard, Device::Pointer(15), Device::Touchpad, Device::Mouse] {
            assert_eq!(Device::from_u8(d.to_u8()), Some(d));
        }
    }

    #[test]
    fn rejects_garbage() {
        let mut b = vec![0u8; 8];
        b[4] = 77;
        assert_eq!(Frame::decode(&b), Err(Error::UnknownKind(77)));
        let mut b = Vec::new();
        Frame::Stop.encode(&mut b);
        b[0] = 1;
        b.push(0);
        assert_eq!(Frame::decode(&b), Err(Error::BadPayload(Kind::Stop)));
        b[0..4].copy_from_slice(&(MAX_PAYLOAD as u32 + 1).to_le_bytes());
        assert_eq!(Frame::decode(&b), Err(Error::TooLong(MAX_PAYLOAD + 1)));
    }
}
