//! Timing scopes aggregated per thread.
//!
//! [`ScopeTimer`] measures wall-clock time from its creation to its drop and
//! adds it to the calling thread's statistics for that scope name. No lock is
//! taken and nothing is allocated except the first time a thread sees a name.
//! [`drain_thread_scopes`] hands the totals out and resets them, typically once
//! per reporting interval.
//!
//! Without the `timing` feature every item here still exists, but
//! [`ScopeTimer`] is an empty type that reads no clock and
//! [`drain_thread_scopes`] reports nothing.

use std::time::Duration;

/// Whether timing scopes are compiled in (the `timing` feature).
pub const TIMING_ENABLED: bool = cfg!(feature = "timing");

/// Aggregated timings of one scope name on one thread.
///
/// Times are inclusive: a scope nested inside another counts toward both.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScopeStats {
    /// Stable scope name given to [`ScopeTimer::start`].
    pub name: &'static str,
    /// Completed scopes since the last drain.
    pub calls: u64,
    /// Sum of their durations (saturating).
    pub total: Duration,
    /// Shortest duration.
    pub min: Duration,
    /// Longest duration.
    pub max: Duration,
}

impl ScopeStats {
    /// Empty statistics for `name`.
    pub const fn new(name: &'static str) -> Self {
        Self {
            name,
            calls: 0,
            total: Duration::ZERO,
            min: Duration::ZERO,
            max: Duration::ZERO,
        }
    }

    /// Mean duration, or zero when no call was recorded.
    pub fn mean(&self) -> Duration {
        match u32::try_from(self.calls) {
            Ok(0) => Duration::ZERO,
            Ok(calls) => self.total / calls,
            Err(_) => Duration::from_secs_f64(self.total.as_secs_f64() / self.calls as f64),
        }
    }

    /// Adds one completed scope of `elapsed`.
    pub fn record(&mut self, elapsed: Duration) {
        if self.calls == 0 {
            self.min = elapsed;
            self.max = elapsed;
        } else {
            self.min = self.min.min(elapsed);
            self.max = self.max.max(elapsed);
        }
        self.calls = self.calls.saturating_add(1);
        self.total = self.total.saturating_add(elapsed);
    }

    #[cfg(feature = "timing")]
    fn reset(&mut self) {
        *self = Self::new(self.name);
    }
}

/// Guard measuring one execution of a named scope; see [`scope!`](crate::scope).
///
/// Records on drop, so early returns and `?` are measured too.
#[must_use = "a scope is measured until the timer is dropped"]
#[derive(Debug)]
pub struct ScopeTimer {
    #[cfg(feature = "timing")]
    name: &'static str,
    #[cfg(feature = "timing")]
    start: std::time::Instant,
}

impl ScopeTimer {
    /// Starts measuring `name`. Names should be stable (tools match on them)
    /// and dot-separated from coarse to fine, for example `frame.render`.
    #[inline]
    pub fn start(name: &'static str) -> Self {
        #[cfg(feature = "timing")]
        {
            Self {
                name,
                start: std::time::Instant::now(),
            }
        }
        #[cfg(not(feature = "timing"))]
        {
            let _unused = name;
            Self {}
        }
    }
}

#[cfg(feature = "timing")]
impl Drop for ScopeTimer {
    #[inline]
    fn drop(&mut self) {
        enabled::record(self.name, self.start.elapsed());
    }
}

/// Moves the calling thread's statistics for every scope that ran since the
/// last drain into `out` (in first-seen order) and resets them.
///
/// Appends to `out` without clearing it. Nothing is appended when no scope ran
/// or when the `timing` feature is off.
pub fn drain_thread_scopes(out: &mut Vec<ScopeStats>) {
    #[cfg(feature = "timing")]
    enabled::drain(out);
    #[cfg(not(feature = "timing"))]
    let _unused = out;
}

#[cfg(feature = "timing")]
mod enabled {
    use std::cell::RefCell;
    use std::time::Duration;

    use super::ScopeStats;

    thread_local! {
        // One entry per scope name seen on this thread; entries are reset,
        // never removed, so steady state does not allocate.
        static SCOPES: RefCell<Vec<ScopeStats>> = const { RefCell::new(Vec::new()) };
    }

