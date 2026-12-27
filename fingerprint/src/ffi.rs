//
// SPDX-FileCopyrightText: The LineageOS Project
// SPDX-License-Identifier: Apache-2.0
//

//! C ABI bindings for the OPlus Goodix optical fingerprint HAL
//! (`fingerprint.19805_goodix9638_G6_3.default.so` / `G6_7.default.so`).
//!
//! All struct offsets are verified against stock OxygenOS 14 `fingerprint_open`
//! (`malloc(400)`) and enforced at compile time via `const` `offset_of!` assertions.

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::mem::{offset_of, size_of};
use std::ptr;
use std::sync::atomic::{AtomicPtr, Ordering};

use log::{error, info, warn};

pub const HARDWARE_MODULE_API_VERSION_2_1: u32 = (2 << 8) | 1;
pub const HAL_MODULE_INFO_SYM: &[u8] = b"HMI\0";

pub const GOODIX_G6_3_LIB: &str = "/vendor/lib64/hw/fingerprint.19805_goodix9638_G6_3.default.so";
pub const GOODIX_G6_7_LIB: &str = "/vendor/lib64/hw/fingerprint.19805_goodix9678_G6_7.default.so";

// Standard AOSP fingerprint_msg_type_t values.
pub const FINGERPRINT_ERROR: i32 = -1;
pub const FINGERPRINT_ACQUIRED: i32 = 1;
pub const FINGERPRINT_TEMPLATE_ENROLLING: i32 = 3;
pub const FINGERPRINT_TEMPLATE_REMOVED: i32 = 4;
pub const FINGERPRINT_AUTHENTICATED: i32 = 5;
pub const FINGERPRINT_TEMPLATE_ENUMERATING: i32 = 6;

// OPlus Goodix optical HAL extended msg->type values (verified via REA on stock OOS 14).
pub const OPLUS_FINGERPRINT_TOUCH_DOWN: i32 = 7;
pub const OPLUS_FINGERPRINT_TOUCH_UP: i32 = 8;
pub const OPLUS_FINGERPRINT_MONITOR_EVENT: i32 = 9;
pub const OPLUS_FINGERPRINT_IMAGE_INFO: i32 = 10;
pub const OPLUS_FINGERPRINT_ENUMERATED: i32 = 11;

// Standard fingerprint_error_t values.
pub const FINGERPRINT_ERROR_HW_UNAVAILABLE: i32 = 1;
pub const FINGERPRINT_ERROR_UNABLE_TO_PROCESS: i32 = 2;
pub const FINGERPRINT_ERROR_TIMEOUT: i32 = 3;
pub const FINGERPRINT_ERROR_NO_SPACE: i32 = 4;
pub const FINGERPRINT_ERROR_CANCELED: i32 = 5;
pub const FINGERPRINT_ERROR_UNABLE_TO_REMOVE: i32 = 6;
pub const FINGERPRINT_ERROR_LOCKOUT: i32 = 7;
pub const FINGERPRINT_ERROR_VENDOR_BASE: i32 = 1000;

// Standard fingerprint_acquired_info_t values.
pub const FINGERPRINT_ACQUIRED_GOOD: i32 = 0;
pub const FINGERPRINT_ACQUIRED_PARTIAL: i32 = 1;
pub const FINGERPRINT_ACQUIRED_INSUFFICIENT: i32 = 2;
pub const FINGERPRINT_ACQUIRED_IMAGER_DIRTY: i32 = 3;
pub const FINGERPRINT_ACQUIRED_TOO_SLOW: i32 = 4;
pub const FINGERPRINT_ACQUIRED_TOO_FAST: i32 = 5;
pub const FINGERPRINT_ACQUIRED_VENDOR_BASE: i32 = 1000;

/// Screen states verified against `goodix::FingerprintCore::setScreenState` (`0x3d924`).
pub const GOODIX_SCREEN_OFF: u32 = 0;
pub const GOODIX_SCREEN_ON: u32 = 1;

#[repr(C)]
pub struct HwModuleMethods {
    pub open: Option<
        unsafe extern "C" fn(
            module: *const HwModule,
            id: *const c_char,
            device: *mut *mut HwDevice,
        ) -> c_int,
    >,
}

#[repr(C)]
pub struct HwModule {
    pub tag: u32,
    pub module_api_version: u16,
    pub hal_api_version: u16,
    pub id: *const c_char,
    pub name: *const c_char,
    pub author: *const c_char,
    pub methods: *const HwModuleMethods,
    pub dso: *mut c_void,
    pub reserved: [u64; 32 - 7],
}

