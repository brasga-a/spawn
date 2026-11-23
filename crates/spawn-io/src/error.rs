//! Error type of `spawn-io` (ADR-0009: hand-written, located, coded).

use std::backtrace::{Backtrace, BacktraceStatus};
use std::fmt;
use std::panic::Location;

/// What went wrong in an [`IoError`].
///
/// Each kind has a stable error code (see [`IoErrorKind::code`]); codes are
/// never reused or renumbered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum IoErrorKind {
    /// `IO-0001`: a virtual path is empty, absolute, too long, or contains a
    /// `.`/`..` segment, an empty segment, a backslash or a control character.
    InvalidPath,
    /// `IO-0002`: no file exists at the path inside the source.
    NotFound,
    /// `IO-0003`: the file is larger than the caller's byte limit.
    TooLarge,
    /// `IO-0004`: the operating system reported a read or metadata failure.
    ReadFailed,
    /// `IO-0005`: the path resolves outside the source root (for example
    /// through a symbolic link).
    OutsideRoot,
}

impl IoErrorKind {
    /// Stable, searchable error code of this kind.
    pub const fn code(self) -> &'static str {
        match self {
            Self::InvalidPath => "IO-0001",
            Self::NotFound => "IO-0002",
            Self::TooLarge => "IO-0003",
            Self::ReadFailed => "IO-0004",
            Self::OutsideRoot => "IO-0005",
        }
    }

    /// One-line description of this kind.
    pub const fn message(self) -> &'static str {
        match self {
            Self::InvalidPath => "invalid virtual path",
            Self::NotFound => "file not found",
            Self::TooLarge => "file exceeds the byte limit",
            Self::ReadFailed => "file read failed",
            Self::OutsideRoot => "path resolves outside the source root",
        }
    }
}

/// Error returned by `spawn-io`.
///
/// Boxed so `Result<T, IoError>` stays pointer-sized. Carries the kind, the
/// source location where the failure was detected, the path involved, a
/// detail, the operating-system cause as opaque text and, when enabled through
/// `RUST_BACKTRACE`, a backtrace (`SPN-INV-032`, `SPN-INV-081`).
#[derive(Debug)]
pub struct IoError(Box<IoErrorInner>);

#[derive(Debug)]
struct IoErrorInner {
    kind: IoErrorKind,
    location: &'static Location<'static>,
    path: Option<String>,
    detail: Option<String>,
    cause: Option<String>,
    backtrace: Backtrace,
}

impl IoError {
    /// Creates an error of `kind`, recording the caller's source location.
    #[track_caller]
    pub fn new(kind: IoErrorKind) -> Self {
        Self(Box::new(IoErrorInner {
            kind,
            location: Location::caller(),
            path: None,
            detail: None,
            cause: None,
            backtrace: Backtrace::capture(),
        }))
    }

    /// Attaches the path involved.
    #[must_use]
    pub fn with_path(mut self, path: impl Into<String>) -> Self {
        self.0.path = Some(path.into());
        self
    }

    /// Attaches a human-readable reason.
    #[must_use]
    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.0.detail = Some(detail.into());
        self
    }

    /// Records `cause` (and its whole `source()` chain) as opaque text.
    #[must_use]
    pub fn with_cause(mut self, cause: &(dyn std::error::Error + 'static)) -> Self {
        let mut message = cause.to_string();
        let mut next = cause.source();
        while let Some(inner) = next {
            message.push_str(": ");
            message.push_str(&inner.to_string());
            next = inner.source();
        }
        self.0.cause = Some(message);
        self
    }

    /// What went wrong.
    pub fn kind(&self) -> IoErrorKind {
        self.0.kind
    }

    /// Stable error code (e.g. `IO-0002`).
    pub fn code(&self) -> &'static str {
        self.0.kind.code()
    }

    /// Source location where the error was created.
    pub fn location(&self) -> &'static Location<'static> {
        self.0.location
    }

    /// Path involved, if recorded.
    pub fn path(&self) -> Option<&str> {
        self.0.path.as_deref()
    }

    /// Reason, if recorded.
    pub fn detail(&self) -> Option<&str> {
        self.0.detail.as_deref()
    }

    /// Backtrace captured when the error was created; empty unless enabled
    /// through `RUST_BACKTRACE` / `RUST_LIB_BACKTRACE`.
    pub fn backtrace(&self) -> &Backtrace {
        &self.0.backtrace
    }
}

impl fmt::Display for IoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "error[{}]: {}\n  --> {}:{}:{}",
            self.0.kind.code(),
            self.0.kind.message(),
            self.0.location.file(),
            self.0.location.line(),
            self.0.location.column()
        )?;
        if let Some(path) = &self.0.path {
            write!(f, "\n   = path: {path}")?;
        }
        if let Some(detail) = &self.0.detail {
            write!(f, "\n   = detail: {detail}")?;
        }
        if let Some(cause) = &self.0.cause {
            write!(f, "\ncaused by: {cause}")?;
        }
        if self.0.backtrace.status() == BacktraceStatus::Captured {
            write!(f, "\nbacktrace:\n{}", self.0.backtrace)?;
        }
        Ok(())
    }
}

impl std::error::Error for IoError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_stable_and_unique() {
        let kinds = [
            IoErrorKind::InvalidPath,
            IoErrorKind::NotFound,
            IoErrorKind::TooLarge,
            IoErrorKind::ReadFailed,
            IoErrorKind::OutsideRoot,
        ];
        let codes: Vec<&str> = kinds.iter().map(|k| k.code()).collect();
        assert_eq!(
            codes,
            ["IO-0001", "IO-0002", "IO-0003", "IO-0004", "IO-0005"]
        );
    }

    #[test]
    fn report_names_code_location_path_and_detail() {
        let error = IoError::new(IoErrorKind::NotFound)
            .with_path("textures/brick.png")
            .with_detail("no such file in source `assets`");
        let report = error.to_string();
        assert!(report.starts_with("error[IO-0002]: file not found\n  --> "));
        // `file!()` uses the platform separator, as the recorded location does.
        assert!(report.contains(file!()), "{report}");
        assert!(report.contains("= path: textures/brick.png"));
        assert!(report.contains("= detail: no such file in source `assets`"));
        assert_eq!(std::mem::size_of::<IoError>(), std::mem::size_of::<usize>());
    }
}
