//! Error types of `spawn-profiler` (ADR-0009: hand-written, located, coded).

use std::backtrace::{Backtrace, BacktraceStatus};
use std::fmt;
use std::panic::Location;

/// What went wrong in a [`ProfilerError`].
///
/// Each kind has a stable error code (see [`ProfilerErrorKind::code`]); codes
/// are never reused or renumbered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ProfilerErrorKind {
    /// `PROF-0001`: a log sink was already installed for this process.
    SinkAlreadyInstalled,
    /// `PROF-0002`: a log level name is not one of `error`, `warn`, `info`,
    /// `debug`, `trace`.
    InvalidLevel,
}

impl ProfilerErrorKind {
    /// Stable, searchable error code of this kind.
    pub const fn code(self) -> &'static str {
        match self {
            Self::SinkAlreadyInstalled => "PROF-0001",
            Self::InvalidLevel => "PROF-0002",
        }
    }

    /// One-line description of this kind.
    pub const fn message(self) -> &'static str {
        match self {
            Self::SinkAlreadyInstalled => "a log sink is already installed for this process",
            Self::InvalidLevel => {
                "log level must be one of `error`, `warn`, `info`, `debug`, `trace`"
            }
        }
    }
}

/// Error returned by `spawn-profiler`.
///
/// Carries the kind, the source location of the failing call (constructors use
/// `#[track_caller]`), an optional detail naming the offending value, and, when
/// enabled through `RUST_BACKTRACE`, a backtrace. `Display` renders a
/// compiler-like report:
///
/// ```text
/// error[PROF-0002]: log level must be one of `error`, `warn`, `info`, `debug`, `trace`
///   --> src/options.rs:88:17
///    = detail: got `verbose`
/// ```
#[derive(Debug)]
pub struct ProfilerError {
    kind: ProfilerErrorKind,
    location: &'static Location<'static>,
    detail: Option<String>,
    backtrace: Backtrace,
}

impl ProfilerError {
    /// Creates an error of `kind`, recording the caller's source location.
    #[track_caller]
    pub(crate) fn new(kind: ProfilerErrorKind) -> Self {
        Self {
            kind,
            location: Location::caller(),
            detail: None,
            backtrace: Backtrace::capture(),
        }
    }

    /// Adds a detail line naming the offending value.
    pub(crate) fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    /// What went wrong.
    pub const fn kind(&self) -> ProfilerErrorKind {
        self.kind
    }

    /// Stable error code (for example `PROF-0001`).
    pub const fn code(&self) -> &'static str {
        self.kind.code()
    }

    /// Source location of the failing call into `spawn-profiler`.
    pub const fn location(&self) -> &'static Location<'static> {
        self.location
    }

    /// Offending value, if recorded.
    pub fn detail(&self) -> Option<&str> {
        self.detail.as_deref()
    }

    /// Backtrace captured when the error was created; empty unless enabled
    /// through `RUST_BACKTRACE` / `RUST_LIB_BACKTRACE`.
    pub fn backtrace(&self) -> &Backtrace {
        &self.backtrace
    }
}

impl fmt::Display for ProfilerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "error[{}]: {}\n  --> {}:{}:{}",
            self.kind.code(),
            self.kind.message(),
            self.location.file(),
            self.location.line(),
            self.location.column()
        )?;
        if let Some(detail) = &self.detail {
            write!(f, "\n   = detail: {detail}")?;
        }
        if self.backtrace.status() == BacktraceStatus::Captured {
            write!(f, "\nbacktrace:\n{}", self.backtrace)?;
        }
        Ok(())
    }
}

impl std::error::Error for ProfilerError {}

#[cfg(test)]
mod tests {
    use super::*;

    fn normalize_location(report: &str) -> String {
        report
            .lines()
            .take_while(|line| *line != "backtrace:")
            .map(|line| {
                if let Some(rest) = line.strip_prefix("  --> ") {
                    let file_only = rest
                        .rsplit_once(':')
                        .and_then(|(prefix, _col)| prefix.rsplit_once(':'))
                        .map_or(rest, |(file, _line)| file)
                        .replace('\\', "/");
                    format!("  --> {file_only}:<LINE>:<COL>")
                } else {
                    line.to_owned()
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn codes_are_stable_and_unique() {
        let kinds = [
            ProfilerErrorKind::SinkAlreadyInstalled,
            ProfilerErrorKind::InvalidLevel,
        ];
        let codes: Vec<_> = kinds.iter().map(|kind| kind.code()).collect();
        assert_eq!(codes, ["PROF-0001", "PROF-0002"]);
    }

    #[test]
    fn report_points_at_caller_and_includes_detail() {
        let err = ProfilerError::new(ProfilerErrorKind::InvalidLevel).with_detail("got `loud`");
        assert_eq!(err.code(), "PROF-0002");
        assert_eq!(err.location().file(), file!());
        assert_eq!(err.detail(), Some("got `loud`"));
        assert_eq!(
            normalize_location(&err.to_string()),
            "error[PROF-0002]: log level must be one of `error`, `warn`, `info`, `debug`, `trace`\n  \
             --> crates/spawn-profiler/src/error.rs:<LINE>:<COL>\n   = detail: got `loud`"
        );
    }
}
