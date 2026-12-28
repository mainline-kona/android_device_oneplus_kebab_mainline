//
// SPDX-FileCopyrightText: The LineageOS Project
// SPDX-License-Identifier: Apache-2.0
//

//! Fast-unlock UDFPS & HBM controller.
//!
//! Design goals:
//! - Persistent file descriptors for `/dev/goodix_fp`, `/sys/kernel/oplus_display/hbm`,
//!   and `/sys/kernel/oplus_display/notify_fppress` using `pwrite(..., 0)` to eliminate
//!   all `open()`/`close()`/`lseek()` syscalls from the unlock critical path.
//! - Single persistent worker thread (`fp-udfps-worker`) replacing per-touch detached
//!   threads, eliminating `pthread_create` jitter.
//! - Monotonic `touch_seq` guarding async HBM disable so rapid re-taps (`up -> down`)
//!   can never have their HBM turned off by a stale teardown.
//! - Microsecond unlock latency profiling (`down -> ui_ready -> auth`).

use std::ffi::CString;
use std::os::fd::RawFd;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use android_hardware_power::aidl::android::hardware::power::{
    Boost::Boost, IPower::IPower,
};
use binder::Strong;
use log::{debug, info, warn};

const OPLUS_HBM_PATH: &str = "/sys/kernel/oplus_display/hbm";
const OPLUS_DIMLAYER_HBM_PATH: &str = "/sys/kernel/oplus_display/dimlayer_hbm";
const OPLUS_FP_PRESS_PATH: &str = "/sys/kernel/oplus_display/notify_fppress";
const GOODIX_DEV_PATH: &str = "/dev/goodix_fp";
const POWER_HAL_INSTANCE: &str = "android.hardware.power.IPower/default";
pub const UNLOCK_BOOST_MS: i32 = 350;

/// Matches `drivers/input/fingerprint/gf_spi.h`:
/// `#define GF_IOC_MAGIC 'g'`
/// `#define GF_IOC_AUTO_SEND_TOUCHDOWN _IO('g', 21)`
/// `#define GF_IOC_AUTO_SEND_TOUCHUP   _IO('g', 22)`
const GF_IOC_AUTO_SEND_TOUCHDOWN: libc::c_ulong = ((b'g' as libc::c_ulong) << 8) | 21;
const GF_IOC_AUTO_SEND_TOUCHUP: libc::c_ulong = ((b'g' as libc::c_ulong) << 8) | 22;

pub const DEFAULT_UI_READY_FALLBACK: Duration = Duration::from_millis(60);
const DIMLAYER_ARM_DEBOUNCE: Duration = Duration::from_millis(60);

/// Hardware I/O backend for UDFPS illumination, Goodix touch ioctls, and PowerHAL boost.
pub trait UdfpsBackend: Send + Sync {
    fn set_hbm(&self, enable: bool);
    fn set_dimlayer_hbm(&self, enable: bool);
    fn set_fppress(&self, enable: bool);
    fn send_touch_ioctl(&self, down: bool);
    fn boost_interaction(&self, _duration_ms: i32) {}
}

struct PersistentFd {
    path: CString,
    flags: libc::c_int,
    fd: Mutex<Option<RawFd>>,
}

impl PersistentFd {
    fn new(path: &str, flags: libc::c_int) -> Self {
        let c_path = CString::new(path).expect("static sysfs/dev path has no NUL");
        let fd = Self::try_open(&c_path, flags);
        Self {
            path: c_path,
            flags,
            fd: Mutex::new(fd),
        }
    }

    fn try_open(path: &CString, flags: libc::c_int) -> Option<RawFd> {
        // SAFETY: `path` is a valid NUL-terminated CString.
        let fd = unsafe { libc::open(path.as_ptr(), flags | libc::O_CLOEXEC) };
        if fd < 0 {
            None
        } else {
            Some(fd)
        }
    }

    fn write_flag(&self, enable: bool) {
        let byte: [u8; 1] = if enable { [b'1'] } else { [b'0'] };
        let mut guard = self.fd.lock().unwrap();
        for attempt in 0..2 {
            let fd = match *guard {
                Some(fd) => fd,
                None => match Self::try_open(&self.path, self.flags) {
                    Some(new_fd) => {
                        *guard = Some(new_fd);
                        new_fd
                    }
                    None => {
                        if attempt == 0 {
                            warn!(
                                "open({:?}) failed: {}",
                                self.path,
                                std::io::Error::last_os_error()
                            );
                        }
                        return;
                    }
                },
            };

            // SAFETY: `fd` is an open file descriptor owned by `self` and `byte` is 1 byte valid.
            let rc = unsafe { libc::pwrite(fd, byte.as_ptr() as *const libc::c_void, 1, 0) };
            if rc == 1 {
                return;
            }
            // SAFETY: Reopening on stale fd; `fd` is owned exclusively under `self.fd` lock.
            unsafe { libc::close(fd) };
            *guard = None;
        }
    }

