//! Log levels, the compile-time ceiling and the process-wide runtime filter.

use std::fmt;
use std::str::FromStr;
use std::sync::atomic::{AtomicU8, Ordering};

use crate::error::{ProfilerError, ProfilerErrorKind};

/// Severity of a log record, from most to least severe.
///
/// A record is emitted when its level is at or above both
/// [`STATIC_MAX_LEVEL`] (compile time) and [`max_level`] (runtime); "above"
/// means more severe, so `Level::Error < Level::Trace`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum Level {
    /// The operation failed.
    Error = 1,
    /// Something unexpected happened and the engine continues degraded.
    Warn = 2,
    /// Lifecycle milestones and periodic summaries.
    Info = 3,
    /// Detail useful while developing a subsystem.
    Debug = 4,
    /// Very verbose detail; never on per-entity or inner-loop paths.
    Trace = 5,
}

impl Level {
    /// Every level, most severe first.
    pub const ALL: [Self; 5] = [
        Self::Error,
        Self::Warn,
        Self::Info,
        Self::Debug,
        Self::Trace,
    ];

    /// Upper-case name used in log output (for example `WARN`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Error => "ERROR",
            Self::Warn => "WARN",
            Self::Info => "INFO",
            Self::Debug => "DEBUG",
            Self::Trace => "TRACE",
        }
    }

    const fn from_u8(raw: u8) -> Self {
        match raw {
            1 => Self::Error,
            2 => Self::Warn,
            3 => Self::Info,
            4 => Self::Debug,
            _ => Self::Trace,
        }
    }
}

impl fmt::Display for Level {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Level {
    type Err = ProfilerError;

    /// Parses a level name, ignoring ASCII case and surrounding whitespace.
    ///
    /// # Errors
    ///
    /// Returns [`ProfilerErrorKind::InvalidLevel`] (`PROF-0002`) for any other
    /// text.
    #[track_caller]
    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        let trimmed = raw.trim();
        match Self::ALL
            .into_iter()
            .find(|level| level.as_str().eq_ignore_ascii_case(trimmed))
        {
            Some(level) => Ok(level),
            // Built outside a closure so `#[track_caller]` reports the caller.
            None => Err(ProfilerError::new(ProfilerErrorKind::InvalidLevel)
                .with_detail(format!("got `{}`", trimmed.escape_debug()))),
        }
    }
}

/// Least severe level compiled into this build.
///
/// `Trace` in builds with debug assertions; `Info` otherwise, so `debug!` and
/// `trace!` cost nothing in release builds: the macros test this constant
/// before evaluating any argument.
pub const STATIC_MAX_LEVEL: Level = if cfg!(debug_assertions) {
    Level::Trace
} else {
    Level::Info
};

/// Runtime filter; `Info` until [`set_max_level`] changes it.
static MAX_LEVEL: AtomicU8 = AtomicU8::new(Level::Info as u8);

/// Least severe level currently emitted (never above [`STATIC_MAX_LEVEL`]).
pub fn max_level() -> Level {
    Level::from_u8(MAX_LEVEL.load(Ordering::Relaxed))
}

/// Sets the least severe level emitted from now on, for the whole process.
///
/// Levels beyond [`STATIC_MAX_LEVEL`] stay compiled out regardless.
pub fn set_max_level(level: Level) {
    MAX_LEVEL.store(level.min(STATIC_MAX_LEVEL) as u8, Ordering::Relaxed);
}

/// Whether a record at `level` would be emitted.
///
/// One constant comparison plus one relaxed atomic load; the log macros call it
/// before formatting anything.
#[inline]
pub fn enabled(level: Level) -> bool {
    (level as u8) <= (STATIC_MAX_LEVEL as u8) && (level as u8) <= MAX_LEVEL.load(Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_order_from_most_to_least_severe() {
        assert!(Level::Error < Level::Warn);
        assert!(Level::Warn < Level::Info);
        assert!(Level::Info < Level::Debug);
        assert!(Level::Debug < Level::Trace);
    }

    #[test]
    fn parse_accepts_any_case_and_rejects_unknown_names() {
        for level in Level::ALL {
            assert_eq!(level.as_str().parse::<Level>().ok(), Some(level));
            assert_eq!(
                level.as_str().to_ascii_lowercase().parse::<Level>().ok(),
                Some(level)
            );
        }
        assert_eq!(" Debug ".parse::<Level>().ok(), Some(Level::Debug));

        let err = Level::from_str("verbose").unwrap_err();
        assert_eq!(err.kind(), ProfilerErrorKind::InvalidLevel);
        assert_eq!(err.location().file(), file!(), "location is the caller's");
        assert_eq!(err.detail(), Some("got `verbose`"));
        assert!("".parse::<Level>().is_err());
    }

    #[test]
    fn from_u8_round_trips_every_level() {
        for level in Level::ALL {
            assert_eq!(Level::from_u8(level as u8), level);
        }
    }

    #[test]
    fn static_ceiling_matches_build_profile() {
        if cfg!(debug_assertions) {
            assert_eq!(STATIC_MAX_LEVEL, Level::Trace);
        } else {
            assert_eq!(STATIC_MAX_LEVEL, Level::Info);
        }
    }
}
