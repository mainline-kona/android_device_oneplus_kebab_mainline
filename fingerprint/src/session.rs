//
// SPDX-FileCopyrightText: The LineageOS Project
// SPDX-License-Identifier: Apache-2.0
//

//! AIDL V4 `ISession` and `ICancellationSignal` implementation.

use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};

use android_hardware_biometrics_common::aidl::android::hardware::biometrics::common::{
    DisplayState::DisplayState,
    ICancellationSignal::{BnCancellationSignal, ICancellationSignal},
    OperationContext::OperationContext,
};
use android_hardware_biometrics_fingerprint::aidl::android::hardware::biometrics::fingerprint::{
    AcquiredInfo::AcquiredInfo, Error::Error, ISession::ISession,
    ISessionCallback::ISessionCallback, PointerContext::PointerContext,
};
use android_hardware_keymaster::aidl::android::hardware::keymaster::HardwareAuthToken::HardwareAuthToken;
use binder::{
    BinderFeatures, DeathRecipient, ExceptionCode, IBinder, Interface, Result as BinderResult,
    Status, Strong,
};
use log::{debug, error, info, warn};

use crate::ffi::{
    FingerprintMsg, HalDevice, FINGERPRINT_ACQUIRED, FINGERPRINT_ACQUIRED_GOOD,
    FINGERPRINT_ACQUIRED_IMAGER_DIRTY, FINGERPRINT_ACQUIRED_INSUFFICIENT,
    FINGERPRINT_ACQUIRED_PARTIAL, FINGERPRINT_ACQUIRED_TOO_FAST, FINGERPRINT_ACQUIRED_TOO_SLOW,
    FINGERPRINT_ACQUIRED_VENDOR_BASE, FINGERPRINT_AUTHENTICATED, FINGERPRINT_ERROR,
    FINGERPRINT_ERROR_CANCELED, FINGERPRINT_ERROR_HW_UNAVAILABLE, FINGERPRINT_ERROR_LOCKOUT,
    FINGERPRINT_ERROR_NO_SPACE, FINGERPRINT_ERROR_TIMEOUT, FINGERPRINT_ERROR_UNABLE_TO_PROCESS,
    FINGERPRINT_ERROR_UNABLE_TO_REMOVE, FINGERPRINT_ERROR_VENDOR_BASE,
    FINGERPRINT_TEMPLATE_ENROLLING, FINGERPRINT_TEMPLATE_ENUMERATING, FINGERPRINT_TEMPLATE_REMOVED,
    GOODIX_SCREEN_OFF, GOODIX_SCREEN_ON, OPLUS_FINGERPRINT_ENUMERATED,
    OPLUS_FINGERPRINT_IMAGE_INFO, OPLUS_FINGERPRINT_MONITOR_EVENT, OPLUS_FINGERPRINT_TOUCH_DOWN,
    OPLUS_FINGERPRINT_TOUCH_UP,
};
use crate::hat::{aidl_to_legacy, legacy_to_aidl};
use crate::lockout::{LockoutMode, LockoutTracker};
use crate::udfps::UdfpsController;

const ENUMERATE_TIMEOUT: Duration = Duration::from_millis(1500);
const ENROLL_TIMEOUT_SEC: u32 = 60;

#[derive(Default)]
struct EnumerateState {
    done: bool,
    enrollments: Vec<i32>,
}

pub struct SessionInner {
    device: Arc<dyn HalDevice>,
    user_id: i32,
    cb: Strong<dyn ISessionCallback>,
    lockout: Arc<LockoutTracker>,
    udfps: Arc<UdfpsController>,
    closed: AtomicBool,
    auth_active: AtomicBool,
    last_screen_state: AtomicI32,
    enumerate_state: Mutex<EnumerateState>,
    enumerate_cv: Condvar,
    death_recipient: Mutex<Option<DeathRecipient>>,
}

impl SessionInner {
    pub fn new(
        device: Arc<dyn HalDevice>,
        user_id: i32,
        cb: Strong<dyn ISessionCallback>,
        lockout: Arc<LockoutTracker>,
        udfps: Arc<UdfpsController>,
    ) -> Arc<Self> {
        let store_path = format!("/data/vendor_de/{user_id}/fpdata/");
        let rc = device.set_active_group(user_id as u32, &store_path);
        if rc != 0 {
            warn!("set_active_group(user={user_id}, path={store_path}) returned {rc}");
        }

        Arc::new(Self {
            device,
            user_id,
            cb,
            lockout,
            udfps,
            closed: AtomicBool::new(false),
            auth_active: AtomicBool::new(false),
            last_screen_state: AtomicI32::new(-1),
            enumerate_state: Mutex::new(EnumerateState::default()),
            enumerate_cv: Condvar::new(),
            death_recipient: Mutex::new(None),
        })
    }

