//
// SPDX-FileCopyrightText: The LineageOS Project
// SPDX-License-Identifier: Apache-2.0
//

//! Thread-safe biometric lockout state machine and cancellable lockout timer.
//!
//! Uses monotonic `Instant` timestamps and a generation counter + `Weak` callback
//! reference so closing a session or calling `resetLockout` during a 30s timed
//! lockout never triggers a use-after-free or stale `onLockoutCleared()` callback.

use std::sync::{Arc, Condvar, Mutex, Weak};
use std::thread;
use std::time::{Duration, Instant};

pub const LOCKOUT_TIMED_THRESHOLD: u32 = 5;
pub const LOCKOUT_PERMANENT_THRESHOLD: u32 = 20;
pub const LOCKOUT_TIMED_DURATION: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LockoutMode {
    None,
    Timed,
    Permanent,
}

#[derive(Debug)]
struct LockoutState {
    failed_count: u32,
    timed_start: Option<Instant>,
    mode: LockoutMode,
    timer_gen: u64,
    timer_active: bool,
}

pub struct LockoutTracker {
    state: Mutex<LockoutState>,
    cv: Condvar,
    timed_duration: Duration,
}

impl LockoutTracker {
    pub fn new() -> Arc<Self> {
        Self::with_duration(LOCKOUT_TIMED_DURATION)
    }

    pub fn with_duration(timed_duration: Duration) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(LockoutState {
                failed_count: 0,
                timed_start: None,
                mode: LockoutMode::None,
                timer_gen: 0,
                timer_active: false,
            }),
            cv: Condvar::new(),
            timed_duration,
        })
    }

    pub fn reset(&self, clear_attempt_counter: bool) {
        let mut st = self.state.lock().unwrap();
        if clear_attempt_counter {
            st.failed_count = 0;
        }
        st.timed_start = None;
        st.mode = LockoutMode::None;
        st.timer_gen = st.timer_gen.wrapping_add(1);
        st.timer_active = false;
        self.cv.notify_all();
    }

    pub fn abort_timer(&self) {
        let mut st = self.state.lock().unwrap();
        st.timer_gen = st.timer_gen.wrapping_add(1);
        st.timer_active = false;
        self.cv.notify_all();
    }

    pub fn add_failed_attempt(&self) -> LockoutMode {
        let mut st = self.state.lock().unwrap();
        st.failed_count = st.failed_count.saturating_add(1);
        if st.failed_count >= LOCKOUT_PERMANENT_THRESHOLD {
            st.mode = LockoutMode::Permanent;
            st.timed_start = None;
            st.timer_gen = st.timer_gen.wrapping_add(1);
            st.timer_active = false;
            self.cv.notify_all();
        } else if st.failed_count >= LOCKOUT_TIMED_THRESHOLD && st.mode == LockoutMode::None {
            st.mode = LockoutMode::Timed;
            st.timed_start = Some(Instant::now());
        }
        st.mode
    }

    pub fn get_mode(&self) -> LockoutMode {
        let mut st = self.state.lock().unwrap();
        if st.mode == LockoutMode::Timed {
            if let Some(start) = st.timed_start {
                if start.elapsed() >= self.timed_duration {
                    st.mode = LockoutMode::None;
                    st.timed_start = None;
                }
            }
        }
        st.mode
    }

    pub fn get_time_left_ms(&self) -> i64 {
        let st = self.state.lock().unwrap();
        match st.timed_start {
            Some(start) => self
                .timed_duration
                .saturating_sub(start.elapsed())
                .as_millis() as i64,
            None => 0,
        }
    }

    /// Starts a cancellable lockout expiry timer if one is not already active.
    ///
    /// When the timer expires without being aborted or superseded, it clears timed
    /// lockout (preserving `failed_count` so permanent lockout still triggers at 20)
    /// and invokes `on_cleared` only if the `Weak<T>` target is still alive.
    pub fn ensure_timer_started<T, F>(
        self: &Arc<Self>,
        timeout_ms: i64,
        target: Weak<T>,
        on_cleared: F,
    ) where
        T: Send + Sync + 'static,
        F: Fn(&T) + Send + 'static,
    {
        let mut st = self.state.lock().unwrap();
        if st.timer_active {
            return;
        }
        st.timer_active = true;
        let my_gen = st.timer_gen;
        let tracker = Arc::clone(self);
        let wait_dur = Duration::from_millis(timeout_ms.max(0) as u64);

        thread::Builder::new()
            .name("fp-lockout-timer".to_string())
            .spawn(move || {
                let deadline = Instant::now() + wait_dur;
                let mut st = tracker.state.lock().unwrap();
                while st.timer_gen == my_gen {
                    let now = Instant::now();
                    if now >= deadline {
                        st.timed_start = None;
                        st.mode = LockoutMode::None;
                        st.timer_active = false;
                        drop(st);
                        if let Some(alive) = target.upgrade() {
                            on_cleared(&alive);
                        }
                        return;
                    }
                    let (guard, _) = tracker
                        .cv
                        .wait_timeout(st, deadline.saturating_duration_since(now))
                        .unwrap();
                    st = guard;
                }
            })
            .ok();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn thresholds_and_expiry_work() {
        let tracker = LockoutTracker::with_duration(Duration::from_millis(40));
        for _ in 0..4 {
            assert_eq!(tracker.add_failed_attempt(), LockoutMode::None);
        }
        assert_eq!(tracker.add_failed_attempt(), LockoutMode::Timed);
        assert!(tracker.get_time_left_ms() > 0);

        thread::sleep(Duration::from_millis(55));
        assert_eq!(tracker.get_mode(), LockoutMode::None);

        for _ in 5..19 {
            let m = tracker.add_failed_attempt();
            assert_ne!(m, LockoutMode::Permanent);
        }
        assert_eq!(tracker.add_failed_attempt(), LockoutMode::Permanent);
    }

    #[test]
    fn reset_aborts_active_timer_and_dropped_session_causes_no_callback() {
        let tracker = LockoutTracker::with_duration(Duration::from_millis(60));
        for _ in 0..5 {
            tracker.add_failed_attempt();
        }

        let fired = Arc::new(AtomicUsize::new(0));
        let fired_clone = Arc::clone(&fired);
        let owner = Arc::new(());
        tracker.ensure_timer_started(50, Arc::downgrade(&owner), move |_| {
            fired_clone.fetch_add(1, Ordering::SeqCst);
        });

        // Abort before expiry via resetLockout.
        tracker.reset(true);
        thread::sleep(Duration::from_millis(80));
        assert_eq!(fired.load(Ordering::SeqCst), 0);

        // Trigger timed lockout again, then drop owner (simulating Session::close).
        for _ in 0..5 {
            tracker.add_failed_attempt();
        }
        let fired2 = Arc::new(AtomicUsize::new(0));
        let fired2_clone = Arc::clone(&fired2);
        let ephemeral = Arc::new(());
        tracker.ensure_timer_started(30, Arc::downgrade(&ephemeral), move |_| {
            fired2_clone.fetch_add(1, Ordering::SeqCst);
        });
        drop(ephemeral);
        thread::sleep(Duration::from_millis(60));
        assert_eq!(fired2.load(Ordering::SeqCst), 0);
    }
}
