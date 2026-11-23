//! Error type of `spawn-assets` (ADR-0009: hand-written, located, coded).

use std::backtrace::{Backtrace, BacktraceStatus};
use std::fmt;
use std::panic::Location;

/// What went wrong in an [`AssetError`].
///
/// Each kind has a stable error code (see [`AssetErrorKind::code`]); codes are
/// never reused or renumbered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum AssetErrorKind {
    /// `AST-0001`: a `.meta` sidecar or catalog is malformed, has an
    /// unsupported `version`, or contains unknown fields.
    InvalidMeta,
    /// `AST-0002`: a cooked asset file is truncated, corrupt, oversized, or
    /// uses an unsupported format version.
    InvalidCookedAsset,
    /// `AST-0003`: the cooked file of an asset could not be read from its
    /// source (the cause names the `IO-` error).
    SourceReadFailed,
    /// `AST-0004`: a cooked file declares a different asset ID or kind than
    /// the one requested.
    AssetMismatch,
    /// `AST-0005`: an asset depends on itself, directly or transitively.
    DependencyCycle,
    /// `AST-0006`: loading the asset would exceed the store's memory budget.
    BudgetExceeded,
    /// `AST-0007`: an asset ID string is not a UUID.
    InvalidAssetId,
}

impl AssetErrorKind {
    /// Stable, searchable error code of this kind.
    pub const fn code(self) -> &'static str {
        match self {
            Self::InvalidMeta => "AST-0001",
            Self::InvalidCookedAsset => "AST-0002",
            Self::SourceReadFailed => "AST-0003",
            Self::AssetMismatch => "AST-0004",
            Self::DependencyCycle => "AST-0005",
            Self::BudgetExceeded => "AST-0006",
            Self::InvalidAssetId => "AST-0007",
        }
    }

    /// One-line description of this kind.
    pub const fn message(self) -> &'static str {
        match self {
            Self::InvalidMeta => "invalid asset metadata",
            Self::InvalidCookedAsset => "invalid cooked asset",
            Self::SourceReadFailed => "cooked asset could not be read",
            Self::AssetMismatch => "cooked asset does not match the requested ID or kind",
            Self::DependencyCycle => "asset dependency cycle",
            Self::BudgetExceeded => "asset memory budget exceeded",
            Self::InvalidAssetId => "invalid asset ID",
        }
    }
}

/// Error returned by `spawn-assets`.
///
/// Boxed so `Result<T, AssetError>` stays pointer-sized. Carries the kind, the
/// source location where the failure was detected, the file and field
/// involved, a reason, the cause as opaque text and, when enabled through
/// `RUST_BACKTRACE`, a backtrace (`SPN-INV-032`, `SPN-INV-081`).
#[derive(Debug)]
pub struct AssetError(Box<AssetErrorInner>);

#[derive(Debug)]
struct AssetErrorInner {
    kind: AssetErrorKind,
    location: &'static Location<'static>,
    file: Option<String>,
    field: Option<String>,
    detail: Option<String>,
    cause: Option<String>,
    backtrace: Backtrace,
}

impl AssetError {
    /// Creates an error of `kind`, recording the caller's source location.
    #[track_caller]
    pub fn new(kind: AssetErrorKind) -> Self {
        Self(Box::new(AssetErrorInner {
            kind,
            location: Location::caller(),
            file: None,
            field: None,
            detail: None,
            cause: None,
            backtrace: Backtrace::capture(),
        }))
    }

    /// Attaches the file (or asset) involved (`SPN-INV-081`).
    #[must_use]
    pub fn with_file(mut self, file: impl Into<String>) -> Self {
        self.0.file = Some(file.into());
        self
    }

    /// Attaches the field or node involved (`SPN-INV-081`).
    #[must_use]
    pub fn with_field(mut self, field: impl Into<String>) -> Self {
        self.0.field = Some(field.into());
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
    pub fn kind(&self) -> AssetErrorKind {
        self.0.kind
    }

    /// Stable error code (e.g. `AST-0003`).
    pub fn code(&self) -> &'static str {
        self.0.kind.code()
    }

    /// Source location where the error was created.
    pub fn location(&self) -> &'static Location<'static> {
        self.0.location
    }

    /// File (or asset) involved, if recorded.
    pub fn file(&self) -> Option<&str> {
        self.0.file.as_deref()
    }

    /// Field or node involved, if recorded.
    pub fn field(&self) -> Option<&str> {
        self.0.field.as_deref()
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

impl fmt::Display for AssetError {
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
        if let Some(file) = &self.0.file {
            write!(f, "\n   = file: {file}")?;
        }
        if let Some(field) = &self.0.field {
            write!(f, "\n   = field: {field}")?;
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

impl std::error::Error for AssetError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_stable_and_unique() {
        let kinds = [
            AssetErrorKind::InvalidMeta,
            AssetErrorKind::InvalidCookedAsset,
            AssetErrorKind::SourceReadFailed,
            AssetErrorKind::AssetMismatch,
            AssetErrorKind::DependencyCycle,
            AssetErrorKind::BudgetExceeded,
            AssetErrorKind::InvalidAssetId,
        ];
        let codes: Vec<&str> = kinds.iter().map(|k| k.code()).collect();
        assert_eq!(
            codes,
            [
                "AST-0001", "AST-0002", "AST-0003", "AST-0004", "AST-0005", "AST-0006", "AST-0007"
            ]
        );
    }

    #[test]
    fn report_names_file_field_and_reason() {
        let error = AssetError::new(AssetErrorKind::InvalidMeta)
            .with_file("models/crate.glb.meta")
            .with_field("version")
            .with_detail("unsupported version 9 (expected 1)");
        let report = error.to_string();
        assert!(report.starts_with("error[AST-0001]: invalid asset metadata\n  --> "));
        assert!(report.contains("= file: models/crate.glb.meta"));
        assert!(report.contains("= field: version"));
        assert!(report.contains("= detail: unsupported version 9 (expected 1)"));
        assert_eq!(
            std::mem::size_of::<AssetError>(),
            std::mem::size_of::<usize>()
        );
    }
}
