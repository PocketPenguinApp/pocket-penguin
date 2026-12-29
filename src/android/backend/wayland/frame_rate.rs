//! Asks Android for a panel refresh rate that matches what this stack can actually produce.
//!
//! Enabled by creating `adaptive-refresh` in the app's files directory before the app starts
//! (`run-as <package> touch files/adaptive-refresh`). It is off by default until an A/B on a phone
//! shows it helps, because the first attempt at a variable rate made things measurably worse.
//!
//! # Why this shape, and not the obvious one
//!
//! The obvious implementation — report a slower `refresh` in `wp_presentation_feedback` so the
//! nested compositor paces itself slower — was tried on 2026-12-29 and regressed throughput badly:
//! KWin treats that number as a throttle rather than as advice, so a conservative report makes it
//! draw less often, which makes the next measurement slower, which lowers the report again. Derived
//! from measured present gaps it took synctest from 25.6 fps to 7.9 fps; clamped to at most four
//! refreshes it still only reached 18.0 fps. Two rules come out of that failure and both are
//! load-bearing here:
//!
//! 1. **Change the panel, do not misreport it.** `ANativeWindow_setFrameRate` asks Android to run
//!    the display slower; `Display.getRefreshRate` then reports the new rate, so the guest is still
//!    told the truth about the mode it is driving. Nothing in the chain is a lie, so nothing in the
//!    chain feeds back on itself.
//! 2. **Estimate from work, never from achieved intervals.** How long the guest takes to produce a
//!    frame (its own release-to-commit time) and how long we take to composite it are properties of
//!    the load. The interval between frames we presented is partly a consequence of the rate we
//!    last asked for, which is exactly the loop that sank the first attempt.

use crate::android::utils::application_context::get_application_context;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// Smoothed cost of one frame in microseconds: the guest's own production time plus ours.
static FRAME_COST_US: AtomicU64 = AtomicU64::new(0);
/// The rate last asked of Android, in millihertz, or 0 if nothing has been asked yet.
static REQUESTED_MILLIHZ: AtomicU64 = AtomicU64::new(0);

/// Weight of each new sample, slow enough that one heavy frame does not move the rate.
const ALPHA: f64 = 0.08;

/// Never ask for less than this. Below it the desktop stops feeling like a desktop, and a stack
/// that cannot hold 30 fps has a problem a refresh rate cannot fix.
const FLOOR_FPS: f64 = 30.0;

/// A frame that took longer than this was a stall (a window opening, a page loading), not the
/// steady cost of drawing, and must not drag the estimate down behind it. The idle desktop's
/// 419 ms gap seeding the first attempt's estimate is what this guards against.
const STALL: Duration = Duration::from_millis(250);

/// How far the estimate must move before a new rate is requested, as a fraction. Asking Android
/// to change modes costs a mode set, so it should not happen for a few per cent either way.
const HYSTERESIS: f64 = 0.15;

pub fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        get_application_context()
            .data_dir
            .join("adaptive-refresh")
            .exists()
    })
}

/// Folds one frame's cost into the estimate: `produce` is the guest's own work (the time from us
/// releasing its frame callback to its next commit) and `render` is ours.
pub fn note_frame(produce: Option<Duration>, render: Duration) {
    if !enabled() {
        return;
    }
    let Some(produce) = produce.filter(|produce| *produce < STALL) else {
        return;
    };
    let cost = (produce + render).as_micros() as f64;
    if cost <= 0.0 {
        return;
    }
    let previous = FRAME_COST_US.load(Ordering::Relaxed) as f64;
    let smoothed = if previous == 0.0 {
        cost
    } else {
        previous + ALPHA * (cost - previous)
    };
    FRAME_COST_US.store(smoothed as u64, Ordering::Relaxed);
}

/// The rate to ask Android for, or `None` when the current request still fits.
///
/// The answer is always `panel_millihz` divided by a whole number. A rate that is not a divisor of
/// the panel's own gets snapped to a mode by the display anyway, and an unevenly snapped cadence is
/// worse than an honestly lower one: DroidDeck measured frames held for exactly two refreshes
/// falling from 5.1-7.5% to 0.9-1.6% purely by snapping a 30 fps limit onto a 59.84 Hz panel.
///
/// Rising is immediate and falling needs the estimate to stay high, because dropping the panel on
/// a brief hitch and leaving it there is how an adaptive rate earns a bad name.
pub fn target_millihz(panel_millihz: i32) -> Option<i32> {
    if !enabled() || panel_millihz <= 0 {
        return None;
    }
    let cost_us = FRAME_COST_US.load(Ordering::Relaxed);
    if cost_us == 0 {
        return None;
    }

    let panel_fps = panel_millihz as f64 / 1000.0;
    let sustainable = 1.0e6 / cost_us as f64;
    let wanted = sustainable.clamp(FLOOR_FPS.min(panel_fps), panel_fps);
    // Whole divisors only: 90, 45, 30 on a 90 Hz panel.
    //
    // Two roundings were tried on the phone and both misbehaved. Nearest-divisor flapped on the
    // 45/30 boundary (a 27-30 ms frame sits exactly there). Plain `ceil` then flapped at the top:
    // a frame costing 11.3 ms against a 11.1 ms panel period is 2% over and was answered by halving
    // the rate to 45 Hz. So allow a little overshoot before giving up a step — EWMA noise alone is
    // worth a few per cent — and require real headroom before climbing back.
    const GRACE: f64 = 1.1;
    let requested = REQUESTED_MILLIHZ.load(Ordering::Relaxed) as i32;
    let mut divisor = ((panel_fps / wanted) / GRACE).ceil().max(1.0);
    if requested != 0 {
        let faster = (divisor - 1.0).max(1.0);
        let holding = (panel_millihz as f64 / divisor).round() as i32 == requested;
        if holding && sustainable < panel_fps / faster * 1.2 {
            divisor = (panel_millihz as f64 / requested as f64).round();
        }
    }
    let target_millihz = (panel_millihz as f64 / divisor).round() as i32;

    if requested != 0 {
        let change = (target_millihz - requested).abs() as f64 / requested as f64;
        if change < HYSTERESIS {
            return None;
        }
    }
    REQUESTED_MILLIHZ.store(target_millihz as u64, Ordering::Relaxed);
    log::info!(
        "adaptive refresh: asking for {:.1} Hz (frame costs {:.1} ms, panel {:.1} Hz)",
        target_millihz as f64 / 1000.0,
        cost_us as f64 / 1000.0,
        panel_fps
    );
    Some(target_millihz)
}

/// When the guest last had a frame callback released to it, for measuring its production time.
static RELEASED_AT: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);

pub fn note_release(at: Instant) {
    if enabled() {
        *RELEASED_AT.lock().unwrap() = Some(at);
    }
}

/// The guest's production time for the frame committed now, consumed so one release is only
/// counted once.
pub fn take_produce(at: Instant) -> Option<Duration> {
    if !enabled() {
        return None;
    }
    RELEASED_AT
        .lock()
        .unwrap()
        .take()
        .and_then(|released| at.checked_duration_since(released))
}
