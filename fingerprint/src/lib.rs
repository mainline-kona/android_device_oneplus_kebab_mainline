//
// SPDX-FileCopyrightText: The LineageOS Project
// SPDX-License-Identifier: Apache-2.0
//

//! Core library for the OnePlus 8T (`kebab_mainline`) Rust AIDL v4 Fingerprint HAL.

#![allow(missing_docs)]

pub mod config;
pub mod ffi;
pub mod fingerprint;
pub mod hat;
pub mod lockout;
pub mod session;
pub mod udfps;
