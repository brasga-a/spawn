//! Validated, root-relative virtual paths.

use std::fmt;

use crate::error::{IoError, IoErrorKind};

/// Longest accepted virtual path, in bytes.
pub const MAX_VIRTUAL_PATH_BYTES: usize = 1024;

/// A validated path relative to the root of a [`crate::ByteSource`].
///
/// Segments are separated by `/`. A virtual path is never empty or absolute
/// and never contains `.` or `..` segments, empty segments, backslashes,
/// `:` (Windows drives and alternate data streams) or control characters, so
/// joining it under a root can never name a file outside that root.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct VirtualPath(String);

impl VirtualPath {
    /// Validates `path` as a virtual path (`IO-0001` if it is not one).
    #[track_caller]
    pub fn new(path: &str) -> Result<Self, IoError> {
        validate(path)?;
        Ok(Self(path.to_owned()))
    }

    /// Resolves `relative` against the directory `base` (`None` for the root),
    /// applying `.` and `..` segments lexically.
    ///
    /// Returns `IO-0001` if the result would leave the root, is empty, or is
    /// otherwise not a valid virtual path. Used for references between files
    /// (for example a glTF file naming its images).
    #[track_caller]
    pub fn resolve(base: Option<&VirtualPath>, relative: &str) -> Result<Self, IoError> {
        if relative.starts_with('/') || relative.contains('\\') {
            return Err(IoError::new(IoErrorKind::InvalidPath)
                .with_path(relative)
                .with_detail("reference must be relative and use `/` separators"));
        }
        let mut segments: Vec<&str> = base.map_or_else(Vec::new, |b| b.0.split('/').collect());
        for segment in relative.split('/') {
            match segment {
                "" | "." => {}
                ".." => {
                    if segments.pop().is_none() {
                        return Err(IoError::new(IoErrorKind::InvalidPath)
                            .with_path(relative)
                            .with_detail("reference leaves the source root"));
                    }
                }
                other => segments.push(other),
            }
        }
        let joined = segments.join("/");
        validate(&joined).map_err(|error| error.with_path(relative))?;
        Ok(Self(joined))
    }

    /// The path text (`/`-separated).
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The path's segments.
    pub fn segments(&self) -> impl Iterator<Item = &str> {
        self.0.split('/')
    }

    /// The last segment.
    pub fn file_name(&self) -> &str {
        self.0.rsplit('/').next().unwrap_or(&self.0)
    }

    /// The extension of the last segment, without the dot, if any.
    pub fn extension(&self) -> Option<&str> {
        let name = self.file_name();
        let dot = name.rfind('.')?;
        if dot == 0 {
            return None;
        }
        name.get(dot + 1..).filter(|ext| !ext.is_empty())
    }

    /// The directory holding this path (`None` when it is at the root).
    pub fn parent(&self) -> Option<VirtualPath> {
        let slash = self.0.rfind('/')?;
        self.0.get(..slash).map(|parent| Self(parent.to_owned()))
    }

    /// This path with `suffix` appended to its last segment (for example a
    /// `.meta` sidecar next to a source file).
    #[track_caller]
    pub fn with_appended(&self, suffix: &str) -> Result<VirtualPath, IoError> {
        let mut text = self.0.clone();
        text.push_str(suffix);
        Self::new(&text)
    }
}

impl fmt::Display for VirtualPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[track_caller]
fn validate(path: &str) -> Result<(), IoError> {
    let invalid = |detail: &str| {
        Err(IoError::new(IoErrorKind::InvalidPath)
            .with_path(path)
            .with_detail(detail))
    };
    if path.is_empty() {
        return invalid("path is empty");
    }
    if path.len() > MAX_VIRTUAL_PATH_BYTES {
        return invalid("path is longer than 1024 bytes");
    }
    if path.starts_with('/') {
        return invalid("path is absolute");
    }
    if path
        .chars()
        .any(|c| c == '\\' || c == ':' || c.is_control())
    {
        return invalid("path contains a backslash, `:` or a control character");
    }
    for segment in path.split('/') {
        match segment {
            "" => return invalid("path contains an empty segment"),
            "." | ".." => return invalid("path contains a `.` or `..` segment"),
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_relative_paths_and_exposes_parts() {
        let path = VirtualPath::new("models/crate/crate.glb").unwrap();
        assert_eq!(path.as_str(), "models/crate/crate.glb");
        assert_eq!(path.file_name(), "crate.glb");
        assert_eq!(path.extension(), Some("glb"));
        assert_eq!(path.parent().unwrap().as_str(), "models/crate");
        assert_eq!(
            path.segments().collect::<Vec<_>>(),
            ["models", "crate", "crate.glb"]
        );
        assert_eq!(
            path.with_appended(".meta").unwrap().as_str(),
            "models/crate/crate.glb.meta"
        );
        assert_eq!(VirtualPath::new("a").unwrap().parent(), None);
        assert_eq!(VirtualPath::new(".hidden").unwrap().extension(), None);
        assert_eq!(VirtualPath::new("noext").unwrap().extension(), None);
    }

    #[test]
    fn rejects_traversal_absolute_and_malformed_paths() {
        for bad in [
            "",
            "/etc/passwd",
            "../secret",
            "a/../../b",
            "a/./b",
            "a//b",
            "a/",
            "C:/windows",
            "a\\b",
            "a\0b",
            "a\nb",
        ] {
            let error = VirtualPath::new(bad).unwrap_err();
            assert_eq!(error.kind(), IoErrorKind::InvalidPath, "{bad:?}");
        }
        let long = "a".repeat(MAX_VIRTUAL_PATH_BYTES + 1);
        assert_eq!(
            VirtualPath::new(&long).unwrap_err().kind(),
            IoErrorKind::InvalidPath
        );
    }

    #[test]
    fn resolve_applies_dot_segments_without_leaving_the_root() {
        let base = VirtualPath::new("models/crate").unwrap();
        assert_eq!(
            VirtualPath::resolve(Some(&base), "textures/albedo.png")
                .unwrap()
                .as_str(),
            "models/crate/textures/albedo.png"
        );
        assert_eq!(
            VirtualPath::resolve(Some(&base), "../shared/./wood.png")
                .unwrap()
                .as_str(),
            "models/shared/wood.png"
        );
        assert_eq!(
            VirtualPath::resolve(None, "wood.png").unwrap().as_str(),
            "wood.png"
        );
        for bad in ["../../../x.png", "/abs.png", "a\\b.png", "../../.."] {
            let error = VirtualPath::resolve(Some(&base), bad).unwrap_err();
            assert_eq!(error.kind(), IoErrorKind::InvalidPath, "{bad:?}");
        }
        for bad in ["..", ".", ""] {
            let error = VirtualPath::resolve(None, bad).unwrap_err();
            assert_eq!(error.kind(), IoErrorKind::InvalidPath, "{bad:?}");
        }
    }
}
