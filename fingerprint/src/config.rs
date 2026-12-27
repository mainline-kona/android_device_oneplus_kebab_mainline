//
// SPDX-FileCopyrightText: The LineageOS Project
// SPDX-License-Identifier: Apache-2.0
//

//! Vendor property configuration and `SensorLocation` parser.

use android_hardware_biometrics_common::aidl::android::hardware::biometrics::common::SensorStrength::SensorStrength;
use android_hardware_biometrics_fingerprint::aidl::android::hardware::biometrics::fingerprint::{
    FingerprintSensorType::FingerprintSensorType, SensorLocation::SensorLocation,
    SensorShape::SensorShape,
};
use log::error;

pub const PROP_TYPE: &str = "persist.vendor.fingerprint.type";
pub const PROP_SENSOR_ID: &str = "persist.vendor.fingerprint.sensor_id";
pub const PROP_SENSOR_LOCATION: &str = "persist.vendor.fingerprint.sensor_location";
pub const PROP_SENSOR_STRENGTH: &str = "persist.vendor.fingerprint.sensor_strength";
pub const PROP_NAVIGATION_GESTURE: &str = "persist.vendor.fingerprint.navigation_gesture";
pub const PROP_DETECT_INTERACTION: &str = "persist.vendor.fingerprint.detect_interaction";
pub const PROP_SENSOR_MODULE: &str = "ro.vendor.fingerprint.sensor_module";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SensorLocationConfig {
    pub x: i32,
    pub y: i32,
    pub radius: i32,
    pub display: String,
}

