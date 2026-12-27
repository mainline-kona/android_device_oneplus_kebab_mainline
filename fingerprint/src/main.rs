//
// SPDX-FileCopyrightText: The LineageOS Project
// SPDX-License-Identifier: Apache-2.0
//

//! Entry point for `android.hardware.biometrics.fingerprint-service.kebab` (Rust AIDL v4).

#![allow(missing_docs)]

use std::ffi::{c_char, c_int, CStr};
use std::process::ExitCode;
use std::ptr;
use std::sync::Arc;

use android_hardware_biometrics_fingerprint::aidl::android::hardware::biometrics::fingerprint::{
    FingerprintSensorType::FingerprintSensorType, IFingerprint::BnFingerprint,
};
use binder::{add_service, BinderFeatures, ProcessState};
use fingerprint_kebab_core::config::{get_system_property, FingerprintConfig, PROP_SENSOR_MODULE};
use fingerprint_kebab_core::ffi::{set_global_notify_sink, GoodixHalDevice};
use fingerprint_kebab_core::fingerprint::FingerprintService;
use fingerprint_kebab_core::udfps::{SysfsUdfpsBackend, UdfpsController};
use log::{error, info};

const SERVICE_INSTANCE: &str = "android.hardware.biometrics.fingerprint.IFingerprint/default";

/// Interposes `libcutils::property_get` for Goodix's vendor HAL/TA.
///
/// ROM init may spoof `ro.boot.vbmeta.device_state=locked` for Play Integrity, but
/// Goodix's TA selects `gf_cali_*.so` vs `gf_cali_*.so.unlocked` from this property
/// and rejects calibration with `caliState=0x10` if it disagrees with QTEE.
///
/// # Safety
/// `key` and `default_value` (when non-null) must be valid NUL-terminated C strings,
/// and `value` (when non-null) must point to a writable buffer of at least `PROP_VALUE_MAX` (92) bytes.
#[no_mangle]
pub unsafe extern "C" fn property_get(
    key: *const c_char,
    value: *mut c_char,
    default_value: *const c_char,
) -> c_int {
    const TARGET_KEY: &[u8] = b"ro.boot.vbmeta.device_state";
    const UNLOCKED: &[u8] = b"unlocked\0";

    if !key.is_null() && !value.is_null() {
        // SAFETY: `key` is a caller-provided NUL-terminated C string per `property_get` ABI.
        let key_bytes = unsafe { CStr::from_ptr(key) }.to_bytes();
        if key_bytes == TARGET_KEY {
            // SAFETY: `value` is a caller-provided `PROP_VALUE_MAX` (92-byte) buffer.
            unsafe {
                ptr::copy_nonoverlapping(UNLOCKED.as_ptr() as *const c_char, value, UNLOCKED.len());
            }
            return (UNLOCKED.len() - 1) as c_int;
        }
    }

    // Bionic aarch64 `dlfcn.h`: `#define RTLD_NEXT ((void *)-1)`.
    const RTLD_NEXT: *mut libc::c_void = (-1isize) as *mut libc::c_void;
    type PropertyGetFn = unsafe extern "C" fn(*const c_char, *mut c_char, *const c_char) -> c_int;
    // SAFETY: Standard POSIX `dlsym(RTLD_NEXT, "property_get")` lookup.
    let sym = unsafe { libc::dlsym(RTLD_NEXT, c"property_get".as_ptr()) };
    if !sym.is_null() {
        // SAFETY: `property_get` has the exact C signature `PropertyGetFn`.
        let real_fn: PropertyGetFn = unsafe { std::mem::transmute(sym) };
        // SAFETY: Forwarding caller-provided pointers to `libcutils::property_get`.
        return unsafe { real_fn(key, value, default_value) };
    }

    if !default_value.is_null() && !value.is_null() {
        // SAFETY: `default_value` is a caller-provided NUL-terminated C string.
        let bytes = unsafe { CStr::from_ptr(default_value) }.to_bytes();
        let len = bytes.len().min(91);
        // SAFETY: `value` holds at least 92 bytes (`PROP_VALUE_MAX`).
        unsafe {
            ptr::copy_nonoverlapping(bytes.as_ptr() as *const c_char, value, len);
            *value.add(len) = 0;
        }
        return len as c_int;
    }
    0
}

fn main() -> ExitCode {
    logger::init(
        logger::Config::default()
            .with_tag_on_device("FingerprintKebab")
            .with_max_level(log::LevelFilter::Info),
    );
    info!("Starting OnePlus 8T Rust AIDL v4 Fingerprint HAL");

    let config = FingerprintConfig::from_system_properties();
    if config.sensor_type == FingerprintSensorType::UNKNOWN {
        error!("Unrecognized or unset persist.vendor.fingerprint.type");
        return ExitCode::FAILURE;
    }

    let override_mod = get_system_property(PROP_SENSOR_MODULE);
    let Some(hal_device) = GoodixHalDevice::open_with_override(override_mod.as_deref()) else {
        error!("Fingerprint HAL failed to initialize; not registering AIDL service");
        return ExitCode::FAILURE;
    };

    let udfps = UdfpsController::new(SysfsUdfpsBackend::new());
    let service = FingerprintService::new(config, Arc::new(hal_device), udfps);
    set_global_notify_sink(service.notify_dispatcher());

    ProcessState::start_thread_pool();
    let binder_service = BnFingerprint::new_binder(service, BinderFeatures::default());
    if let Err(e) = add_service(SERVICE_INSTANCE, binder_service.as_binder()) {
        error!("Failed to register {SERVICE_INSTANCE}: {e:?}");
        return ExitCode::FAILURE;
    }
    info!("Registered {SERVICE_INSTANCE}");

    ProcessState::join_thread_pool();
    ExitCode::FAILURE
}
