//! What time it really is, by Dexcom's clock.
//!
//! The computer's clock can be slow, and a slow clock makes an old reading
//! look new. So the time comes from the `Date` header of the last good fetch,
//! carried forward by uptime, which setting the clock does not move.

use crate::model;
use std::sync::Mutex;

static MARK: Mutex<Option<Mark>> = Mutex::new(None);

/// Dexcom's time and this computer's uptime at one moment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Mark {
    server: i64,
    uptime: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Now {
    pub secs: i64,
    /// False until Dexcom's clock has been seen.
    pub known: bool,
}

impl Now {
    /// The stale limit in force. Until the time is known no reading can be
    /// called fresh, whatever its age appears to be.
    pub fn stale_limit(self, stale_minutes: i64) -> i64 {
        if self.known {
            stale_minutes
        } else {
            -1
        }
    }
}

pub fn now() -> Now {
    read(*MARK.lock().unwrap_or_else(|e| e.into_inner()), uptime(), model::now())
}

/// Call after every good fetch.
pub fn note(server_now: Option<i64>) {
    let mut held = MARK.lock().unwrap_or_else(|e| e.into_inner());
    *held = mark(*held, server_now, uptime());
}

fn read(mark: Option<Mark>, uptime: i64, wall: i64) -> Now {
    match mark {
        Some(m) => Now { secs: m.server + (uptime - m.uptime).max(0), known: true },
        None => Now { secs: wall, known: false },
    }
}

/// A response without a usable `Date` keeps the mark already held. The
/// computer's own clock is never a substitute: it is the thing in doubt.
fn mark(held: Option<Mark>, server_now: Option<i64>, uptime: i64) -> Option<Mark> {
    server_now.map(|server| Mark { server, uptime }).or(held)
}

/// Seconds on a clock that nobody can set and that keeps counting in sleep.
#[cfg(unix)]
pub fn uptime() -> i64 {
    // On macOS CLOCK_MONOTONIC includes sleep; on Linux only CLOCK_BOOTTIME does.
    #[cfg(target_os = "linux")]
    const CLOCK: libc::clockid_t = libc::CLOCK_BOOTTIME;
    #[cfg(not(target_os = "linux"))]
    const CLOCK: libc::clockid_t = libc::CLOCK_MONOTONIC;
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: `ts` is a valid timespec for the call to fill in.
    unsafe { libc::clock_gettime(CLOCK, &mut ts) };
    ts.tv_sec as i64
}

/// Windows' Instant is the performance counter, which counts through sleep.
#[cfg(not(unix))]
pub fn uptime() -> i64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_secs() as i64
}

/// `Fri, 10 Oct 2025 16:05:45 GMT` to seconds since the epoch.
pub fn parse_http_date(s: &str) -> Option<i64> {
    let parts: Vec<&str> = s.split_ascii_whitespace().collect();
    let [_, day, month, year, time, "GMT"] = parts[..] else { return None };
    let month = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"]
        .iter()
        .position(|m| *m == month)? as i64
        + 1;
    let num = |s: &str, low: i64, high: i64| -> Option<i64> {
        if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        s.parse().ok().filter(|n| (low..=high).contains(n))
    };
    let (day, year) = (num(day, 1, 31)?, num(year, 2015, 2095)?);
    let hms: Vec<&str> = time.split(':').collect();
    let [h, m, sec] = hms[..] else { return None };
    let secs = num(h, 0, 23)? * 3600 + num(m, 0, 59)? * 60 + num(sec, 0, 60)?;
    // Days from the civil date, counting years from March.
    let y = if month <= 2 { year - 1 } else { year };
    let doy = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let days = 365 * y + y / 4 - y / 100 + y / 400 + doy - 719_468;
    Some(days * 86_400 + secs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{bar_label, Unit};
    use crate::share::{Reading, Trend};

    const TRUTH: i64 = 1_760_112_345;

    #[test]
    fn a_slow_clock_does_not_make_an_old_reading_look_current() {
        let r = Reading { t: TRUTH - 25 * 60, v: 142, trend: Trend::Flat };
        let slow = TRUTH - 20 * 60;
        let m = mark(None, Some(TRUTH), 100);
        let label = |n: Now| bar_label(Some(&r), n.secs, Unit::Mgdl, n.stale_limit(10), true);
        assert_eq!(label(read(m, 100, slow)), "142 → 25m");
        assert_eq!(label(read(m, 160, slow - 99_999)), "142 → 26m", "later clock changes do not matter");
        assert_eq!(label(read(None, 100, slow)), "142 → 5m", "never shown as current before the clock is known");
    }

    #[test]
    fn without_a_date_header() {
        let held = mark(None, Some(TRUTH), 100);
        assert_eq!(mark(held, None, 400), held, "keeps Dexcom's time");
        let slow = TRUTH - 20 * 60;
        assert_eq!(read(held, 400, slow), Now { secs: TRUTH + 300, known: true });
        assert_eq!(mark(None, None, 7), None, "this computer's clock is not a substitute");
    }

    #[test]
    fn http_dates() {
        assert_eq!(parse_http_date("Fri, 10 Oct 2025 16:05:45 GMT"), Some(TRUTH));
        assert_eq!(parse_http_date("Thu, 29 Feb 2024 00:00:00 GMT"), Some(1_709_164_800));
        assert_eq!(parse_http_date("Thu, 31 Dec 2026 23:59:59 GMT"), Some(1_798_761_599));
        for bad in ["", "yesterday", "Fri, 10 Oct 2025 16:05:45 CDT", "Fri, 10 Oct 2025 25:05:45 GMT", "Fri, 10 Oct 1970 16:05:45 GMT"] {
            assert_eq!(parse_http_date(bad), None, "{bad}");
        }
    }

    #[test]
    fn uptime_does_not_go_back() {
        let a = uptime();
        assert!(uptime() >= a);
    }
}