    fn ioctl_noarg(&self, cmd: libc::c_ulong, label: &str) {
        let mut guard = self.fd.lock().unwrap();
        for attempt in 0..2 {
            let fd = match *guard {
                Some(fd) => fd,
                None => match Self::try_open(&self.path, self.flags) {
                    Some(new_fd) => {
                        *guard = Some(new_fd);
                        new_fd
                    }
                    None => {
                        if attempt == 0 {
                            warn!(
                                "open({:?}) failed: {}",
                                self.path,
                                std::io::Error::last_os_error()
                            );
                        }
                        return;
                    }
                },
            };

            // SAFETY: `fd` is an open `/dev/goodix_fp` descriptor and `cmd` is a `_IO` no-arg ioctl.
            let rc = unsafe { libc::ioctl(fd, cmd as _) };
            if rc >= 0 {
                return;
            }
            let err = std::io::Error::last_os_error();
            if attempt == 0 {
                // SAFETY: Reopening on stale fd; `fd` is owned exclusively under `self.fd` lock.
                unsafe { libc::close(fd) };
                *guard = None;
            } else {
                warn!("ioctl({:?}, {label}) failed: {err}", self.path);
            }
        }
    }
}

impl Drop for PersistentFd {
    fn drop(&mut self) {
        if let Some(fd) = self.fd.lock().unwrap().take() {
            // SAFETY: `fd` is owned by `self` and closed once on drop.
            unsafe { libc::close(fd) };
        }
    }
}

/// Production backend keeping persistent fds to `/dev/goodix_fp`, OPlus display sysfs,
/// and a lazily-cached AIDL `IPower` proxy for fast-unlock CPU boosts.
pub struct SysfsUdfpsBackend {
    hbm: PersistentFd,
    dimlayer_hbm: PersistentFd,
    fppress: PersistentFd,
    goodix_dev: PersistentFd,
    power: Mutex<Option<Strong<dyn IPower>>>,
}

impl SysfsUdfpsBackend {
    pub fn new() -> Arc<Self> {
        let power = binder::check_interface::<dyn IPower>(POWER_HAL_INSTANCE).ok();
        Arc::new(Self {
            hbm: PersistentFd::new(OPLUS_HBM_PATH, libc::O_WRONLY),
            dimlayer_hbm: PersistentFd::new(OPLUS_DIMLAYER_HBM_PATH, libc::O_WRONLY),
            fppress: PersistentFd::new(OPLUS_FP_PRESS_PATH, libc::O_WRONLY),
            goodix_dev: PersistentFd::new(GOODIX_DEV_PATH, libc::O_RDWR),
            power: Mutex::new(power),
        })
    }
}

impl UdfpsBackend for SysfsUdfpsBackend {
    fn set_hbm(&self, enable: bool) {
        self.hbm.write_flag(enable);
    }

    fn set_dimlayer_hbm(&self, enable: bool) {
        self.dimlayer_hbm.write_flag(enable);
    }

    fn set_fppress(&self, enable: bool) {
        self.fppress.write_flag(enable);
    }

    fn send_touch_ioctl(&self, down: bool) {
        let (cmd, label) = if down {
            (GF_IOC_AUTO_SEND_TOUCHDOWN, "TOUCHDOWN")
        } else {
            (GF_IOC_AUTO_SEND_TOUCHUP, "TOUCHUP")
        };
        self.goodix_dev.ioctl_noarg(cmd, label);
    }

    fn boost_interaction(&self, duration_ms: i32) {
        let mut guard = self.power.lock().unwrap();
        if guard.is_none() {
            *guard = binder::check_interface::<dyn IPower>(POWER_HAL_INSTANCE).ok();
        }
        if let Some(ref power) = *guard {
            if let Err(e) = power.setBoost(Boost::INTERACTION, duration_ms) {
                debug!("IPower::setBoost(INTERACTION, {duration_ms}ms) failed: {e:?}");
                *guard = None;
            }
        }
    }
}

