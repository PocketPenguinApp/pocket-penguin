use crate::android::accessibility::AppUserEvent;
use libloading::Library;
use std::ffi::c_void;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use winit::event_loop::EventLoopProxy;

type FrameCallback = unsafe extern "C" fn(frame_time_nanos: i64, data: *mut c_void);
type GetInstance = unsafe extern "C" fn() -> *mut c_void;
type PostFrameCallback = unsafe extern "C" fn(*mut c_void, FrameCallback, *mut c_void);

static PROXY: OnceLock<EventLoopProxy<AppUserEvent>> = OnceLock::new();

/// The vsync time of the most recent `AChoreographer` tick, in `CLOCK_MONOTONIC` nanoseconds, or 0
/// before the first tick.
///
/// Android hands this to the frame callback and it is the time the display actually latched the
/// frame — which is what a nested compositor needs, because KWin and gamescope take the presented
/// time in `wp_presentation_feedback` as their vblank and schedule their next commit from it. The
/// same mistake was measured in DroidDeck (their issue #634, GPL-3.0): stamping the feedback with
/// `now()` at the end of the scene left 23-26% of present intervals off-cadence on a 120 Hz phone
/// and cost about 4% of the frame rate; stamping it with the tick's vsync time instead moved their
/// present-to-present histogram from a spread across 8/16/24/25/33/42 ms to 16 ms for all but two
/// frames. It is stored rather than passed because the callback runs on the looper thread and the
/// value is read on the render path.
static LAST_VSYNC_NANOS: AtomicI64 = AtomicI64::new(0);

unsafe extern "C" fn on_frame(frame_time_nanos: i64, _data: *mut c_void) {
    LAST_VSYNC_NANOS.store(frame_time_nanos, Ordering::Relaxed);
    if let Some(proxy) = PROXY.get() {
        let _ = proxy.send_event(AppUserEvent::Vsync);
    }
}

/// The time the display latched the most recent frame, for stamping presentation feedback.
///
/// `None` before the first tick, when `AChoreographer` is unavailable (the timer fallback has no
/// vsync time to report), or when the stored tick is not within `sanity` of `now` — a stale tick is
/// worse than no tick, because a client pacing on a timestamp from several frames ago schedules its
/// next commit into the past.
pub fn last_vsync(now: Duration, sanity: Duration) -> Option<Duration> {
    let nanos = LAST_VSYNC_NANOS.load(Ordering::Relaxed);
    if nanos <= 0 {
        return None;
    }
    let vsync = Duration::from_nanos(nanos as u64);
    let within = vsync <= now && now - vsync <= sanity;
    within.then_some(vsync)
}

struct Choreographer {
    _lib: Library,
    instance: *mut c_void,
    post: PostFrameCallback,
}

impl Choreographer {
    /// `AChoreographer` is API 24+, and must be created on the thread whose looper delivers it.
    fn load() -> Option<Self> {
        let lib = unsafe { Library::new("libandroid.so") }.ok()?;
        let get_instance =
            *unsafe { lib.get::<GetInstance>(b"AChoreographer_getInstance\0") }.ok()?;
        let post = unsafe { lib.get::<PostFrameCallback>(b"AChoreographer_postFrameCallback64\0") }
            .or_else(|_| unsafe {
                lib.get::<PostFrameCallback>(b"AChoreographer_postFrameCallback\0")
            })
            .map(|symbol| *symbol)
            .ok()?;
        let instance = unsafe { get_instance() };
        if instance.is_null() {
            return None;
        }
        Some(Self {
            _lib: lib,
            instance,
            post,
        })
    }
}

/// Paces the compositor to the display: one `AppUserEvent::Vsync` per requested refresh, so it
/// renders and releases frame callbacks at most once per frame and sleeps when nothing changes.
pub struct FrameClock {
    choreographer: Option<Choreographer>,
    requested_at: Option<Instant>,
    /// Fallback when `AChoreographer` is unavailable: tick on a timer at the refresh rate.
    period: Duration,
    deadline: Option<Instant>,
}

/// A callback that hasn't fired by then was lost (e.g. the window went away), so post another.
const LOST_CALLBACK_AFTER: Duration = Duration::from_millis(250);

impl FrameClock {
    pub fn new(proxy: EventLoopProxy<AppUserEvent>, refresh_millihz: i32) -> Self {
        let _ = PROXY.set(proxy);
        let choreographer = Choreographer::load();
        if choreographer.is_none() {
            log::warn!("AChoreographer unavailable, pacing frames with a timer");
        }
        Self {
            choreographer,
            requested_at: None,
            period: Duration::from_secs_f64(1000.0 / refresh_millihz.max(1000) as f64),
            deadline: None,
        }
    }

    /// Ask for one `AppUserEvent::Vsync` at the next display refresh.
    pub fn request(&mut self) {
        let now = Instant::now();
        if self
            .requested_at
            .is_some_and(|at| now.duration_since(at) < LOST_CALLBACK_AFTER)
        {
            return;
        }
        self.requested_at = Some(now);
        match &self.choreographer {
            Some(choreographer) => unsafe {
                (choreographer.post)(choreographer.instance, on_frame, std::ptr::null_mut());
            },
            None => self.deadline = Some(now + self.period),
        }
    }

    /// Ask for one tick after `delay` on the timer: nothing refreshes a hidden window.
    pub fn request_after(&mut self, delay: Duration) {
        if self.deadline.is_none() {
            self.deadline = Some(Instant::now() + delay);
        }
    }

    /// Called when the `AppUserEvent::Vsync` arrives.
    pub fn ticked(&mut self) {
        self.requested_at = None;
        self.deadline = None;
    }

    /// When the timer fallback should fire, if it is in use.
    pub fn deadline(&self) -> Option<Instant> {
        self.deadline
    }
}