impl SensorLocationConfig {
    pub fn to_aidl(&self) -> SensorLocation {
        SensorLocation {
            displayId: 0,
            sensorLocationX: self.x,
            sensorLocationY: self.y,
            sensorRadius: self.radius,
            display: self.display.clone(),
            sensorShape: SensorShape::CIRCLE,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FingerprintConfig {
    pub sensor_type: FingerprintSensorType,
    pub sensor_id: i32,
    pub sensor_strength: SensorStrength,
    pub sensor_locations: Vec<SensorLocationConfig>,
    pub navigation_gesture: bool,
    pub detect_interaction: bool,
}

impl FingerprintConfig {
    pub fn from_system_properties() -> Self {
        Self::from_lookup(get_system_property)
    }

    pub fn from_lookup<F>(lookup: F) -> Self
    where
        F: Fn(&str) -> Option<String>,
    {
        let type_str = lookup(PROP_TYPE).unwrap_or_default();
        let sensor_type = parse_sensor_type(&type_str);

        let sensor_id = lookup(PROP_SENSOR_ID)
            .and_then(|s| s.trim().parse::<i32>().ok())
            .unwrap_or(0);

        let strength_raw = lookup(PROP_SENSOR_STRENGTH)
            .and_then(|s| s.trim().parse::<i32>().ok())
            .unwrap_or(SensorStrength::STRONG.0 as i32);
        let sensor_strength = match strength_raw {
            0 => SensorStrength::CONVENIENCE,
            1 => SensorStrength::WEAK,
            _ => SensorStrength::STRONG,
        };

        let loc_str = lookup(PROP_SENSOR_LOCATION).unwrap_or_default();
        let sensor_locations = parse_sensor_locations(&loc_str);

        let navigation_gesture = lookup(PROP_NAVIGATION_GESTURE)
            .map(|s| parse_bool(&s))
            .unwrap_or(false);
        let detect_interaction = lookup(PROP_DETECT_INTERACTION)
            .map(|s| parse_bool(&s))
            .unwrap_or(false);

        Self {
            sensor_type,
            sensor_id,
            sensor_strength,
            sensor_locations,
            navigation_gesture,
            detect_interaction,
        }
    }
}

pub fn parse_sensor_type(value: &str) -> FingerprintSensorType {
    match value.trim() {
        "side" => FingerprintSensorType::POWER_BUTTON,
        "home" => FingerprintSensorType::HOME_BUTTON,
        "rear" => FingerprintSensorType::REAR,
        "udfps" | "udfps_optical" => FingerprintSensorType::UNDER_DISPLAY_OPTICAL,
        _ => FingerprintSensorType::UNKNOWN,
    }
}

pub fn parse_bool(value: &str) -> bool {
    matches!(value.trim(), "1" | "true" | "TRUE" | "yes")
}

/// Parses comma-separated `x|y|radius` or `x|y|radius|display` entries.
pub fn parse_sensor_locations(raw: &str) -> Vec<SensorLocationConfig> {
    let mut locations = Vec::new();
    if raw.trim().is_empty() {
        return locations;
    }

    for entry in raw.split(',') {
        let dims: Vec<&str> = entry.split('|').collect();
        if dims.len() != 3 && dims.len() != 4 {
            error!("Invalid sensor location input (x|y|radius) or (x|y|radius|display): {raw}");
            continue;
        }
        let Ok(x) = dims[0].trim().parse::<i32>() else {
            continue;
        };
        let Ok(y) = dims[1].trim().parse::<i32>() else {
            continue;
        };
        let Ok(r) = dims[2].trim().parse::<i32>() else {
            continue;
        };
        let display = if dims.len() == 4 {
            let d = dims[3].trim();
            if d.is_empty() {
                continue;
            }
            d.to_string()
        } else {
            String::new()
        };

        locations.push(SensorLocationConfig {
            x,
            y,
            radius: r,
            display,
        });
    }

    locations
}

#[cfg(target_os = "android")]
pub fn get_system_property(key: &str) -> Option<String> {
    use std::ffi::{c_char, c_int, CStr, CString};

    extern "C" {
        fn __system_property_get(name: *const c_char, value: *mut c_char) -> c_int;
    }

    let c_key = CString::new(key).ok()?;
    let mut buf = [0u8; 92];
    // SAFETY: `c_key` is NUL-terminated and `buf` has size `PROP_VALUE_MAX` (92).
    let len = unsafe { __system_property_get(c_key.as_ptr(), buf.as_mut_ptr() as *mut c_char) };
    if len <= 0 {
        return None;
    }
    // SAFETY: `__system_property_get` guarantees NUL-termination within `buf`.
    let c_str = unsafe { CStr::from_ptr(buf.as_ptr() as *const c_char) };
    Some(c_str.to_string_lossy().into_owned())
}

#[cfg(not(target_os = "android"))]
pub fn get_system_property(_key: &str) -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn parses_stock_kebab_udfps_location() {
        // Verified from stock OOS 14 binary string 0x882f: pixel:(540, 1894), iconsize 190 -> r=95.
        let locs = parse_sensor_locations("540|1894|95");
        assert_eq!(locs.len(), 1);
        let aidl = locs[0].to_aidl();
        assert_eq!(aidl.sensorLocationX, 540);
        assert_eq!(aidl.sensorLocationY, 1894);
        assert_eq!(aidl.sensorRadius, 95);
        assert_eq!(aidl.display, "");
        assert_eq!(aidl.sensorShape, SensorShape::CIRCLE);
    }

    #[test]
    fn parses_multi_display_and_skips_malformed_entries() {
        let locs =
            parse_sensor_locations("540|1894|95|local:0,bad,100|200|50|,720|2544|151|local:1");
        assert_eq!(locs.len(), 2);
        assert_eq!(locs[0].display, "local:0");
        assert_eq!(locs[1].x, 720);
        assert_eq!(locs[1].display, "local:1");
    }

    #[test]
    fn config_from_lookup_defaults_and_overrides() {
        let mut props = HashMap::new();
        props.insert(PROP_TYPE, "udfps_optical".to_string());
        props.insert(PROP_SENSOR_ID, "1".to_string());
        props.insert(PROP_SENSOR_LOCATION, "540|1894|95".to_string());
        props.insert(PROP_SENSOR_STRENGTH, "2".to_string());
        props.insert(PROP_NAVIGATION_GESTURE, "false".to_string());
        props.insert(PROP_DETECT_INTERACTION, "true".to_string());

        let cfg = FingerprintConfig::from_lookup(|k| props.get(k).cloned());
        assert_eq!(
            cfg.sensor_type,
            FingerprintSensorType::UNDER_DISPLAY_OPTICAL
        );
        assert_eq!(cfg.sensor_id, 1);
        assert_eq!(cfg.sensor_strength, SensorStrength::STRONG);
        assert_eq!(cfg.sensor_locations.len(), 1);
        assert!(!cfg.navigation_gesture);
        assert!(cfg.detect_interaction);
    }
}