    pub(super) fn record(name: &'static str, elapsed: Duration) {
        // Dropped silently during thread teardown or re-entrant drains.
        let _ignored = SCOPES.try_with(|cell| {
            if let Ok(mut scopes) = cell.try_borrow_mut() {
                match scopes
                    .iter_mut()
                    .find(|stats| std::ptr::eq(stats.name, name) || stats.name == name)
                {
                    Some(stats) => stats.record(elapsed),
                    None => {
                        let mut stats = ScopeStats::new(name);
                        stats.record(elapsed);
                        scopes.push(stats);
                    }
                }
            }
        });
    }

    pub(super) fn drain(out: &mut Vec<ScopeStats>) {
        let _ignored = SCOPES.try_with(|cell| {
            if let Ok(mut scopes) = cell.try_borrow_mut() {
                for stats in scopes.iter_mut().filter(|stats| stats.calls > 0) {
                    out.push(*stats);
                    stats.reset();
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stats_track_calls_total_min_max_and_mean() {
        let mut stats = ScopeStats::new("s");
        assert_eq!(stats.mean(), Duration::ZERO);
        for ms in [4, 1, 7] {
            stats.record(Duration::from_millis(ms));
        }
        assert_eq!(stats.calls, 3);
        assert_eq!(stats.total, Duration::from_millis(12));
        assert_eq!(stats.min, Duration::from_millis(1));
        assert_eq!(stats.max, Duration::from_millis(7));
        assert_eq!(stats.mean(), Duration::from_millis(4));
    }

    #[test]
    fn stats_saturate_instead_of_overflowing() {
        let mut stats = ScopeStats::new("s");
        stats.record(Duration::MAX);
        stats.record(Duration::MAX);
        assert_eq!(stats.total, Duration::MAX);
        assert_eq!(stats.calls, 2);
    }

    #[cfg(feature = "timing")]
    #[test]
    fn scopes_aggregate_per_name_and_reset_on_drain() {
        // Test threads are reused, so start from a clean slate.
        drain_thread_scopes(&mut Vec::new());

        for _ in 0..3 {
            let _outer = ScopeTimer::start("test.outer");
            let _inner = ScopeTimer::start("test.inner");
        }
        {
            let _once = ScopeTimer::start("test.once");
        }

        let mut out = Vec::new();
        drain_thread_scopes(&mut out);
        let names: Vec<_> = out.iter().map(|stats| (stats.name, stats.calls)).collect();
        assert_eq!(
            names,
            [("test.inner", 3), ("test.outer", 3), ("test.once", 1)],
            "first-seen order is drop order"
        );
        for stats in &out {
            assert!(stats.min <= stats.max);
            assert!(stats.max <= stats.total);
        }

        let mut again = Vec::new();
        drain_thread_scopes(&mut again);
        assert!(again.is_empty(), "drain resets every scope");

        {
            let _outer = ScopeTimer::start("test.outer");
        }
        drain_thread_scopes(&mut again);
        assert_eq!(again.len(), 1);
        assert_eq!(again[0].calls, 1);
    }

    #[cfg(feature = "timing")]
    #[test]
    fn scopes_are_per_thread() {
        drain_thread_scopes(&mut Vec::new());
        std::thread::spawn(|| {
            let _other = ScopeTimer::start("test.other_thread");
        })
        .join()
        .unwrap();
        let mut out = Vec::new();
        drain_thread_scopes(&mut out);
        assert!(out.iter().all(|stats| stats.name != "test.other_thread"));
    }

    #[cfg(not(feature = "timing"))]
    #[test]
    fn disabled_timer_is_zero_sized_and_records_nothing() {
        const { assert!(!TIMING_ENABLED) };
        assert_eq!(std::mem::size_of::<ScopeTimer>(), 0);
        assert!(!std::mem::needs_drop::<ScopeTimer>());
        {
            let _timer = ScopeTimer::start("test.disabled");
        }
        let mut out = Vec::new();
        drain_thread_scopes(&mut out);
        assert!(out.is_empty());
    }
}
