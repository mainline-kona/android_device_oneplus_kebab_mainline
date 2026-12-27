//
// SPDX-FileCopyrightText: The LineageOS Project
// SPDX-License-Identifier: Apache-2.0
//

//! AIDL V4 `IFingerprint` service implementation.

use std::sync::{Arc, Mutex};

use android_hardware_biometrics_common::aidl::android::hardware::biometrics::common::{
    CommonProps::CommonProps, ComponentInfo::ComponentInfo,
};
use android_hardware_biometrics_fingerprint::aidl::android::hardware::biometrics::fingerprint::{
    IFingerprint::IFingerprint,
    ISession::{BnSession, ISession},
    ISessionCallback::ISessionCallback,
    SensorProps::SensorProps,
};
use binder::{BinderFeatures, ExceptionCode, Interface, Result as BinderResult, Status, Strong};
use log::{error, info};

use crate::config::FingerprintConfig;
use crate::ffi::{FingerprintMsg, HalDevice};
use crate::lockout::LockoutTracker;
use crate::session::{SessionBinder, SessionInner};
use crate::udfps::UdfpsController;

const MAX_ENROLLMENTS_PER_USER: i32 = 5;
const HW_COMPONENT_ID: &str = "fingerprintSensor";
const HW_VERSION: &str = "goodix/g6/kebab";
const FW_VERSION: &str = "1.01";
const SERIAL_NUMBER: &str = "00000001";
const SW_COMPONENT_ID: &str = "matchingAlgorithm";
const SW_VERSION: &str = "goodix/oplus/19805";

pub struct FingerprintService {
    config: FingerprintConfig,
    device: Arc<dyn HalDevice>,
    udfps: Arc<UdfpsController>,
    lockout: Arc<LockoutTracker>,
    active_session: Arc<Mutex<Option<Arc<SessionInner>>>>,
}

impl FingerprintService {
    pub fn new(
        config: FingerprintConfig,
        device: Arc<dyn HalDevice>,
        udfps: Arc<UdfpsController>,
    ) -> Self {
        Self {
            config,
            device,
            udfps,
            lockout: LockoutTracker::new(),
            active_session: Arc::new(Mutex::new(None)),
        }
    }

    pub fn notify_dispatcher(&self) -> Box<dyn Fn(&FingerprintMsg) + Send + Sync> {
        let active = Arc::clone(&self.active_session);
        Box::new(move |msg: &FingerprintMsg| {
            let session = active.lock().unwrap().clone();
            match session {
                Some(s) if !s.is_closed() => s.notify(msg),
                _ => error!("Receiving callbacks before a session is opened."),
            }
        })
    }
}

impl Interface for FingerprintService {}

impl IFingerprint for FingerprintService {
    fn getSensorProps(&self) -> BinderResult<Vec<SensorProps>> {
        let component_info = vec![
            ComponentInfo {
                componentId: HW_COMPONENT_ID.to_string(),
                hardwareVersion: HW_VERSION.to_string(),
                firmwareVersion: FW_VERSION.to_string(),
                serialNumber: SERIAL_NUMBER.to_string(),
                softwareVersion: String::new(),
            },
            ComponentInfo {
                componentId: SW_COMPONENT_ID.to_string(),
                hardwareVersion: String::new(),
                firmwareVersion: String::new(),
                serialNumber: String::new(),
                softwareVersion: SW_VERSION.to_string(),
            },
        ];

        let common_props = CommonProps {
            sensorId: self.config.sensor_id,
            sensorStrength: self.config.sensor_strength,
            maxEnrollmentsPerUser: MAX_ENROLLMENTS_PER_USER,
            componentInfo: component_info,
        };

        info!(
            "sensor type: {:?}, locations: {:?}",
            self.config.sensor_type, self.config.sensor_locations
        );

        Ok(vec![SensorProps {
            commonProps: common_props,
            sensorType: self.config.sensor_type,
            sensorLocations: self
                .config
                .sensor_locations
                .iter()
                .map(|l| l.to_aidl())
                .collect(),
            supportsNavigationGestures: self.config.navigation_gesture,
            supportsDetectInteraction: self.config.detect_interaction,
            halHandlesDisplayTouches: false,
            halControlsIllumination: false,
            touchDetectionParameters: None,
        }])
    }

    fn createSession(
        &self,
        _sensor_id: i32,
        user_id: i32,
        cb: &Strong<dyn ISessionCallback>,
    ) -> BinderResult<Strong<dyn ISession>> {
        let mut guard = self.active_session.lock().unwrap();
        if let Some(existing) = guard.as_ref() {
            if !existing.is_closed() {
                error!("createSession: open session already exists");
                return Err(Status::new_exception(ExceptionCode::ILLEGAL_STATE, None));
            }
        }

        let inner = SessionInner::new(
            Arc::clone(&self.device),
            user_id,
            cb.clone(),
            Arc::clone(&self.lockout),
            Arc::clone(&self.udfps),
        );
        inner.link_to_death();
        *guard = Some(Arc::clone(&inner));

        Ok(BnSession::new_binder(
            SessionBinder { inner },
            BinderFeatures::default(),
        ))
    }
}
