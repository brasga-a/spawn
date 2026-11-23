//! `spawn-profiler`: the engine's logging facade and timing scopes (ADR-0009).
//!
//! # Logging
//!
//! Five levels ([`Level`]), a target (the module path unless given), and
//! structured key-value fields after a `;`:
//!
//! ```
//! use spawn_profiler::{info, warn};
//!
//! let meshes = 3;
//! let backlog = std::time::Duration::from_millis(40);
//! info!("scene initialized"; meshes = meshes, instances = 12);
//! warn!(target: "spawn-engine", "dropped simulation backlog"; dropped = ?backlog);
//! ```
//!
//! `key = value` renders with `Display`, `key = ?value` with `Debug`. The
//! macros check [`enabled`] before evaluating any argument, and levels beyond
//! [`STATIC_MAX_LEVEL`] (`debug` and `trace` in release builds) compile to
//! nothing. Records go to the [`Sink`] installed with [`set_sink`], or to
//! [`StderrSink`] when none is.
//!
//! # Timing
//!
//! [`scope!`] measures the rest of the enclosing block and aggregates it per
//! thread under a stable name; [`drain_thread_scopes`] collects the totals:
//!
//! ```
//! fn frame() {
//!     spawn_profiler::scope!("frame");
//!     // ... work ...
//! }
//!
//! frame();
//! let mut stats = Vec::new();
//! spawn_profiler::drain_thread_scopes(&mut stats);
//! if spawn_profiler::TIMING_ENABLED {
//!     assert_eq!(stats[0].name, "frame");
//! }
//! ```
//!
//! Timing is compiled in only with the `timing` feature; without it
//! [`ScopeTimer`] is an empty type and nothing reads the clock.

#![forbid(unsafe_code)]

mod error;
mod level;
mod log;
mod timing;

pub use error::{ProfilerError, ProfilerErrorKind};
pub use level::{Level, STATIC_MAX_LEVEL, enabled, max_level, set_max_level};
pub use log::{Field, FieldValue, Record, Sink, StderrSink, flush, set_sink, uptime, write_record};
pub use timing::{ScopeStats, ScopeTimer, TIMING_ENABLED, drain_thread_scopes};

#[doc(hidden)]
pub mod __private {
    pub use crate::log::dispatch;
}

/// Logs a record at an explicit [`Level`].
///
/// ```
/// spawn_profiler::log!(spawn_profiler::Level::Info, "ready");
/// spawn_profiler::log!(target: "my-subsystem", spawn_profiler::Level::Debug, "loaded {} items", 4; bytes = 512);
/// ```
#[macro_export]
macro_rules! log {
    (target: $target:expr, $level:expr, $fmt:literal $(, $arg:expr)* $(; $($fields:tt)+)?) => {{
        let level: $crate::Level = $level;
        if $crate::enabled(level) {
            $crate::__private::dispatch(
                level,
                $target,
                ::core::format_args!($fmt $(, $arg)*),
                &$crate::__fields!([] $($($fields)+)?),
            );
        }
    }};
    ($level:expr, $fmt:literal $(, $arg:expr)* $(; $($fields:tt)+)?) => {
        $crate::log!(target: ::core::module_path!(), $level, $fmt $(, $arg)* $(; $($fields)+)?)
    };
}

/// Builds the field array of a log macro call (`key = value`, `key = ?value`).
#[doc(hidden)]
#[macro_export]
macro_rules! __fields {
    ([$($out:expr),*]) => { [$($out),*] };
    ([$($out:expr),*] $key:ident = ? $value:expr $(, $($rest:tt)*)?) => {
        $crate::__fields!(
            [$($out,)* $crate::Field::debug(::core::stringify!($key), &$value)]
            $($($rest)*)?
        )
    };
    ([$($out:expr),*] $key:ident = $value:expr $(, $($rest:tt)*)?) => {
        $crate::__fields!(
            [$($out,)* $crate::Field::display(::core::stringify!($key), &$value)]
            $($($rest)*)?
        )
    };
}

/// Logs at [`Level::Error`]; same syntax as [`log!`] without the level.
#[macro_export]
macro_rules! error {
    (target: $target:expr, $($rest:tt)+) => { $crate::log!(target: $target, $crate::Level::Error, $($rest)+) };
    ($($rest:tt)+) => { $crate::log!($crate::Level::Error, $($rest)+) };
}

/// Logs at [`Level::Warn`]; same syntax as [`log!`] without the level.
#[macro_export]
macro_rules! warn {
    (target: $target:expr, $($rest:tt)+) => { $crate::log!(target: $target, $crate::Level::Warn, $($rest)+) };
    ($($rest:tt)+) => { $crate::log!($crate::Level::Warn, $($rest)+) };
}

/// Logs at [`Level::Info`]; same syntax as [`log!`] without the level.
#[macro_export]
macro_rules! info {
    (target: $target:expr, $($rest:tt)+) => { $crate::log!(target: $target, $crate::Level::Info, $($rest)+) };
    ($($rest:tt)+) => { $crate::log!($crate::Level::Info, $($rest)+) };
}

/// Logs at [`Level::Debug`]; same syntax as [`log!`] without the level.
#[macro_export]
macro_rules! debug {
    (target: $target:expr, $($rest:tt)+) => { $crate::log!(target: $target, $crate::Level::Debug, $($rest)+) };
    ($($rest:tt)+) => { $crate::log!($crate::Level::Debug, $($rest)+) };
}

/// Logs at [`Level::Trace`]; same syntax as [`log!`] without the level.
#[macro_export]
macro_rules! trace {
    (target: $target:expr, $($rest:tt)+) => { $crate::log!(target: $target, $crate::Level::Trace, $($rest)+) };
    ($($rest:tt)+) => { $crate::log!($crate::Level::Trace, $($rest)+) };
}

/// Measures the rest of the enclosing block as the scope `name` (a
/// `&'static str`); see [`ScopeTimer`].
#[macro_export]
macro_rules! scope {
    ($name:expr) => {
        let _spawn_profiler_scope = $crate::ScopeTimer::start($name);
    };
}