#[repr(C)]
pub struct HwDevice {
    pub tag: u32,
    pub version: u32,
    pub module: *mut HwModule,
    pub reserved: [u64; 12],
    pub close: Option<unsafe extern "C" fn(device: *mut HwDevice) -> c_int>,
}

#[repr(C, packed)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HwAuthToken {
    pub version: u8,
    pub challenge: u64,
    pub user_id: u64,
    pub authenticator_id: u64,
    pub authenticator_type: u32,
    pub timestamp: u64,
    pub hmac: [u8; 32],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FingerprintFingerId {
    pub gid: u32,
    pub fid: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FingerprintEnroll {
    pub finger: FingerprintFingerId,
    pub samples_remaining: u32,
    pub msg: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FingerprintIterator {
    pub finger: FingerprintFingerId,
    pub remaining_templates: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FingerprintAcquired {
    pub acquired_info: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FingerprintAuthenticated {
    pub finger: FingerprintFingerId,
    pub hat: HwAuthToken,
}

/// OPlus Goodix batch enumeration payload (`msg->type == 11`, starts at `msg + 0x08`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct OplusFingerprintEnumerated {
    pub fingers: [FingerprintFingerId; 5],
    pub count: u32,
    pub gid: u32,
}

/// OPlus Goodix image quality / match score telemetry (`msg->type == 10`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct OplusImageInfo {
    pub info_type: i32,
    pub quality: i32,
    pub match_score: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union FingerprintMsgData {
    pub error: i32,
    pub enroll: FingerprintEnroll,
    pub enumerated: FingerprintIterator,
    pub removed: FingerprintIterator,
    pub acquired: FingerprintAcquired,
    pub authenticated: FingerprintAuthenticated,
    pub oplus_enumerated: OplusFingerprintEnumerated,
    pub image_info: OplusImageInfo,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FingerprintMsg {
    pub msg_type: i32,
    pub data: FingerprintMsgData,
}

pub type FingerprintNotifyFn = unsafe extern "C" fn(msg: *const FingerprintMsg);

#[repr(C)]
pub struct FingerprintDevice {
    pub common: HwDevice,                    // 0x000
    pub notify: Option<FingerprintNotifyFn>, // 0x078
    pub set_notify: Option<
        unsafe extern "C" fn(dev: *mut FingerprintDevice, notify: FingerprintNotifyFn) -> c_int,
    >, // 0x080
    pub pre_enroll: Option<unsafe extern "C" fn(dev: *mut FingerprintDevice) -> u64>, // 0x088
    pub enroll: Option<
        unsafe extern "C" fn(
            dev: *mut FingerprintDevice,
            hat: *const HwAuthToken,
            gid: u32,
            timeout_sec: u32,
        ) -> c_int,
    >, // 0x090
    pub post_enroll: Option<unsafe extern "C" fn(dev: *mut FingerprintDevice) -> c_int>, // 0x098
    pub get_authenticator_id: Option<unsafe extern "C" fn(dev: *mut FingerprintDevice) -> u64>, // 0x0a0
    pub cancel: Option<unsafe extern "C" fn(dev: *mut FingerprintDevice) -> c_int>, // 0x0a8
    pub enumerate: Option<unsafe extern "C" fn(dev: *mut FingerprintDevice) -> c_int>, // 0x0b0
    pub remove:
        Option<unsafe extern "C" fn(dev: *mut FingerprintDevice, gid: u32, fid: u32) -> c_int>, // 0x0b8
    pub set_active_group: Option<
        unsafe extern "C" fn(
            dev: *mut FingerprintDevice,
            gid: u32,
            store_path: *const c_char,
        ) -> c_int,
    >, // 0x0c0
    pub authenticate: Option<
        unsafe extern "C" fn(dev: *mut FingerprintDevice, operation_id: u64, gid: u32) -> c_int,
    >, // 0x0c8

    // OPlus Goodix optical HAL extensions (verified against fingerprint.19805_goodix9638_G6_3).
    pub oplus_pad0: [*mut c_void; 5], // 0x0d0..0x0f0
    pub pause_enroll: Option<unsafe extern "C" fn(dev: *mut FingerprintDevice) -> c_int>, // 0x0f8
    pub continue_enroll: Option<unsafe extern "C" fn(dev: *mut FingerprintDevice) -> c_int>, // 0x100
    pub oplus_pad1: [*mut c_void; 6], // 0x108..0x130
    pub set_screen_state:
        Option<unsafe extern "C" fn(dev: *mut FingerprintDevice, state: u32) -> c_int>, // 0x138
    pub touch_down: Option<unsafe extern "C" fn(dev: *mut FingerprintDevice) -> c_int>, // 0x140
    pub touch_up: Option<unsafe extern "C" fn(dev: *mut FingerprintDevice) -> c_int>, // 0x148
    pub send_fingerprint_cmd: Option<
        unsafe extern "C" fn(
            dev: *mut FingerprintDevice,
            cmd_id: i32,
            in_buf: *mut i8,
            size: u32,
        ) -> c_int,
    >, // 0x150
    pub oplus_pad3: [*mut c_void; 2], // 0x158..0x160
    pub set_icon_hide_status:
        Option<unsafe extern "C" fn(dev: *mut FingerprintDevice, hide: i32) -> c_int>, // 0x168
    pub reserved: [*mut c_void; 4],   // 0x170..0x188
}

// Compile-time ABI layout verification against stock OOS 14 Goodix HAL.
const _: () = {
    assert!(size_of::<HwDevice>() == 0x78);
    assert!(size_of::<HwAuthToken>() == 69);
    assert!(offset_of!(FingerprintMsg, data) == 0x08);
    assert!(offset_of!(OplusFingerprintEnumerated, count) == 0x28);
    assert!(offset_of!(FingerprintDevice, set_notify) == 0x80);
    assert!(offset_of!(FingerprintDevice, authenticate) == 0xc8);
    assert!(offset_of!(FingerprintDevice, pause_enroll) == 0xf8);
    assert!(offset_of!(FingerprintDevice, continue_enroll) == 0x100);
    assert!(offset_of!(FingerprintDevice, set_screen_state) == 0x138);
    assert!(offset_of!(FingerprintDevice, touch_down) == 0x140);
    assert!(offset_of!(FingerprintDevice, touch_up) == 0x148);
    assert!(offset_of!(FingerprintDevice, send_fingerprint_cmd) == 0x150);
    assert!(offset_of!(FingerprintDevice, set_icon_hide_status) == 0x168);
    assert!(size_of::<FingerprintDevice>() == 400);
};

/// Safe Rust abstraction over `fingerprint_device_t` so the AIDL HAL and unit tests
/// share the exact same session logic without touching raw pointers outside `ffi.rs`.
pub trait HalDevice: Send + Sync {
    fn pre_enroll(&self) -> u64;
    fn enroll(&self, hat: &HwAuthToken, gid: u32, timeout_sec: u32) -> i32;
    fn post_enroll(&self) -> i32;
    fn get_authenticator_id(&self) -> u64;
    fn cancel(&self) -> i32;
    fn enumerate(&self) -> i32;
    fn remove(&self, gid: u32, fid: u32) -> i32;
    fn set_active_group(&self, gid: u32, store_path: &str) -> i32;
    fn authenticate(&self, operation_id: u64, gid: u32) -> i32;
    fn set_screen_state(&self, state: u32) -> i32;
}

/// Global notify trampoline slot registered with Goodix's C callback.
type NotifySink = Box<dyn Fn(&FingerprintMsg) + Send + Sync>;
static NOTIFY_SINK: AtomicPtr<NotifySink> = AtomicPtr::new(ptr::null_mut());

pub fn set_global_notify_sink(sink: NotifySink) {
    let boxed = Box::into_raw(Box::new(sink));
    let old = NOTIFY_SINK.swap(boxed, Ordering::AcqRel);
    if !old.is_null() {
        // SAFETY: `old` was previously allocated with `Box::into_raw` and is no longer
        // published to new readers. Note: in production, `set_global_notify_sink` is called
        // once per service lifetime before `set_notify`.
        unsafe {
            drop(Box::from_raw(old));
        }
    }
}

unsafe extern "C" fn goodix_notify_trampoline(msg: *const FingerprintMsg) {
    if msg.is_null() {
        return;
    }
    let sink_ptr = NOTIFY_SINK.load(Ordering::Acquire);
    if sink_ptr.is_null() {
        return;
    }
    // SAFETY: `sink_ptr` was initialized before `set_notify` registered this trampoline.
    let sink = unsafe { &*sink_ptr };
    // SAFETY: `msg` was checked non-null above and is valid for this callback frame.
    let msg_ref = unsafe { &*msg };
    sink(msg_ref);
}

/// Live `dlopen`-backed wrapper around the vendor Goodix `fingerprint_device_t`.
pub struct GoodixHalDevice {
    device: *mut FingerprintDevice,
    dl_handle: *mut c_void,
}

// SAFETY: Goodix's `fingerprint_device_t` methods are designed to be invoked across
// Binder threads and serialize internally via `EventCenter` / mutexes.
unsafe impl Send for GoodixHalDevice {}
// SAFETY: Goodix serializes concurrent calls internally via `EventCenter` / mutexes.
unsafe impl Sync for GoodixHalDevice {}

impl GoodixHalDevice {
    pub fn open_with_override(override_mod: Option<&str>) -> Option<Self> {
        let (first, second) = match override_mod {
            Some("G6_7") | Some("gfp9678") => (GOODIX_G6_7_LIB, GOODIX_G6_3_LIB),
            _ => (GOODIX_G6_3_LIB, GOODIX_G6_7_LIB),
        };

        if let Some(dev) = Self::open_lib(first) {
            return Some(dev);
        }
        warn!("Primary Goodix module {first} failed, trying fallback {second}");
        Self::open_lib(second)
    }

    fn open_lib(path: &str) -> Option<Self> {
        info!("Opening Goodix fingerprint HAL library: {path}");
        let c_path = CString::new(path).ok()?;

        // SAFETY: Standard POSIX dlopen/dlsym of the vendor HAL shared object.
        unsafe {
            let handle = libc::dlopen(c_path.as_ptr(), libc::RTLD_NOW);
            if handle.is_null() {
                let err = dlerror_str();
                error!("dlopen({path}) failed: {err}");
                return None;
            }

            let sym = libc::dlsym(handle, HAL_MODULE_INFO_SYM.as_ptr() as *const c_char);
            if sym.is_null() {
                error!("dlsym(HMI) in {path} failed: {}", dlerror_str());
                libc::dlclose(handle);
                return None;
            }

            let hw_mdl = sym as *const HwModule;
            let methods = (*hw_mdl).methods;
            let open_fn = if methods.is_null() {
                None
            } else {
                (*methods).open
            };
            let Some(open_fn) = open_fn else {
                error!("No valid open method in {path}");
                libc::dlclose(handle);
                return None;
            };

            let mut hw_dev: *mut HwDevice = ptr::null_mut();
            let err = open_fn(hw_mdl, ptr::null(), &mut hw_dev);
            if err != 0 || hw_dev.is_null() {
                error!("Can't open fingerprint methods in {path}, error: {err}");
                libc::dlclose(handle);
                return None;
            }

            if (*hw_dev).version != HARDWARE_MODULE_API_VERSION_2_1 {
                error!(
                    "Wrong fp version in {path}. Expected 0x{:x}, got 0x{:x}",
                    HARDWARE_MODULE_API_VERSION_2_1,
                    (*hw_dev).version
                );
                if let Some(close_fn) = (*hw_dev).close {
                    close_fn(hw_dev);
                }
                libc::dlclose(handle);
                return None;
            }

            let fp_dev = hw_dev as *mut FingerprintDevice;
            let Some(set_notify_fn) = (*fp_dev).set_notify else {
                error!("Missing set_notify in {path}");
                if let Some(close_fn) = (*hw_dev).close {
                    close_fn(hw_dev);
                }
                libc::dlclose(handle);
                return None;
            };

            let err = set_notify_fn(fp_dev, goodix_notify_trampoline);
            if err != 0 {
                error!("Can't register fingerprint module callback in {path}, error: {err}");
                if let Some(close_fn) = (*hw_dev).close {
                    close_fn(hw_dev);
                }
                libc::dlclose(handle);
                return None;
            }

            info!("Opened Goodix fingerprint HAL: {path}");
            Some(Self {
                device: fp_dev,
                dl_handle: handle,
            })
        }
    }
}

impl Drop for GoodixHalDevice {
    fn drop(&mut self) {
        // SAFETY: `self.device` and `self.dl_handle` were opened by `open_lib` and closed once.
        unsafe {
            if !self.device.is_null() {
                if let Some(close_fn) = (*self.device).common.close {
                    let err = close_fn(self.device as *mut HwDevice);
                    if err != 0 {
                        error!("Can't close fingerprint module, error: {err}");
                    }
                }
                self.device = ptr::null_mut();
            }
            if !self.dl_handle.is_null() {
                libc::dlclose(self.dl_handle);
                self.dl_handle = ptr::null_mut();
            }
        }
    }
}

impl HalDevice for GoodixHalDevice {
    fn pre_enroll(&self) -> u64 {
        // SAFETY: `self.device` is a valid opened Goodix `fingerprint_device_t`.
        unsafe { (*self.device).pre_enroll.map_or(0, |f| f(self.device)) }
    }

    fn enroll(&self, hat: &HwAuthToken, gid: u32, timeout_sec: u32) -> i32 {
        // SAFETY: `self.device` is valid and `hat` points to a valid `HwAuthToken`.
        unsafe {
            (*self.device).enroll.map_or(-libc::ENOSYS, |f| {
                f(self.device, hat as *const _, gid, timeout_sec)
            })
        }
    }

    fn post_enroll(&self) -> i32 {
        // SAFETY: `self.device` is a valid opened Goodix `fingerprint_device_t`.
        unsafe {
            (*self.device)
                .post_enroll
                .map_or(-libc::ENOSYS, |f| f(self.device))
        }
    }

    fn get_authenticator_id(&self) -> u64 {
        // SAFETY: `self.device` is a valid opened Goodix `fingerprint_device_t`.
        unsafe {
            (*self.device)
                .get_authenticator_id
                .map_or(0, |f| f(self.device))
        }
    }

    fn cancel(&self) -> i32 {
        // SAFETY: `self.device` is a valid opened Goodix `fingerprint_device_t`.
        unsafe {
            (*self.device)
                .cancel
                .map_or(-libc::ENOSYS, |f| f(self.device))
        }
    }

    fn enumerate(&self) -> i32 {
        // SAFETY: `self.device` is a valid opened Goodix `fingerprint_device_t`.
        unsafe {
            (*self.device)
                .enumerate
                .map_or(-libc::ENOSYS, |f| f(self.device))
        }
    }

    fn remove(&self, gid: u32, fid: u32) -> i32 {
        // SAFETY: `self.device` is a valid opened Goodix `fingerprint_device_t`.
        unsafe {
            (*self.device)
                .remove
                .map_or(-libc::ENOSYS, |f| f(self.device, gid, fid))
        }
    }

    fn set_active_group(&self, gid: u32, store_path: &str) -> i32 {
        let Ok(c_path) = CString::new(store_path) else {
            return -libc::EINVAL;
        };
        // SAFETY: `self.device` is valid and `c_path` is a NUL-terminated C string.
        unsafe {
            (*self.device)
                .set_active_group
                .map_or(-libc::ENOSYS, |f| f(self.device, gid, c_path.as_ptr()))
        }
    }

    fn authenticate(&self, operation_id: u64, gid: u32) -> i32 {
        // SAFETY: `self.device` is a valid opened Goodix `fingerprint_device_t`.
        unsafe {
            (*self.device)
                .authenticate
                .map_or(-libc::ENOSYS, |f| f(self.device, operation_id, gid))
        }
    }

    fn set_screen_state(&self, state: u32) -> i32 {
        // SAFETY: `self.device` is a valid opened Goodix `fingerprint_device_t`.
        unsafe {
            (*self.device)
                .set_screen_state
                .map_or(0, |f| f(self.device, state))
        }
    }
}

fn dlerror_str() -> String {
    // SAFETY: `dlerror` returns NULL or a valid NUL-terminated error string.
    unsafe {
        let ptr = libc::dlerror();
        if ptr.is_null() {
            "unknown dlerror".to_string()
        } else {
            CStr::from_ptr(ptr).to_string_lossy().into_owned()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn abi_offsets_match_stock_goodix_hal() {
        assert_eq!(size_of::<HwDevice>(), 0x78);
        assert_eq!(size_of::<HwAuthToken>(), 69);
        assert_eq!(offset_of!(FingerprintMsg, data), 0x08);
        assert_eq!(offset_of!(OplusFingerprintEnumerated, count), 0x28);
        assert_eq!(offset_of!(FingerprintDevice, set_notify), 0x80);
        assert_eq!(offset_of!(FingerprintDevice, authenticate), 0xc8);
        assert_eq!(offset_of!(FingerprintDevice, pause_enroll), 0xf8);
        assert_eq!(offset_of!(FingerprintDevice, continue_enroll), 0x100);
        assert_eq!(offset_of!(FingerprintDevice, set_screen_state), 0x138);
        assert_eq!(offset_of!(FingerprintDevice, touch_down), 0x140);
        assert_eq!(offset_of!(FingerprintDevice, touch_up), 0x148);
        assert_eq!(offset_of!(FingerprintDevice, send_fingerprint_cmd), 0x150);
        assert_eq!(offset_of!(FingerprintDevice, set_icon_hide_status), 0x168);
        assert_eq!(size_of::<FingerprintDevice>(), 400);
    }
}