    pub fn link_to_death(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        let mut recipient = DeathRecipient::new(move || {
            info!("FingerprintService client died; closing session");
            if let Some(session) = weak.upgrade() {
                if !session.is_closed() {
                    let _ = session.close_internal();
                }
            }
        });
        if let Err(e) = self.cb.as_binder().link_to_death(&mut recipient) {
            warn!("Failed to link_to_death on ISessionCallback: {e:?}");
            return;
        }
        *self.death_recipient.lock().unwrap() = Some(recipient);
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    pub fn close_internal(&self) -> BinderResult<()> {
        if self.closed.swap(true, Ordering::AcqRel) {
            return Ok(());
        }
        self.auth_active.store(false, Ordering::Release);
        self.udfps.set_finger_down(false);
        self.udfps.set_enroll_hbm(false);
        self.lockout.abort_timer();
        // Wake any blocked enumerateEnrollments() waiter.
        {
            let mut st = self.enumerate_state.lock().unwrap();
            st.done = true;
            self.enumerate_cv.notify_all();
        }
        let _ = self.cb.onSessionClosed();
        *self.death_recipient.lock().unwrap() = None;
        Ok(())
    }

    pub fn cancel_internal(&self) -> BinderResult<()> {
        self.auth_active.store(false, Ordering::Release);
        self.udfps.set_finger_down(false);
        self.udfps.set_enroll_hbm(false);
        let ret = self.device.cancel();
        if ret == 0 {
            let _ = self.cb.onError(Error::CANCELED, 0);
            Ok(())
        } else {
            Err(Status::new_service_specific_error(ret, None))
        }
    }

    fn apply_screen_context(&self, ctx: &OperationContext) {
        let state = if ctx.isAod
            || ctx.displayState == DisplayState::AOD
            || ctx.displayState == DisplayState::NO_UI
        {
            GOODIX_SCREEN_OFF
        } else {
            GOODIX_SCREEN_ON
        };

        let prev = self.last_screen_state.swap(state as i32, Ordering::AcqRel);
        if prev != state as i32 {
            let rc = self.device.set_screen_state(state);
            debug!("set_screen_state({state}) -> {rc}");
            if state == GOODIX_SCREEN_OFF {
                self.udfps.set_dimlayer_hbm(false);
            } else if self.auth_active.load(Ordering::Acquire) {
                self.udfps.set_dimlayer_hbm(true);
            }
        }
    }

    fn check_sensor_lockout(self: &Arc<Self>) -> bool {
        match self.lockout.get_mode() {
            LockoutMode::Permanent => {
                error!("Fail: lockout permanent");
                let _ = self.cb.onLockoutPermanent();
                self.lockout.abort_timer();
                true
            }
            LockoutMode::Timed => {
                let time_left = self.lockout.get_time_left_ms();
                error!("Fail: lockout timed: {time_left}ms");
                let _ = self.cb.onLockoutTimed(time_left);
                let weak = Arc::downgrade(self);
                self.lockout.ensure_timer_started(time_left, weak, |sess| {
                    if !sess.is_closed() {
                        let _ = sess.cb.onLockoutCleared();
                    }
                });
                true
            }
            LockoutMode::None => false,
        }
    }

    fn make_cancellation_signal(self: &Arc<Self>) -> Strong<dyn ICancellationSignal> {
        BnCancellationSignal::new_binder(
            CancellationSignalImpl {
                session: Arc::downgrade(self),
            },
            BinderFeatures::default(),
        )
    }

    pub fn notify(self: &Arc<Self>, msg: &FingerprintMsg) {
        if self.is_closed() {
            return;
        }

        // SAFETY: Field access on `msg.data` matches `msg.msg_type` per `fingerprint.h`
        // and stock OOS 14 `vendor.oplus.hardware.biometrics.fingerprint@2.1-service`.
        unsafe {
            match msg.msg_type {
                FINGERPRINT_ERROR => {
                    let (err, vendor_code) = vendor_error_filter(msg.data.error);
                    debug!("onError({err:?}, {vendor_code})");
                    let _ = self.cb.onError(err, vendor_code);
                    self.auth_active.store(false, Ordering::Release);
                    self.udfps.set_finger_down(false);
                    self.udfps.set_enroll_hbm(false);
                }
                FINGERPRINT_ACQUIRED => {
                    let (info, vendor_code) =
                        vendor_acquired_filter(msg.data.acquired.acquired_info);
                    debug!("onAcquired({info:?}, {vendor_code})");
                    // Goodix reports finger down/up as vendor codes (1001/1002); forwarding
                    // them makes SystemUI drop UDFPS illumination mid-capture.
                    if info != AcquiredInfo::VENDOR {
                        let _ = self.cb.onAcquired(info, vendor_code);
                    }
                }
                FINGERPRINT_TEMPLATE_ENROLLING => {
                    let e = msg.data.enroll;
                    debug!(
                        "onEnrollResult(fid={}, gid={}, rem={})",
                        e.finger.fid, e.finger.gid, e.samples_remaining
                    );
                    let _ = self
                        .cb
                        .onEnrollmentProgress(e.finger.fid as i32, e.samples_remaining as i32);
                    if e.samples_remaining == 0 {
                        self.udfps.set_finger_down(false);
                        self.udfps.set_enroll_hbm(false);
                    }
                }
                FINGERPRINT_TEMPLATE_REMOVED => {
                    let r = msg.data.removed;
                    debug!(
                        "onRemove(fid={}, gid={}, rem={})",
                        r.finger.fid, r.finger.gid, r.remaining_templates
                    );
                    let _ = self.cb.onEnrollmentsRemoved(&[r.finger.fid as i32]);
                }
                FINGERPRINT_AUTHENTICATED => {
                    let a = msg.data.authenticated;
                    debug!(
                        "onAuthenticated(fid={}, gid={})",
                        a.finger.fid, a.finger.gid
                    );
                    if a.finger.fid != 0 {
                        self.auth_active.store(false, Ordering::Release);
                        self.udfps.log_auth_latency(true, a.finger.fid);
                        self.udfps.set_dimlayer_hbm(false);
                        let hat = legacy_to_aidl(&a.hat);
                        let _ = self.cb.onAuthenticationSucceeded(a.finger.fid as i32, &hat);
                        self.lockout.reset(true);
                    } else {
                        self.udfps.log_auth_latency(false, 0);
                        let _ = self.cb.onAuthenticationFailed();
                        self.lockout.add_failed_attempt();
                        self.check_sensor_lockout();
                    }
                    self.udfps.set_finger_down(false);
                }
                FINGERPRINT_TEMPLATE_ENUMERATING => {
                    let e = msg.data.enumerated;
                    debug!(
                        "onEnumerate(fid={}, gid={}, rem={})",
                        e.finger.fid, e.finger.gid, e.remaining_templates
                    );
                    let completed = {
                        let mut st = self.enumerate_state.lock().unwrap();
                        if !st.done {
                            if e.finger.fid != 0 {
                                st.enrollments.push(e.finger.fid as i32);
                            }
                            if e.remaining_templates == 0 {
                                st.done = true;
                                Some(std::mem::take(&mut st.enrollments))
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    };
                    if let Some(list) = completed {
                        let _ = self.cb.onEnrollmentsEnumerated(&list);
                        self.enumerate_cv.notify_all();
                    }
                }
                OPLUS_FINGERPRINT_ENUMERATED => {
                    // OPlus Goodix HALs (19805 G6_3/G6_7) send all enrolled templates in a
                    // single batch callback with msg->type == 11.
                    let batch = msg.data.oplus_enumerated;
                    let count = (batch.count as usize).min(5);
                    let completed = {
                        let mut st = self.enumerate_state.lock().unwrap();
                        if !st.done {
                            let mut list = Vec::with_capacity(count);
                            for i in 0..count {
                                let fid = batch.fingers[i].fid;
                                let gid = batch.fingers[i].gid;
                                info!("onOplusEnumerate[{i}/{count}](fid={fid}, gid={gid})");
                                if fid != 0 {
                                    list.push(fid as i32);
                                }
                            }
                            st.enrollments.clear();
                            st.done = true;
                            Some(list)
                        } else {
                            None
                        }
                    };
                    if let Some(list) = completed {
                        info!(
                            "onOplusEnumerate: reporting {} enrolled template(s)",
                            list.len()
                        );
                        let _ = self.cb.onEnrollmentsEnumerated(&list);
                        self.enumerate_cv.notify_all();
                    }
                }
                OPLUS_FINGERPRINT_IMAGE_INFO => {
                    let img = msg.data.image_info;
                    info!(
                        "onImageInfoAcquired(type={}, quality={}, match_score={})",
                        img.info_type, img.quality, img.match_score
                    );
                }
                OPLUS_FINGERPRINT_TOUCH_DOWN => debug!("onTouchDown()"),
                OPLUS_FINGERPRINT_TOUCH_UP => debug!("onTouchUp()"),
                OPLUS_FINGERPRINT_MONITOR_EVENT => debug!("onMonitorEventTriggered()"),
                // Goodix hypnus CPU boost request (msg->type == 200) -> PowerHAL INTERACTION boost.
                200 => self.udfps.boost_interaction(crate::udfps::UNLOCK_BOOST_MS),
                // Goodix internal MDM/DCS telemetry / big-core affinity hints.
                other @ (14 | 201 | 203 | 1004) => {
                    debug!("Goodix telemetry fingerprint_msg_t type={other}")
                }
                other => warn!("Unhandled fingerprint_msg_t type={other}"),
            }
        }
    }
}

pub fn vendor_error_filter(error: i32) -> (Error, i32) {
    match error {
        FINGERPRINT_ERROR_HW_UNAVAILABLE => (Error::HW_UNAVAILABLE, 0),
        FINGERPRINT_ERROR_UNABLE_TO_PROCESS => (Error::UNABLE_TO_PROCESS, 0),
        FINGERPRINT_ERROR_TIMEOUT => (Error::TIMEOUT, 0),
        FINGERPRINT_ERROR_NO_SPACE => (Error::NO_SPACE, 0),
        FINGERPRINT_ERROR_CANCELED => (Error::CANCELED, 0),
        FINGERPRINT_ERROR_UNABLE_TO_REMOVE => (Error::UNABLE_TO_REMOVE, 0),
        FINGERPRINT_ERROR_LOCKOUT => (Error::VENDOR, FINGERPRINT_ERROR_LOCKOUT),
        e if e >= FINGERPRINT_ERROR_VENDOR_BASE => {
            (Error::VENDOR, e - FINGERPRINT_ERROR_VENDOR_BASE)
        }
        other => {
            error!("Unknown error from fingerprint vendor library: {other}");
            (Error::UNABLE_TO_PROCESS, 0)
        }
    }
}

pub fn vendor_acquired_filter(info: i32) -> (AcquiredInfo, i32) {
    match info {
        FINGERPRINT_ACQUIRED_GOOD => (AcquiredInfo::GOOD, 0),
        FINGERPRINT_ACQUIRED_PARTIAL => (AcquiredInfo::PARTIAL, 0),
        FINGERPRINT_ACQUIRED_INSUFFICIENT => (AcquiredInfo::INSUFFICIENT, 0),
        FINGERPRINT_ACQUIRED_IMAGER_DIRTY => (AcquiredInfo::SENSOR_DIRTY, 0),
        FINGERPRINT_ACQUIRED_TOO_SLOW => (AcquiredInfo::TOO_SLOW, 0),
        FINGERPRINT_ACQUIRED_TOO_FAST => (AcquiredInfo::TOO_FAST, 0),
        i if i >= FINGERPRINT_ACQUIRED_VENDOR_BASE => {
            (AcquiredInfo::VENDOR, i - FINGERPRINT_ACQUIRED_VENDOR_BASE)
        }
        other => {
            error!("Unknown acquired message from fingerprint vendor library: {other}");
            (AcquiredInfo::UNKNOWN, 0)
        }
    }
}

pub struct SessionBinder {
    pub inner: Arc<SessionInner>,
}

impl Interface for SessionBinder {}

impl ISession for SessionBinder {
    fn generateChallenge(&self) -> BinderResult<()> {
        let challenge = self.inner.device.pre_enroll();
        info!("generateChallenge: {challenge}");
        let _ = self.inner.cb.onChallengeGenerated(challenge as i64);
        Ok(())
    }

    fn revokeChallenge(&self, challenge: i64) -> BinderResult<()> {
        info!("revokeChallenge: {challenge}");
        self.inner.udfps.set_finger_down(false);
        self.inner.udfps.set_enroll_hbm(false);
        self.inner.device.post_enroll();
        let _ = self.inner.cb.onChallengeRevoked(challenge);
        Ok(())
    }

    fn enroll(&self, hat: &HardwareAuthToken) -> BinderResult<Strong<dyn ICancellationSignal>> {
        let legacy_hat = aidl_to_legacy(hat);
        self.inner.udfps.set_enroll_hbm(true);
        let err =
            self.inner
                .device
                .enroll(&legacy_hat, self.inner.user_id as u32, ENROLL_TIMEOUT_SEC);
        if err != 0 {
            error!("enroll failed: {err}");
            self.inner.udfps.set_enroll_hbm(false);
            let _ = self.inner.cb.onError(Error::UNABLE_TO_PROCESS, err);
        }
        Ok(self.inner.make_cancellation_signal())
    }

    fn authenticate(&self, operation_id: i64) -> BinderResult<Strong<dyn ICancellationSignal>> {
        self.inner.check_sensor_lockout();
        let err = self
            .inner
            .device
            .authenticate(operation_id as u64, self.inner.user_id as u32);
        if err != 0 {
            error!("authenticate failed: {err}");
            self.inner.auth_active.store(false, Ordering::Release);
            self.inner.udfps.set_dimlayer_hbm(false);
            let _ = self.inner.cb.onError(Error::UNABLE_TO_PROCESS, err);
        } else {
            self.inner.auth_active.store(true, Ordering::Release);
            if self.inner.last_screen_state.load(Ordering::Acquire) != GOODIX_SCREEN_OFF as i32 {
                self.inner.udfps.set_dimlayer_hbm(true);
            }
        }
        Ok(self.inner.make_cancellation_signal())
    }

    fn detectInteraction(&self) -> BinderResult<Strong<dyn ICancellationSignal>> {
        debug!("Detect interaction is not supported");
        let _ = self.inner.cb.onError(Error::UNABLE_TO_PROCESS, 0);
        Ok(self.inner.make_cancellation_signal())
    }

    fn enumerateEnrollments(&self) -> BinderResult<()> {
        {
            let mut st = self.inner.enumerate_state.lock().unwrap();
            st.done = false;
            st.enrollments.clear();
        }
        let err = self.inner.device.enumerate();
        if err != 0 {
            error!("enumerate failed: {err}");
        }

        let timed_out = {
            let mut st = self.inner.enumerate_state.lock().unwrap();
            if err != 0 {
                let t = !st.done;
                st.done = true;
                t
            } else {
                let deadline = Instant::now() + ENUMERATE_TIMEOUT;
                while !st.done {
                    let now = Instant::now();
                    if now >= deadline {
                        break;
                    }
                    let (guard, _) = self
                        .inner
                        .enumerate_cv
                        .wait_timeout(st, deadline.saturating_duration_since(now))
                        .unwrap();
                    st = guard;
                }
                let t = !st.done;
                st.done = true;
                t
            }
        };

        if timed_out {
            info!("enumerate produced no templates within timeout; notifying empty list");
            let _ = self.inner.cb.onEnrollmentsEnumerated(&[]);
        }
        Ok(())
    }

    fn removeEnrollments(&self, enrollment_ids: &[i32]) -> BinderResult<()> {
        info!("removeEnrollments, size: {}", enrollment_ids.len());
        for &fid in enrollment_ids {
            let err = self
                .inner
                .device
                .remove(self.inner.user_id as u32, fid as u32);
            if err != 0 {
                error!("remove failed: {err}");
            }
        }
        Ok(())
    }

    fn getAuthenticatorId(&self) -> BinderResult<()> {
        let auth_id = self.inner.device.get_authenticator_id();
        info!("getAuthenticatorId: {auth_id}");
        let _ = self.inner.cb.onAuthenticatorIdRetrieved(auth_id as i64);
        Ok(())
    }

    fn invalidateAuthenticatorId(&self) -> BinderResult<()> {
        let auth_id = self.inner.device.get_authenticator_id();
        info!("invalidateAuthenticatorId: {auth_id}");
        let _ = self.inner.cb.onAuthenticatorIdInvalidated(auth_id as i64);
        Ok(())
    }

    fn resetLockout(&self, _hat: &HardwareAuthToken) -> BinderResult<()> {
        self.inner.lockout.reset(true);
        let _ = self.inner.cb.onLockoutCleared();
        Ok(())
    }

    fn close(&self) -> BinderResult<()> {
        self.inner.close_internal()
    }

    fn onPointerDown(
        &self,
        _pointer_id: i32,
        _x: i32,
        _y: i32,
        _minor: f32,
        _major: f32,
    ) -> BinderResult<()> {
        self.inner.udfps.set_finger_down(true);
        Ok(())
    }

    fn onPointerUp(&self, _pointer_id: i32) -> BinderResult<()> {
        self.inner.udfps.set_finger_down(false);
        Ok(())
    }

    fn onUiReady(&self) -> BinderResult<()> {
        self.inner.udfps.notify_ui_ready();
        Ok(())
    }

    fn authenticateWithContext(
        &self,
        operation_id: i64,
        context: &OperationContext,
    ) -> BinderResult<Strong<dyn ICancellationSignal>> {
        self.inner.apply_screen_context(context);
        self.authenticate(operation_id)
    }

    fn enrollWithContext(
        &self,
        hat: &HardwareAuthToken,
        context: &OperationContext,
    ) -> BinderResult<Strong<dyn ICancellationSignal>> {
        self.inner.apply_screen_context(context);
        self.enroll(hat)
    }

    fn detectInteractionWithContext(
        &self,
        context: &OperationContext,
    ) -> BinderResult<Strong<dyn ICancellationSignal>> {
        self.inner.apply_screen_context(context);
        self.detectInteraction()
    }

    fn onPointerDownWithContext(&self, _context: &PointerContext) -> BinderResult<()> {
        self.inner.udfps.set_finger_down(true);
        Ok(())
    }

    fn onPointerUpWithContext(&self, _context: &PointerContext) -> BinderResult<()> {
        self.inner.udfps.set_finger_down(false);
        Ok(())
    }

    fn onContextChanged(&self, context: &OperationContext) -> BinderResult<()> {
        self.inner.apply_screen_context(context);
        Ok(())
    }

    fn onPointerCancelWithContext(&self, _context: &PointerContext) -> BinderResult<()> {
        self.inner.udfps.set_finger_down(false);
        Ok(())
    }

    fn setIgnoreDisplayTouches(&self, _should_ignore: bool) -> BinderResult<()> {
        Ok(())
    }
}

struct CancellationSignalImpl {
    session: Weak<SessionInner>,
}

impl Interface for CancellationSignalImpl {}

impl ICancellationSignal for CancellationSignalImpl {
    fn cancel(&self) -> BinderResult<()> {
        match self.session.upgrade() {
            Some(sess) if !sess.is_closed() => sess.cancel_internal(),
            _ => Err(Status::new_exception(ExceptionCode::ILLEGAL_STATE, None)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ffi::{
        FingerprintAcquired, FingerprintAuthenticated, FingerprintFingerId, FingerprintIterator,
        FingerprintMsgData, HwAuthToken, OplusFingerprintEnumerated, OplusImageInfo,
    };
    use crate::udfps::tests::MockUdfpsBackend;
    use android_hardware_biometrics_fingerprint::aidl::android::hardware::biometrics::fingerprint::ISessionCallback::BnSessionCallback;

    struct MockHal {
        screen_states: Mutex<Vec<u32>>,
        enumerate_action: Mutex<Option<Box<dyn Fn() + Send>>>,
        cancel_rc: AtomicI32,
    }

    impl MockHal {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                screen_states: Mutex::new(Vec::new()),
                enumerate_action: Mutex::new(None),
                cancel_rc: AtomicI32::new(0),
            })
        }
    }

    impl HalDevice for MockHal {
        fn pre_enroll(&self) -> u64 {
            0xCAFE_BABE
        }
        fn enroll(&self, _: &HwAuthToken, _: u32, _: u32) -> i32 {
            0
        }
        fn post_enroll(&self) -> i32 {
            0
        }
        fn get_authenticator_id(&self) -> u64 {
            0x1234_5678
        }
        fn cancel(&self) -> i32 {
            self.cancel_rc.load(Ordering::SeqCst)
        }
        fn enumerate(&self) -> i32 {
            if let Some(f) = self.enumerate_action.lock().unwrap().as_ref() {
                f();
            }
            0
        }
        fn remove(&self, _: u32, _: u32) -> i32 {
            0
        }
        fn set_active_group(&self, _: u32, _: &str) -> i32 {
            0
        }
        fn authenticate(&self, _: u64, _: u32) -> i32 {
            0
        }
        fn set_screen_state(&self, state: u32) -> i32 {
            self.screen_states.lock().unwrap().push(state);
            0
        }
    }

    #[derive(Default)]
    struct RecordedCallbacks {
        enumerated: Vec<Vec<i32>>,
        acquired: Vec<(AcquiredInfo, i32)>,
        auth_ok: Vec<i32>,
        auth_failed: usize,
        lockout_timed: usize,
        lockout_cleared: usize,
        errors: Vec<(Error, i32)>,
        closed: usize,
    }

    struct MockCallback {
        rec: Arc<Mutex<RecordedCallbacks>>,
    }

    impl Interface for MockCallback {}

    impl ISessionCallback for MockCallback {
        fn onChallengeGenerated(&self, _: i64) -> BinderResult<()> {
            Ok(())
        }
        fn onChallengeRevoked(&self, _: i64) -> BinderResult<()> {
            Ok(())
        }
        fn onAcquired(&self, info: AcquiredInfo, vendor_code: i32) -> BinderResult<()> {
            self.rec.lock().unwrap().acquired.push((info, vendor_code));
            Ok(())
        }
        fn onError(&self, error: Error, vendor_code: i32) -> BinderResult<()> {
            self.rec.lock().unwrap().errors.push((error, vendor_code));
            Ok(())
        }
        fn onEnrollmentProgress(&self, _: i32, _: i32) -> BinderResult<()> {
            Ok(())
        }
        fn onAuthenticationSucceeded(&self, id: i32, _: &HardwareAuthToken) -> BinderResult<()> {
            self.rec.lock().unwrap().auth_ok.push(id);
            Ok(())
        }
        fn onAuthenticationFailed(&self) -> BinderResult<()> {
            self.rec.lock().unwrap().auth_failed += 1;
            Ok(())
        }
        fn onLockoutTimed(&self, _: i64) -> BinderResult<()> {
            self.rec.lock().unwrap().lockout_timed += 1;
            Ok(())
        }
        fn onLockoutPermanent(&self) -> BinderResult<()> {
            Ok(())
        }
        fn onLockoutCleared(&self) -> BinderResult<()> {
            self.rec.lock().unwrap().lockout_cleared += 1;
            Ok(())
        }
        fn onInteractionDetected(&self) -> BinderResult<()> {
            Ok(())
        }
        fn onEnrollmentsEnumerated(&self, ids: &[i32]) -> BinderResult<()> {
            self.rec.lock().unwrap().enumerated.push(ids.to_vec());
            Ok(())
        }
        fn onEnrollmentsRemoved(&self, _: &[i32]) -> BinderResult<()> {
            Ok(())
        }
        fn onAuthenticatorIdRetrieved(&self, _: i64) -> BinderResult<()> {
            Ok(())
        }
        fn onAuthenticatorIdInvalidated(&self, _: i64) -> BinderResult<()> {
            Ok(())
        }
        fn onSessionClosed(&self) -> BinderResult<()> {
            self.rec.lock().unwrap().closed += 1;
            Ok(())
        }
    }

    fn make_session() -> (
        Arc<MockHal>,
        Arc<MockUdfpsBackend>,
        Arc<Mutex<RecordedCallbacks>>,
        SessionBinder,
    ) {
        let hal = MockHal::new();
        let backend = MockUdfpsBackend::new();
        let udfps = UdfpsController::with_fallback(backend.clone(), Duration::from_millis(60));
        let rec = Arc::new(Mutex::new(RecordedCallbacks::default()));
        let cb = BnSessionCallback::new_binder(
            MockCallback { rec: rec.clone() },
            BinderFeatures::default(),
        );
        let inner = SessionInner::new(hal.clone(), 0, cb, LockoutTracker::new(), udfps);
        (hal, backend, rec, SessionBinder { inner })
    }

    #[test]
    fn oplus_batch_enumeration_reports_templates_and_clamps_count() {
        let (hal, _backend, rec, sess) = make_session();
        let inner = Arc::clone(&sess.inner);
        *hal.enumerate_action.lock().unwrap() = Some(Box::new(move || {
            let mut fingers = [FingerprintFingerId::default(); 5];
            fingers[0] = FingerprintFingerId { gid: 0, fid: 101 };
            fingers[1] = FingerprintFingerId { gid: 0, fid: 202 };
            fingers[2] = FingerprintFingerId { gid: 0, fid: 0 };
            let msg = FingerprintMsg {
                msg_type: OPLUS_FINGERPRINT_ENUMERATED,
                data: FingerprintMsgData {
                    oplus_enumerated: OplusFingerprintEnumerated {
                        fingers,
                        count: 99, // Verify clamping to 5 without OOB.
                        gid: 0,
                    },
                },
            };
            inner.notify(&msg);
        }));

        sess.enumerateEnrollments().unwrap();
        let r = rec.lock().unwrap();
        assert_eq!(r.enumerated, vec![vec![101, 202]]);
    }

    #[test]
    fn standard_iterative_enumeration_waits_for_remaining_zero() {
        let (hal, _backend, rec, sess) = make_session();
        let inner = Arc::clone(&sess.inner);
        *hal.enumerate_action.lock().unwrap() = Some(Box::new(move || {
            for (fid, rem) in [(11, 1), (22, 0)] {
                let msg = FingerprintMsg {
                    msg_type: FINGERPRINT_TEMPLATE_ENUMERATING,
                    data: FingerprintMsgData {
                        enumerated: FingerprintIterator {
                            finger: FingerprintFingerId { gid: 0, fid },
                            remaining_templates: rem,
                        },
                    },
                };
                inner.notify(&msg);
            }
        }));

        sess.enumerateEnrollments().unwrap();
        assert_eq!(rec.lock().unwrap().enumerated, vec![vec![11, 22]]);
    }

    #[test]
    fn vendor_acquired_codes_are_filtered_and_image_info_does_not_crash() {
        let (_hal, _backend, rec, sess) = make_session();
        // Goodix finger-down vendor acquired code (1001) must be suppressed.
        let vendor_msg = FingerprintMsg {
            msg_type: FINGERPRINT_ACQUIRED,
            data: FingerprintMsgData {
                acquired: FingerprintAcquired {
                    acquired_info: FINGERPRINT_ACQUIRED_VENDOR_BASE + 1,
                },
            },
        };
        sess.inner.notify(&vendor_msg);
        assert!(rec.lock().unwrap().acquired.is_empty());

        // Standard PARTIAL must be forwarded.
        let partial_msg = FingerprintMsg {
            msg_type: FINGERPRINT_ACQUIRED,
            data: FingerprintMsgData {
                acquired: FingerprintAcquired {
                    acquired_info: FINGERPRINT_ACQUIRED_PARTIAL,
                },
            },
        };
        sess.inner.notify(&partial_msg);
        assert_eq!(
            rec.lock().unwrap().acquired,
            vec![(AcquiredInfo::PARTIAL, 0)]
        );

        // OPlus image info telemetry (type == 10).
        let img_msg = FingerprintMsg {
            msg_type: OPLUS_FINGERPRINT_IMAGE_INFO,
            data: FingerprintMsgData {
                image_info: OplusImageInfo {
                    info_type: 1,
                    quality: 95,
                    match_score: 88,
                },
            },
        };
        sess.inner.notify(&img_msg);
    }

    #[test]
    fn context_changed_deduplicates_set_screen_state() {
        let (hal, _backend, _rec, sess) = make_session();
        let aod_ctx = OperationContext {
            isAod: true,
            displayState: DisplayState::AOD,
            ..Default::default()
        };
        let lock_ctx = OperationContext {
            isAod: false,
            displayState: DisplayState::LOCKSCREEN,
            ..Default::default()
        };

        sess.onContextChanged(&aod_ctx).unwrap();
        sess.onContextChanged(&aod_ctx).unwrap();
        sess.onContextChanged(&lock_ctx).unwrap();
        sess.onContextChanged(&lock_ctx).unwrap();

        assert_eq!(
            *hal.screen_states.lock().unwrap(),
            vec![GOODIX_SCREEN_OFF, GOODIX_SCREEN_ON]
        );
    }

    #[test]
    fn authenticated_success_clears_lockout_and_failure_triggers_timed_lockout() {
        let (_hal, _backend, rec, sess) = make_session();
        let fail_msg = FingerprintMsg {
            msg_type: FINGERPRINT_AUTHENTICATED,
            data: FingerprintMsgData {
                authenticated: FingerprintAuthenticated {
                    finger: FingerprintFingerId { gid: 0, fid: 0 },
                    hat: HwAuthToken::default(),
                },
            },
        };
        for _ in 0..5 {
            sess.inner.notify(&fail_msg);
        }
        {
            let r = rec.lock().unwrap();
            assert_eq!(r.auth_failed, 5);
            assert_eq!(r.lockout_timed, 1);
        }

        let ok_msg = FingerprintMsg {
            msg_type: FINGERPRINT_AUTHENTICATED,
            data: FingerprintMsgData {
                authenticated: FingerprintAuthenticated {
                    finger: FingerprintFingerId { gid: 0, fid: 77 },
                    hat: HwAuthToken::default(),
                },
            },
        };
        sess.inner.notify(&ok_msg);
        assert_eq!(rec.lock().unwrap().auth_ok, vec![77]);
        assert_eq!(sess.inner.lockout.get_mode(), LockoutMode::None);
    }
}
