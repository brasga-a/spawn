//! Error types of `spawn-ecs` (ADR-0009: hand-written, located, coded).

use std::backtrace::{Backtrace, BacktraceStatus};
use std::fmt;
use std::panic::Location;

/// What went wrong in an [`EcsError`].
///
/// Each kind has a stable error code (see [`EcsErrorKind::code`]); codes are
/// never reused or renumbered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum EcsErrorKind {
    /// `ECS-0001`: the entity was despawned, never spawned in this world, or its
    /// generation does not match the live entity at that index.
    StaleEntity,
    /// `ECS-0002`: the entity is alive but does not have the requested component.
    MissingComponent,
    /// `ECS-0003`: a query accesses the same component mutably and a second time
    /// (`(&mut A, &A)`, `(&mut A, &mut A)`).
    QueryAliasing,
    /// `ECS-0004`: storage is already borrowed in a way that conflicts with the
    /// requested access (for example two live queries writing the same
    /// component).
    BorrowConflict,
    /// `ECS-0005`: a system used a component or resource it did not declare, or
    /// wrote one it declared as read-only.
    UndeclaredAccess,
    /// `ECS-0006`: a bundle lists the same component type more than once.
    DuplicateComponent,
    /// `ECS-0007`: spawning would exceed the world's entity limit or the 32-bit
    /// entity index space.
    EntityLimit,
    /// `ECS-0008`: the requested resource is not stored in the world.
    MissingResource,
    /// `ECS-0009`: the schedule is invalid (unknown or duplicate stage, duplicate
    /// system name, unknown ordering target, contradictory or cyclic ordering).
    InvalidSchedule,
    /// `ECS-0010`: a system returned an error; the cause holds the system's error.
    SystemFailed,
    /// `ECS-0011`: a command buffer was applied to a different world than the one
    /// it reserved entities from.
    WorldMismatch,
    /// `ECS-0012`: an internal storage invariant was violated. Always a bug in
    /// `spawn-ecs`; reported instead of panicking.
    Internal,
    /// `ECS-0013`: storage was poisoned: a panic happened while it was
    /// mutably borrowed (for example inside a query closure), so its contents
    /// may be logically inconsistent. Every later access to it fails.
    Poisoned,
}

impl EcsErrorKind {
    /// Stable, searchable error code of this kind.
    pub const fn code(self) -> &'static str {
        match self {
            Self::StaleEntity => "ECS-0001",
            Self::MissingComponent => "ECS-0002",
            Self::QueryAliasing => "ECS-0003",
            Self::BorrowConflict => "ECS-0004",
            Self::UndeclaredAccess => "ECS-0005",
            Self::DuplicateComponent => "ECS-0006",
            Self::EntityLimit => "ECS-0007",
            Self::MissingResource => "ECS-0008",
            Self::InvalidSchedule => "ECS-0009",
            Self::SystemFailed => "ECS-0010",
            Self::WorldMismatch => "ECS-0011",
            Self::Internal => "ECS-0012",
            Self::Poisoned => "ECS-0013",
        }
    }

    /// One-line description of this kind.
    pub const fn message(self) -> &'static str {
        match self {
            Self::StaleEntity => "entity is not alive in this world",
            Self::MissingComponent => "entity does not have the requested component",
            Self::QueryAliasing => "query accesses a component mutably more than once",
            Self::BorrowConflict => "storage is already borrowed with conflicting access",
            Self::UndeclaredAccess => "system accessed data it did not declare",
            Self::DuplicateComponent => "bundle contains the same component more than once",
            Self::EntityLimit => "entity limit reached",
            Self::MissingResource => "resource is not present in the world",
            Self::InvalidSchedule => "schedule is invalid",
            Self::SystemFailed => "system failed",
            Self::WorldMismatch => "command buffer belongs to a different world",
            Self::Internal => "internal ECS storage invariant violated",
            Self::Poisoned => "storage poisoned by a panic during a mutable borrow",
        }
    }
}

