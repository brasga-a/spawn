//! `spawn-io`: Filesystem/stream/byte-level resource access.
//!
//! - [`VirtualPath`]: a validated, `/`-separated path relative to a source
//!   root that can never name a file outside it.
//! - [`ByteSource`]: read-only, size-bounded file access by virtual path, with
//!   [`DirectorySource`] (a directory on disk, rejecting symbolic links that
//!   leave the root) and [`MemorySource`] (in-memory files for tests).
//! - The located, coded [`IoError`] (ADR-0009).
//!
//! Ownership, boundaries and rules are in this crate's `AGENTS.md`.

#![forbid(unsafe_code)]

mod error;
mod path;
mod source;

pub use error::{IoError, IoErrorKind};
pub use path::{MAX_VIRTUAL_PATH_BYTES, VirtualPath};
pub use source::{ByteSource, DirectorySource, MAX_LIST_DEPTH, MAX_LISTED_FILES, MemorySource};