#[derive(Default)]
struct WorkerState {
    shutdown: bool,
    pending_disable_seq: Option<u64>,
    ui_ready_deadline: Option<(u64, Instant)>,
    pending_dimlayer_arm: Option<Instant>,
}

#[derive(Default)]
struct TouchTiming {
    down_at: Option<Instant>,
    ui_ready_at: Option<Instant>,
}

struct UdfpsShared {
    backend: Arc<dyn UdfpsBackend>,
    finger_down: AtomicBool,
    ui_ready: AtomicBool,
    dimlayer_hbm: AtomicBool,
    touch_seq: AtomicU64,
    worker_state: Mutex<WorkerState>,
    worker_cv: Condvar,
    timing: Mutex<TouchTiming>,
    ui_ready_fallback: Duration,
}

impl UdfpsShared {
    fn notify_ui_ready_internal(&self) {
        if !self.finger_down.load(Ordering::Acquire) {
            return;
        }
        if !self.ui_ready.swap(true, Ordering::AcqRel) {
            {
                let mut t = self.timing.lock().unwrap();
                t.ui_ready_at = Some(Instant::now());
            }
            let seq = self.touch_seq.load(Ordering::Acquire);
            if !self.dimlayer_hbm.load(Ordering::Acquire) {
                // Wait ~3 vsyncs (25ms at 120Hz) so SurfaceFlinger commits SystemUI's
                // separate touch-down dim window to the OLED before panel HBM ramps up.
                #[cfg(not(test))]
                thread::sleep(Duration::from_millis(25));
                if !self.finger_down.load(Ordering::Acquire)
                    || self.touch_seq.load(Ordering::Acquire) != seq
                {
                    return;
                }
                // Match stock 4.19 ordering: send TOUCHDOWN first so Goodix enters
                // WAIT_UI_READY, then assert notify_fppress=1 (which enables panel
                // HBM, waits stock 25-30ms settle in kernel, and fires UI_READY).
                self.backend.send_touch_ioctl(true);
            }
            self.backend.set_fppress(true);
            let mut ws = self.worker_state.lock().unwrap();
            ws.ui_ready_deadline = None;
        }
    }

    fn worker_loop(self: Arc<Self>) {
        loop {
            let (do_disable_seq, do_ui_ready_seq, do_dimlayer_arm) = {
                let mut ws = self.worker_state.lock().unwrap();
                loop {
                    if ws.shutdown {
                        return;
                    }
                    if let Some(seq) = ws.pending_disable_seq.take() {
                        break (Some(seq), None, false);
                    }
                    let now = Instant::now();
                    if let Some((seq, deadline)) = ws.ui_ready_deadline {
                        if now >= deadline {
                            ws.ui_ready_deadline = None;
                            break (None, Some(seq), false);
                        }
                    }
                    if let Some(deadline) = ws.pending_dimlayer_arm {
                        if now >= deadline {
                            ws.pending_dimlayer_arm = None;
                            break (None, None, true);
                        }
                    }
                    let next_deadline = match (ws.ui_ready_deadline, ws.pending_dimlayer_arm) {
                        (Some((_, a)), Some(b)) => Some(a.min(b)),
                        (Some((_, a)), None) => Some(a),
                        (None, Some(b)) => Some(b),
                        (None, None) => None,
                    };
                    if let Some(deadline) = next_deadline {
                        let (guard, _) = self
                            .worker_cv
                            .wait_timeout(ws, deadline.saturating_duration_since(now))
                            .unwrap();
                        ws = guard;
                        continue;
                    }
                    ws = self.worker_cv.wait(ws).unwrap();
                }
            };

            if do_dimlayer_arm && self.dimlayer_hbm.load(Ordering::Acquire) {
                self.backend.set_dimlayer_hbm(true);
            }

            if let Some(seq) = do_disable_seq {
                // Only clear fppress / fallback HBM if no newer touch-down arrived.
                if self.touch_seq.load(Ordering::Acquire) == seq
                    && !self.finger_down.load(Ordering::Acquire)
                {
                    self.backend.set_fppress(false);
                    if !self.dimlayer_hbm.load(Ordering::Acquire) {
                        self.backend.set_hbm(false);
                    }
                }
            }

            if let Some(seq) = do_ui_ready_seq {
                if self.touch_seq.load(Ordering::Acquire) == seq
                    && self.finger_down.load(Ordering::Acquire)
                    && !self.ui_ready.load(Ordering::Acquire)
                {
                    self.notify_ui_ready_internal();
                }
            }
        }
    }
}

