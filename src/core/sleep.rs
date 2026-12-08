//! When the guest sleeps while the app is in the background (the pausing itself is in
//! `android::app::guest_sleep`). It sleeps once the desktop has been out of view and quiet for the
//! delay set in the settings: no sound, no download, no package update. Waking is immediate when
//! the desktop comes back into view.

use std::time::Duration;

/// How often a hidden desktop is checked.
pub const CHECK_EVERY: Duration = Duration::from_secs(5);
/// The delay when the settings don't set one.
pub const DEFAULT_DELAY: Duration = Duration::from_secs(120);
/// Sound heard this recently counts as playing: gaps between tracks or in speech don't end it.
pub const SOUND_GRACE: Duration = Duration::from_secs(30);
/// The app's network traffic above this (bytes per second, both ways) is a download or upload
/// in progress; a page polling now and then stays well under it.
pub const BUSY_BYTES_PER_SEC: u64 = 32 * 1024;

/// What keeps a hidden guest awake.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Busy {
    pub sound: bool,
    pub network: bool,
    pub updating: bool,
}

impl Busy {
    pub fn any(&self) -> bool {
        self.sound || self.network || self.updating
    }
}

/// Times are monotonic, from any fixed start.
#[derive(Debug)]
pub struct Policy {
    /// `None`: never sleep.
    delay: Option<Duration>,
    /// Hidden and quiet since then; `None` while in view.
    quiet_since: Option<Duration>,
}

impl Policy {
    pub fn new(delay: Option<Duration>) -> Policy {
        Policy {
            delay,
            quiet_since: None,
        }
    }

    pub fn hidden(&mut self, now: Duration) {
        self.quiet_since = Some(now);
    }

    pub fn shown(&mut self) {
        self.quiet_since = None;
    }

    /// Whether checks are needed: hidden, and sleep isn't turned off.
    pub fn watching(&self) -> bool {
        self.quiet_since.is_some() && self.delay.is_some()
    }

    /// A check while hidden: true when the guest should go to sleep now. Anything busy starts
    /// the quiet time again, so the delay counts from when the last of it ended.
    pub fn check(&mut self, now: Duration, busy: Busy) -> bool {
        let (Some(since), Some(delay)) = (self.quiet_since, self.delay) else {
            return false;
        };
        if busy.any() {
            self.quiet_since = Some(now);
            return false;
        }
        now.saturating_sub(since) >= delay
    }
}

/// The settings' "sleep after (minutes)": empty or unreadable means the default, 0 means never.
pub fn delay_from_setting(minutes: Option<&str>) -> Option<Duration> {
    match minutes.map(str::trim).filter(|it| !it.is_empty()) {
        None => Some(DEFAULT_DELAY),
        Some(text) => match text.parse::<u64>() {
            Ok(0) => None,
            Ok(minutes) => Some(Duration::from_secs(minutes.saturating_mul(60))),
            Err(_) => Some(DEFAULT_DELAY),
        },
    }
}

/// Whether `bytes` total traffic (a counter) moved fast enough over `elapsed` to be a transfer.
pub fn network_busy(before: u64, after: u64, elapsed: Duration) -> bool {
    let secs = elapsed.as_secs_f64();
    secs > 0.0 && after.saturating_sub(before) as f64 / secs > BUSY_BYTES_PER_SEC as f64
}

/// Whether sound last heard `age` ago (or never: `None`) is still playing.
pub fn sound_playing(age: Option<Duration>) -> bool {
    age.is_some_and(|age| age <= SOUND_GRACE)
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: Duration = Duration::from_secs(1);
    const QUIET: Busy = Busy {
        sound: false,
        network: false,
        updating: false,
    };

    #[test]
    fn sleeps_after_the_delay_hidden_and_quiet() {
        let mut policy = Policy::new(Some(120 * S));
        assert!(!policy.check(10 * S, QUIET), "in view: never");
        policy.hidden(10 * S);
        assert!(!policy.check(100 * S, QUIET));
        assert!(policy.check(130 * S, QUIET));
    }

    #[test]
    fn busy_restarts_the_quiet_time() {
        let mut policy = Policy::new(Some(120 * S));
        policy.hidden(0 * S);
        let sound = Busy {
            sound: true,
            ..QUIET
        };
        assert!(!policy.check(200 * S, sound));
        assert!(!policy.check(300 * S, QUIET), "only 100 s since the sound");
        assert!(policy.check(320 * S, QUIET));
        policy.hidden(400 * S);
        let update = Busy {
            updating: true,
            ..QUIET
        };
        assert!(!policy.check(600 * S, update));
        assert!(!policy.check(650 * S, QUIET));
    }

    #[test]
    fn shown_stops_it_and_never_means_never() {
        let mut policy = Policy::new(Some(120 * S));
        policy.hidden(0 * S);
        policy.shown();
        assert!(!policy.watching());
        assert!(!policy.check(500 * S, QUIET));
        let mut never = Policy::new(None);
        never.hidden(0 * S);
        assert!(!never.watching());
        assert!(!never.check(100_000 * S, QUIET));
    }

    #[test]
    fn delay_setting() {
        assert_eq!(delay_from_setting(None), Some(DEFAULT_DELAY));
        assert_eq!(delay_from_setting(Some(" ")), Some(DEFAULT_DELAY));
        assert_eq!(delay_from_setting(Some("abc")), Some(DEFAULT_DELAY));
        assert_eq!(delay_from_setting(Some("-1")), Some(DEFAULT_DELAY));
        assert_eq!(delay_from_setting(Some("0")), None);
        assert_eq!(delay_from_setting(Some("5")), Some(300 * S));
    }

    #[test]
    fn network_threshold() {
        assert!(!network_busy(1000, 1000 + 5 * 1024, 5 * S), "1 KiB/s polling");
        assert!(network_busy(0, 5 * 1024 * 1024, 5 * S), "1 MiB/s download");
        assert!(!network_busy(500, 100, 5 * S), "counter reset");
        assert!(!network_busy(0, 1 << 30, Duration::ZERO));
    }

    #[test]
    fn sound_grace() {
        assert!(!sound_playing(None));
        assert!(sound_playing(Some(2 * S)));
        assert!(sound_playing(Some(30 * S)));
        assert!(!sound_playing(Some(31 * S)));
    }
}
