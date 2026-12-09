//! The battery as the SMC reports it, read from IOKit through ioreg so the
//! harness needs no private frameworks and no root.

use std::process::Command;

use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct Battery {
    pub percent: i64,
    pub external_connected: bool,
    pub remaining_mah: Option<i64>,
    pub full_charge_mah: Option<i64>,
    pub voltage_mv: Option<i64>,
    /// Negative while discharging.
    pub amperage_ma: Option<i64>,
}

fn int(dict: &plist::Dictionary, key: &str) -> Option<i64> {
    match dict.get(key)? {
        plist::Value::Integer(i) => i.as_signed().or_else(|| i.as_unsigned().map(|u| u as i64)),
        _ => None,
    }
}

pub fn read() -> Option<Battery> {
    let out = Command::new("/usr/sbin/ioreg")
        .args(["-rn", "AppleSmartBattery", "-a"])
        .output()
        .ok()?;
    let value: plist::Value = plist::from_bytes(&out.stdout).ok()?;
    let dict = value.as_array()?.first()?.as_dictionary()?;
    let data = dict.get("BatteryData").and_then(|v| v.as_dictionary());
    Some(Battery {
        percent: int(dict, "CurrentCapacity")?,
        external_connected: dict
            .get("ExternalConnected")
            .and_then(|v| v.as_boolean())
            .unwrap_or(false),
        remaining_mah: int(dict, "AppleRawCurrentCapacity").or_else(|| data.and_then(|d| int(d, "RemainingCapacity"))),
        full_charge_mah: int(dict, "AppleRawMaxCapacity").or_else(|| data.and_then(|d| int(d, "FullChargeCapacity"))),
        voltage_mv: int(dict, "Voltage"),
        amperage_ma: int(dict, "InstantAmperage").or_else(|| int(dict, "Amperage")),
    })
}