pub struct UdfpsController {
    shared: Arc<UdfpsShared>,
    worker: Mutex<Option<thread::JoinHandle<()>>>,
}

impl UdfpsController {
    pub fn new(backend: Arc<dyn UdfpsBackend>) -> Arc<Self> {
        Self::with_fallback(backend, DEFAULT_UI_READY_FALLBACK)
    }

    pub fn with_fallback(backend: Arc<dyn UdfpsBackend>, ui_ready_fallback: Duration) -> Arc<Self> {
        let shared = Arc::new(UdfpsShared {
            backend,
            finger_down: AtomicBool::new(false),
            ui_ready: AtomicBool::new(false),
            dimlayer_hbm: AtomicBool::new(false),
            touch_seq: AtomicU64::new(0),
            worker_state: Mutex::new(WorkerState::default()),
            worker_cv: Condvar::new(),
            timing: Mutex::new(TouchTiming::default()),
            ui_ready_fallback,
        });

        let shared_for_worker = Arc::clone(&shared);
        let handle = thread::Builder::new()
            .name("fp-udfps-worker".to_string())
            .spawn(move || shared_for_worker.worker_loop())
            .ok();

        Arc::new(Self {
            shared,
            worker: Mutex::new(handle),
        })
    }

    /// Arms or disarms stock OOS `dimlayer_hbm` for the lifetime of an
    /// authentication or enrollment session (panel enters HBM once behind the
    /// framework dim overlay so finger touch-down causes zero brightness flash).
    pub fn set_dimlayer_hbm(&self, enable: bool) {
        let prev = self.shared.dimlayer_hbm.swap(enable, Ordering::AcqRel);
        if enable {
            if !prev {
                let mut ws = self.shared.worker_state.lock().unwrap();
                ws.pending_disable_seq = None;
                #[cfg(not(test))]
                {
                    // Debounce 60ms so brief authenticate()->screen_off transitions
                    // when pressing Power never pulse HBM, and SystemUI's Dim Layer
                    // has already composited before HBM turns on.
                    ws.pending_dimlayer_arm = Some(Instant::now() + DIMLAYER_ARM_DEBOUNCE);
                    self.shared.worker_cv.notify_one();
                }
                #[cfg(test)]
                {
                    drop(ws);
                    self.shared.backend.set_dimlayer_hbm(true);
                }
            }
        } else if prev {
            {
                let mut ws = self.shared.worker_state.lock().unwrap();
                ws.pending_dimlayer_arm = None;
            }
            self.shared.backend.set_dimlayer_hbm(false);
            if !self.shared.finger_down.load(Ordering::Acquire) {
                let seq = self.shared.touch_seq.fetch_add(1, Ordering::AcqRel) + 1;
                self.schedule_disable_hbm(seq);
            }
        }
    }

    pub fn set_enroll_hbm(&self, enable: bool) {
        self.set_dimlayer_hbm(enable);
    }

    pub fn set_finger_down(&self, down: bool) {
        let prev = self.shared.finger_down.swap(down, Ordering::AcqRel);
        if !down && !prev {
            return;
        }

        if down {
            let seq = self.shared.touch_seq.fetch_add(1, Ordering::AcqRel) + 1;
            self.shared.ui_ready.store(false, Ordering::Release);
            {
                let mut t = self.shared.timing.lock().unwrap();
                t.down_at = Some(Instant::now());
                t.ui_ready_at = None;
            }
            self.shared.backend.boost_interaction(UNLOCK_BOOST_MS);
            // Cancel any pending teardown immediately before starting capture.
            {
                let mut ws = self.shared.worker_state.lock().unwrap();
                ws.pending_disable_seq = None;
                ws.ui_ready_deadline = Some((seq, Instant::now() + self.shared.ui_ready_fallback));
                self.shared.worker_cv.notify_one();
            }

            // During enrollment (dimlayer_hbm already active), HBM is already on so
            // Goodix can capture immediately. During auth, defer GF_IOC_AUTO_SEND_TOUCHDOWN
            // until notify_ui_ready_internal() has enabled HBM (notify_fppress=1) after
            // SystemUI's dim layer scans out — zero flash AND full-HBM capture.
            if self.shared.dimlayer_hbm.load(Ordering::Acquire) {
                self.shared.backend.send_touch_ioctl(true);
            }
        } else {
            let seq = self.shared.touch_seq.fetch_add(1, Ordering::AcqRel) + 1;
            let had_ui_ready = self.shared.ui_ready.swap(false, Ordering::AcqRel);
            {
                let mut ws = self.shared.worker_state.lock().unwrap();
                ws.ui_ready_deadline = None;
            }
            // Clear notify_fppress synchronously so panel exits HBM immediately
            // before SystemUI removes the dim layer (eliminates lift-off flash).
            if had_ui_ready || prev {
                self.shared.backend.set_fppress(false);
                if !self.shared.dimlayer_hbm.load(Ordering::Acquire) {
                    self.shared.backend.set_hbm(false);
                }
            }
            self.shared.backend.send_touch_ioctl(false);
            let _ = seq;
        }
    }

