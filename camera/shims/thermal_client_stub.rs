//
// SPDX-FileCopyrightText: The LineageOS Project
// SPDX-License-Identifier: Apache-2.0
//

//! Minimal no-op stub for `libthermalclient.so` required by `libqti-perfd.so`
//! on mainline kernels (which use the mainline thermal AIDL HAL instead of
//! downstream `thermal-engine`).

#![allow(missing_docs, clippy::missing_safety_doc)]

use std::ffi::{c_char, c_int, c_uint, c_void};

#[no_mangle]
pub unsafe extern "C" fn thermal_client_config_query(
    _client_name: *mut c_char,
    _configs: *mut *mut c_void,
) -> c_int {
    0
}

#[no_mangle]
pub unsafe extern "C" fn thermal_client_config_cleanup(
    _configs: *mut c_void,
    _config_size: c_uint,
) {
}

#[no_mangle]
pub unsafe extern "C" fn thermal_client_config_set(
    _client_name: *mut c_char,
    _config_num: c_int,
) -> c_int {
    0
}

#[no_mangle]
pub unsafe extern "C" fn thermal_client_register_callback(
    _client_name: *mut c_char,
    _callback: Option<unsafe extern "C" fn(c_int, *mut c_void, *mut c_void) -> c_int>,
    _data: *mut c_void,
) -> c_int {
    1
}

#[no_mangle]
pub unsafe extern "C" fn thermal_client_request(
    _client_name: *mut c_char,
    _req_data: c_int,
) -> c_int {
    0
}

#[no_mangle]
pub unsafe extern "C" fn thermal_client_unregister_callback(_client_cb_handle: c_int) {}

#[no_mangle]
pub unsafe extern "C" fn thermal_bandwidth_client_request(
    _client_name: *mut c_char,
    _req_data: c_int,
) -> c_int {
    0
}

#[no_mangle]
pub unsafe extern "C" fn thermal_bandwidth_client_cancel_request(_client_name: *mut c_char) {}
