//
// SPDX-FileCopyrightText: The LineageOS Project
// SPDX-License-Identifier: Apache-2.0
//

//! Conversions between AIDL `HardwareAuthToken` and legacy `hw_auth_token_t`.

use android_hardware_keymaster::aidl::android::hardware::keymaster::{
    HardwareAuthToken::HardwareAuthToken, HardwareAuthenticatorType::HardwareAuthenticatorType,
    Timestamp::Timestamp,
};

use crate::ffi::HwAuthToken;

/// Converts an AIDL `HardwareAuthToken` (host endianness) into a legacy
/// `hw_auth_token_t` (big-endian `authenticator_type` and `timestamp`, 32-byte HMAC).
pub fn aidl_to_legacy(token: &HardwareAuthToken) -> HwAuthToken {
    let mut hmac = [0u8; 32];
    let copy_len = token.mac.len().min(hmac.len());
    hmac[..copy_len].copy_from_slice(&token.mac[..copy_len]);

    HwAuthToken {
        version: 0,
        challenge: token.challenge as u64,
        user_id: token.userId as u64,
        authenticator_id: token.authenticatorId as u64,
        authenticator_type: (token.authenticatorType.0 as u32).to_be(),
        timestamp: (token.timestamp.milliSeconds as u64).to_be(),
        hmac,
    }
}

/// Converts a legacy `hw_auth_token_t` back into an AIDL `HardwareAuthToken`.
pub fn legacy_to_aidl(hat: &HwAuthToken) -> HardwareAuthToken {
    let challenge = hat.challenge;
    let user_id = hat.user_id;
    let authenticator_id = hat.authenticator_id;
    let auth_type = u32::from_be(hat.authenticator_type) as i32;
    let ts_ms = u64::from_be(hat.timestamp) as i64;
    let hmac = hat.hmac;

    HardwareAuthToken {
        challenge: challenge as i64,
        userId: user_id as i64,
        authenticatorId: authenticator_id as i64,
        authenticatorType: HardwareAuthenticatorType(auth_type),
        timestamp: Timestamp {
            milliSeconds: ts_ms,
        },
        mac: hmac.to_vec(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_preserves_fields_and_endianness() {
        let mut mac = Vec::with_capacity(32);
        for i in 0..32u8 {
            mac.push(i.wrapping_mul(7).wrapping_add(3));
        }
        let orig = HardwareAuthToken {
            challenge: 0x1122_3344_5566_7788,
            userId: 0x0102_0304_0506_0708,
            authenticatorId: -42,
            authenticatorType: HardwareAuthenticatorType::FINGERPRINT,
            timestamp: Timestamp {
                milliSeconds: 1_700_000_123_456,
            },
            mac: mac.clone(),
        };

        let legacy = aidl_to_legacy(&orig);
        assert_eq!(legacy.version, 0);
        // Verify big-endian wire format expected by QTEE / Gatekeeper / Keymaster.
        let wire_type = legacy.authenticator_type;
        let wire_ts = legacy.timestamp;
        assert_eq!(
            wire_type,
            (HardwareAuthenticatorType::FINGERPRINT.0 as u32).to_be()
        );
        assert_eq!(wire_ts, (1_700_000_123_456u64).to_be());

        let back = legacy_to_aidl(&legacy);
        assert_eq!(back.challenge, orig.challenge);
        assert_eq!(back.userId, orig.userId);
        assert_eq!(back.authenticatorId, orig.authenticatorId);
        assert_eq!(back.authenticatorType, orig.authenticatorType);
        assert_eq!(back.timestamp.milliSeconds, orig.timestamp.milliSeconds);
        assert_eq!(back.mac, mac);
    }

    #[test]
    fn short_and_oversized_macs_are_safely_clamped() {
        let short = HardwareAuthToken {
            mac: vec![0xAA, 0xBB, 0xCC],
            ..Default::default()
        };
        let legacy_short = aidl_to_legacy(&short);
        let hmac_short = legacy_short.hmac;
        assert_eq!(&hmac_short[..3], &[0xAA, 0xBB, 0xCC]);
        assert!(hmac_short[3..].iter().all(|&b| b == 0));

        let oversized = HardwareAuthToken {
            mac: vec![0x55; 128],
            ..Default::default()
        };
        let legacy_over = aidl_to_legacy(&oversized);
        let hmac_over = legacy_over.hmac;
        assert!(hmac_over.iter().all(|&b| b == 0x55));
    }
}