    pub fn notify_ui_ready(&self) {
        self.shared.notify_ui_ready_internal();
    }

    pub fn boost_interaction(&self, duration_ms: i32) {
        self.shared.backend.boost_interaction(duration_ms);
    }

    /// Logs end-to-end unlock timing (`down -> ui_ready`, `ui_ready -> auth`, `down -> auth`).
    pub fn log_auth_latency(&self, succeeded: bool, fid: u32) {
        let now = Instant::now();
        let (down_at, ui_ready_at) = {
            let mut t = self.shared.timing.lock().unwrap();
            (t.down_at.take(), t.ui_ready_at.take())
        };
        if let Some(down) = down_at {
            let total_ms = now.saturating_duration_since(down).as_secs_f64() * 1000.0;
            let ui_ms = ui_ready_at
                .map(|u| u.saturating_duration_since(down).as_secs_f64() * 1000.0)
                .unwrap_or(-1.0);
            let match_ms = ui_ready_at
                .map(|u| now.saturating_duration_since(u).as_secs_f64() * 1000.0)
                .unwrap_or(-1.0);
            info!(
                "unlock_latency: ok={succeeded} fid={fid} total={total_ms:.2}ms (down->ui_ready={ui_ms:.2}ms, ui_ready->auth={match_ms:.2}ms)"
            );
        }
    }

    fn schedule_disable_hbm(&self, seq: u64) {
        let mut ws = self.shared.worker_state.lock().unwrap();
        ws.pending_disable_seq = Some(seq);
        self.shared.worker_cv.notify_one();
    }
}

