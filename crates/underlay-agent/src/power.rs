//! The Mac's mains and battery into the guest's `AC` and `BAT0`, the power
//! supplies of the kernel's underlay_power module, through their sysfs
//! files. UPower, and every bar that reads it or sysfs, then shows the Mac's
//! battery. Only what changed is written, the status last, since each write
//! raises a change event.

use std::path::Path;
use std::process::Command;

use underlay_proto::Power;

const AC: &str = "/sys/class/power_supply/AC";
const BAT: &str = "/sys/class/power_supply/BAT0";

#[derive(Default)]
pub struct Supplies {
    last: Option<Power>,
    said: bool,
}

type Field = (&'static str, fn(&Power) -> String);

const FIELDS: [Field; 10] = [
    ("AC/online", |p| u8::from(p.ac_online).to_string()),
    ("BAT0/present", |p| u8::from(p.present).to_string()),
    ("BAT0/capacity", |p| p.capacity.to_string()),
    ("BAT0/energy_full", |p| p.energy_full_uwh.to_string()),
    ("BAT0/energy_now", |p| p.energy_now_uwh.to_string()),
    ("BAT0/power_now", |p| p.power_now_uw.to_string()),
    ("BAT0/voltage_now", |p| p.voltage_now_uv.to_string()),
    ("BAT0/time_to_empty_now", |p| p.time_to_empty_s.to_string()),
    ("BAT0/time_to_full_now", |p| p.time_to_full_s.to_string()),
    ("BAT0/status", |p| p.status.as_sysfs().to_string()),
];

impl Supplies {
    pub fn update(&mut self, p: Power) {
        if !Path::new(BAT).exists() {
            let _ = Command::new("modprobe").arg("underlay_power").status();
        }
        if !Path::new(BAT).exists() || !Path::new(AC).exists() {
            if !self.said {
                eprintln!("no {BAT}: this kernel has no underlay_power, so the Mac's battery stays hidden");
                self.said = true;
            }
            return;
        }
        // A battery that is not there: say only that.
        let fields: &[Field] = if p.present { &FIELDS } else { &FIELDS[..2] };
        for (file, value) in fields {
            let v = value(&p);
            if self.last.as_ref().is_some_and(|l| value(l) == v) {
                continue;
            }
            let path = format!("/sys/class/power_supply/{file}");
            if let Err(e) = std::fs::write(&path, &v) {
                eprintln!("writing {v:?} to {path}: {e}");
            }
        }
        if self.last.is_none() {
            eprintln!(
                "the Mac's power: {}, battery {}",
                if p.ac_online { "on mains" } else { "on battery" },
                if p.present { format!("{}%", p.capacity) } else { "absent".into() }
            );
        }
        self.last = Some(p);
    }
}