/// Error returned by `spawn-ecs`.
///
/// Carries the kind, the source location of the failing call (public entry
/// points use `#[track_caller]`), an optional detail naming the offending
/// entity, type or system, an optional underlying cause flattened to opaque
/// text, and, when enabled through `RUST_BACKTRACE`, a backtrace. `Display`
/// renders a compiler-like report:
///
/// ```text
/// error[ECS-0001]: entity is not alive in this world
///   --> src/game.rs:42:17
///    = detail: Entity(3v1)
/// ```
#[derive(Debug)]
pub struct EcsError {
    kind: EcsErrorKind,
    location: &'static Location<'static>,
    detail: Option<String>,
    cause: Option<Cause>,
    backtrace: Backtrace,
}

impl EcsError {
    /// Creates an error of `kind`, recording the caller's source location.
    ///
    /// Public so systems can report their own failures with an ECS error code.
    #[track_caller]
    pub fn new(kind: EcsErrorKind) -> Self {
        Self {
            kind,
            location: Location::caller(),
            detail: None,
            cause: None,
            backtrace: Backtrace::capture(),
        }
    }

    /// Adds a detail line naming the offending entity, type, or system.
    #[must_use]
    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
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
        self.cause = Some(Cause(message));
        self
    }

    /// Re-attributes the error to `location` (the public entry point's caller).
    pub(crate) const fn at(mut self, location: &'static Location<'static>) -> Self {
        self.location = location;
        self
    }

    /// What went wrong.
    pub const fn kind(&self) -> EcsErrorKind {
        self.kind
    }

    /// Stable error code (for example `ECS-0001`).
    pub const fn code(&self) -> &'static str {
        self.kind.code()
    }

    /// Source location where the error was created.
    pub const fn location(&self) -> &'static Location<'static> {
        self.location
    }

    /// Offending entity, type, or system, if recorded.
    pub fn detail(&self) -> Option<&str> {
        self.detail.as_deref()
    }

    /// Backtrace captured when the error was created; empty unless enabled
    /// through `RUST_BACKTRACE` / `RUST_LIB_BACKTRACE`.
    pub fn backtrace(&self) -> &Backtrace {
        &self.backtrace
    }
}

impl fmt::Display for EcsError {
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
        if let Some(cause) = &self.cause {
            write!(f, "\ncaused by: {cause}")?;
        }
        if self.backtrace.status() == BacktraceStatus::Captured {
            write!(f, "\nbacktrace:\n{}", self.backtrace)?;
        }
        Ok(())
    }
}

impl std::error::Error for EcsError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.cause.as_ref().map(|cause| cause as _)
    }
}

/// Underlying cause of an [`EcsError`], flattened to opaque text.
#[derive(Debug)]
struct Cause(String);

impl fmt::Display for Cause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Cause {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::error::Error as _;

    #[test]
    fn codes_are_stable_and_distinct() {
        let kinds = [
            EcsErrorKind::StaleEntity,
            EcsErrorKind::MissingComponent,
            EcsErrorKind::QueryAliasing,
            EcsErrorKind::BorrowConflict,
            EcsErrorKind::UndeclaredAccess,
            EcsErrorKind::DuplicateComponent,
            EcsErrorKind::EntityLimit,
            EcsErrorKind::MissingResource,
            EcsErrorKind::InvalidSchedule,
            EcsErrorKind::SystemFailed,
            EcsErrorKind::WorldMismatch,
            EcsErrorKind::Internal,
            EcsErrorKind::Poisoned,
        ];
        let codes: Vec<_> = kinds.iter().map(|kind| kind.code()).collect();
        let expected: Vec<String> = (1..=13).map(|n| format!("ECS-{n:04}")).collect();
        assert_eq!(codes, expected);
    }

    #[test]
    fn report_has_code_location_detail_and_flattened_cause() {
        let inner = EcsError::new(EcsErrorKind::MissingComponent).with_detail("Position");
        let error = EcsError::new(EcsErrorKind::SystemFailed)
            .with_detail("system `movement`")
            .with_cause(&inner);
        let line = line!() - 3;
        let report = error.to_string();
        let expected_head = format!(
            "error[ECS-0010]: system failed\n  --> {}:{line}:21\n   = detail: system `movement`\ncaused by: error[ECS-0002]",
            file!()
        );
        assert!(report.starts_with(&expected_head), "report was:\n{report}");
        assert_eq!(error.kind(), EcsErrorKind::SystemFailed);
        assert_eq!(error.code(), "ECS-0010");
        assert_eq!(error.detail(), Some("system `movement`"));
        assert!(error.source().is_some());
    }
}