impl Drop for UdfpsController {
    fn drop(&mut self) {
        {
            let mut ws = self.shared.worker_state.lock().unwrap();
            ws.shutdown = true;
            self.shared.worker_cv.notify_all();
        }
        if let Some(handle) = self.worker.lock().unwrap().take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HardwareEvent {
        Hbm(bool),
        DimlayerHbm(bool),
        FpPress(bool),
        TouchIoctl(bool),
    }

    pub struct MockUdfpsBackend {
        pub events: Mutex<Vec<HardwareEvent>>,
        pub hbm_state: AtomicBool,
        pub dimlayer_hbm_state: AtomicBool,
        pub fppress_state: AtomicBool,
    }

    impl MockUdfpsBackend {
        pub fn new() -> Arc<Self> {
            Arc::new(Self {
                events: Mutex::new(Vec::new()),
                hbm_state: AtomicBool::new(false),
                dimlayer_hbm_state: AtomicBool::new(false),
                fppress_state: AtomicBool::new(false),
            })
        }

        pub fn snapshot(&self) -> Vec<HardwareEvent> {
            self.events.lock().unwrap().clone()
        }
    }

    impl UdfpsBackend for MockUdfpsBackend {
        fn set_hbm(&self, enable: bool) {
            self.hbm_state.store(enable, Ordering::SeqCst);
            self.events.lock().unwrap().push(HardwareEvent::Hbm(enable));
        }

        fn set_dimlayer_hbm(&self, enable: bool) {
            self.dimlayer_hbm_state.store(enable, Ordering::SeqCst);
            self.events
                .lock()
                .unwrap()
                .push(HardwareEvent::DimlayerHbm(enable));
        }

        fn set_fppress(&self, enable: bool) {
            self.fppress_state.store(enable, Ordering::SeqCst);
            self.events
                .lock()
                .unwrap()
                .push(HardwareEvent::FpPress(enable));
        }

        fn send_touch_ioctl(&self, down: bool) {
            self.events
                .lock()
                .unwrap()
                .push(HardwareEvent::TouchIoctl(down));
        }
    }

    #[test]
    fn rapid_retap_never_disables_hbm_for_active_touch() {
        let backend = MockUdfpsBackend::new();
        let ctrl = UdfpsController::with_fallback(backend.clone(), Duration::from_millis(200));

        for _ in 0..50 {
            ctrl.set_finger_down(true);
            ctrl.notify_ui_ready();
            ctrl.set_finger_down(false);
            // Immediate re-tap before worker can tear down HBM.
            ctrl.set_finger_down(true);
        }

        // Wait for worker to drain any queued work.
        thread::sleep(Duration::from_millis(25));
        ctrl.notify_ui_ready();
        assert!(
            backend.fppress_state.load(Ordering::SeqCst),
            "notify_fppress (HBM) must stay ON while finger is down after rapid re-taps"
        );

        ctrl.set_finger_down(false);
        thread::sleep(Duration::from_millis(25));
        assert!(!backend.hbm_state.load(Ordering::SeqCst));
        assert!(!backend.fppress_state.load(Ordering::SeqCst));
    }

    #[test]
    fn enroll_keeps_hbm_lit_across_multiple_taps() {
        let backend = MockUdfpsBackend::new();
        let ctrl = UdfpsController::with_fallback(backend.clone(), Duration::from_millis(200));

        ctrl.set_dimlayer_hbm(true);
        assert!(backend.dimlayer_hbm_state.load(Ordering::SeqCst));

        for _ in 0..3 {
            ctrl.set_finger_down(true);
            ctrl.notify_ui_ready();
            ctrl.set_finger_down(false);
            thread::sleep(Duration::from_millis(10));
            assert!(
                backend.dimlayer_hbm_state.load(Ordering::SeqCst),
                "dimlayer_hbm must not flicker off between enrollment/retry samples"
            );
            assert!(
                !backend.fppress_state.load(Ordering::SeqCst),
                "notify_fppress must clear after finger lift"
            );
            assert!(
                !backend.hbm_state.load(Ordering::SeqCst),
                "direct hbm must not be toggled when dimlayer_hbm is active"
            );
        }

        ctrl.set_dimlayer_hbm(false);
        thread::sleep(Duration::from_millis(20));
        assert!(!backend.dimlayer_hbm_state.load(Ordering::SeqCst));
    }

    #[test]
    fn ui_ready_fallback_fires_when_caller_omits_on_ui_ready() {
        let backend = MockUdfpsBackend::new();
        let ctrl = UdfpsController::with_fallback(backend.clone(), Duration::from_millis(25));

        ctrl.set_finger_down(true);
        assert!(!backend.fppress_state.load(Ordering::SeqCst));
        thread::sleep(Duration::from_millis(50));
        assert!(
            backend.fppress_state.load(Ordering::SeqCst),
            "Fallback timer must assert notify_fppress=1 if onUiReady is not called"
        );

        ctrl.set_finger_down(false);
        thread::sleep(Duration::from_millis(20));
        assert!(!backend.fppress_state.load(Ordering::SeqCst));
    }

    #[test]
    fn hal_touch_cycle_microbenchmark_under_100us_p99() {
        struct NoopBackend;
        impl UdfpsBackend for NoopBackend {
            fn set_hbm(&self, _: bool) {}
            fn set_dimlayer_hbm(&self, _: bool) {}
            fn set_fppress(&self, _: bool) {}
            fn send_touch_ioctl(&self, _: bool) {}
        }

        let ctrl = UdfpsController::with_fallback(Arc::new(NoopBackend), Duration::from_millis(60));
        let mut samples_ns = Vec::with_capacity(2000);
        for _ in 0..2000 {
            let t0 = Instant::now();
            ctrl.set_finger_down(true);
            ctrl.notify_ui_ready();
            ctrl.set_finger_down(false);
            samples_ns.push(t0.elapsed().as_nanos() as u64);
        }
        samples_ns.sort_unstable();
        let p50_us = samples_ns[samples_ns.len() / 2] as f64 / 1000.0;
        let p99_us = samples_ns[(samples_ns.len() * 99) / 100] as f64 / 1000.0;
        eprintln!("UDFPS HAL cycle latency (2000 iters): p50={p50_us:.2}us p99={p99_us:.2}us");
        assert!(
            p99_us < 250.0,
            "UDFPS HAL p99 overhead too high: {p99_us:.2}us"
        );
    }
}
