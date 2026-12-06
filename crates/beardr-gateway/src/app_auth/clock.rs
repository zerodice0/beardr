use nix::libc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const STABILIZE: Duration = Duration::from_secs(30);
const STEP: Duration = Duration::from_secs(30);

#[derive(Clone, Copy)]
pub(super) struct Sample {
    pub wall: Duration,
    pub boot: Duration,
}

pub(super) fn sample() -> Option<Sample> {
    #[cfg(target_os = "linux")]
    let id = libc::CLOCK_BOOTTIME;
    #[cfg(target_os = "macos")]
    let id = libc::CLOCK_MONOTONIC_RAW;
    // Both clocks include time spent suspended. CLOCK_UPTIME_RAW on macOS does not.
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: the output points to an initialized, writable timespec.
    if unsafe { libc::clock_gettime(id, &mut ts) } != 0 || ts.tv_sec < 0 {
        return None;
    }
    Some(Sample {
        wall: SystemTime::now().duration_since(UNIX_EPOCH).ok()?,
        boot: Duration::new(ts.tv_sec as u64, ts.tv_nsec.try_into().ok()?),
    })
}

fn synchronized() -> bool {
    #[cfg(target_os = "linux")]
    {
        // SAFETY: zero is valid for every integer field. modes=0 is read-only.
        let mut state: libc::timex = unsafe { std::mem::zeroed() };
        let result = unsafe { libc::adjtimex(&mut state) };
        (0..libc::TIME_ERROR).contains(&result)
            && state.status & (libc::STA_UNSYNC | libc::STA_CLOCKERR) == 0
            && (0..=1_000_000).contains(&state.maxerror)
    }
    #[cfg(target_os = "macos")]
    {
        // SAFETY: ntp_gettime only writes the output struct.
        let mut state: libc::ntptimeval = unsafe { std::mem::zeroed() };
        let result = unsafe { libc::ntp_gettime(&mut state) };
        (0..libc::TIME_ERROR).contains(&result) && (0..=1_000_000).contains(&state.maxerror)
    }
}

pub(super) struct Clock {
    anchor: Option<Sample>,
    previous: Option<Sample>,
    suspended_since: Option<Duration>,
    floor: u64,
}

impl Clock {
    pub fn new(start: Option<Sample>, floor: u64, may_expire: bool) -> Self {
        let mut clock = Self {
            anchor: start,
            previous: start,
            suspended_since: None,
            floor,
        };
        if let Some(at) = start {
            if at.wall.as_secs() < floor || may_expire {
                clock.suspended_since = Some(at.boot);
            }
        }
        clock
    }

    pub fn now(&mut self) -> Option<Sample> {
        let at = sample()?;
        self.observe(at, synchronized)
    }

    pub fn observe(&mut self, at: Sample, synced: impl FnOnce() -> bool) -> Option<Sample> {
        let previous = self.previous.replace(at);
        let anchor = *self.anchor.get_or_insert(at);
        let predicted = anchor.wall + at.boot.saturating_sub(anchor.boot);
        if previous.is_some_and(|past| at.wall < past.wall || at.boot < past.boot)
            || at.wall.abs_diff(predicted) > STEP
            || at.wall.as_secs() < self.floor
        {
            self.suspended_since = Some(at.boot);
            self.anchor = Some(at);
            return None;
        }
        if let Some(since) = self.suspended_since {
            if at.boot.saturating_sub(since) < STABILIZE || !synced() {
                return None;
            }
            self.confirm_at(at);
        }
        Some(at)
    }

    pub fn raise_floor(&mut self, seconds: u64) {
        self.floor = self.floor.max(seconds);
    }

    pub fn confirm(&mut self) -> bool {
        let Some(at) = sample().filter(|at| at.wall.as_secs() >= self.floor) else {
            return false;
        };
        self.confirm_at(at);
        true
    }

    fn confirm_at(&mut self, at: Sample) {
        self.anchor = Some(at);
        self.previous = Some(at);
        self.suspended_since = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn at(wall: u64, boot: u64) -> Sample {
        Sample {
            wall: Duration::from_secs(wall),
            boot: Duration::from_secs(boot),
        }
    }

    #[test]
    fn step_requires_stability_and_system_confirmation() {
        let mut clock = Clock::new(Some(at(1000, 1)), 1000, false);
        assert!(clock.observe(at(1100, 101), || false).is_some()); // suspend/resume
        assert!(clock.observe(at(1500, 102), || true).is_none());
        assert!(clock.observe(at(1529, 131), || true).is_none());
        assert!(clock.observe(at(1530, 132), || false).is_none());
        assert!(clock.observe(at(1531, 133), || true).is_some());
        assert!(clock.observe(at(1530, 134), || true).is_none());
        assert!(clock.observe(at(1560, 164), || true).is_some());
    }

    #[test]
    fn restart_wont_confirm_expiry_or_a_time_before_storage_on_its_own() {
        let mut clock = Clock::new(Some(at(1500, 1)), 1000, true);
        assert!(clock.observe(at(1531, 32), || false).is_none());
        assert!(clock.observe(at(1532, 33), || true).is_some());
        let mut clock = Clock::new(Some(at(950, 50)), 1000, false);
        assert!(clock.observe(at(990, 90), || true).is_none());
        assert!(clock.observe(at(1010, 110), || true).is_none());
        assert!(clock.observe(at(1020, 120), || true).is_some());
    }
}
