//! Byte sources: a directory on disk and an in-memory map for tests.

use std::collections::BTreeMap;
use std::fs;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};

use crate::error::{IoError, IoErrorKind};
use crate::path::VirtualPath;

/// Most files [`ByteSource::list`] returns before failing (`IO-0003`).
pub const MAX_LISTED_FILES: usize = 100_000;

/// Deepest directory nesting [`DirectorySource::list`] descends into.
pub const MAX_LIST_DEPTH: usize = 32;

/// Read-only access to files named by [`VirtualPath`]s under one root.
///
/// Implementations bound every read by the caller's byte limit before
/// allocating, so untrusted sizes never cause unbounded allocation
/// (`SPN-INV-034`). They are `Send + Sync` so loads can later run on
/// background jobs (ADR-0012).
pub trait ByteSource: Send + Sync {
    /// Short label naming this source in diagnostics (for example its root).
    fn label(&self) -> &str;

    /// Reads the whole file at `path`.
    ///
    /// Errors: `IO-0002` if it does not exist, `IO-0003` if it is larger than
    /// `max_bytes`, `IO-0004` on an operating-system failure and `IO-0005` if
    /// it resolves outside the root.
    fn read(&self, path: &VirtualPath, max_bytes: usize) -> Result<Vec<u8>, IoError>;

    /// Whether a file exists at `path`.
    fn exists(&self, path: &VirtualPath) -> Result<bool, IoError>;

    /// Every file in the source, sorted by path. Names that are not valid
    /// virtual paths (or not UTF-8) are skipped.
    fn list(&self) -> Result<Vec<VirtualPath>, IoError>;
}

/// Files under a directory on disk.
#[derive(Debug, Clone)]
pub struct DirectorySource {
    root: PathBuf,
    label: String,
}

impl DirectorySource {
    /// Opens `root`, which must be an existing directory (`IO-0002` otherwise).
    #[track_caller]
    pub fn new(root: impl AsRef<Path>) -> Result<Self, IoError> {
        let given = root.as_ref();
        let label = given.display().to_string();
        let root = fs::canonicalize(given).map_err(|error| os_error(&label, &error))?;
        if !root.is_dir() {
            return Err(IoError::new(IoErrorKind::NotFound)
                .with_path(label)
                .with_detail("source root is not a directory"));
        }
        Ok(Self { root, label })
    }

    /// The canonical root directory.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The on-disk location of `path` (not checked for existence).
    pub fn disk_path(&self, path: &VirtualPath) -> PathBuf {
        let mut full = self.root.clone();
        for segment in path.segments() {
            full.push(segment);
        }
        full
    }

    /// Resolves `path` to a canonical on-disk file inside the root.
    #[track_caller]
    fn resolve_file(&self, path: &VirtualPath) -> Result<PathBuf, IoError> {
        let canonical = fs::canonicalize(self.disk_path(path))
            .map_err(|error| os_error(path.as_str(), &error))?;
        if !canonical.starts_with(&self.root) {
            return Err(IoError::new(IoErrorKind::OutsideRoot)
                .with_path(path.as_str())
                .with_detail(format!("source root is `{}`", self.label)));
        }
        if !canonical.is_file() {
            return Err(IoError::new(IoErrorKind::NotFound)
                .with_path(path.as_str())
                .with_detail("not a regular file"));
        }
        Ok(canonical)
    }
}

impl ByteSource for DirectorySource {
    fn label(&self) -> &str {
        &self.label
    }

    fn read(&self, path: &VirtualPath, max_bytes: usize) -> Result<Vec<u8>, IoError> {
        let file_path = self.resolve_file(path)?;
        let file = fs::File::open(&file_path).map_err(|error| os_error(path.as_str(), &error))?;
        let len = file
            .metadata()
            .map_err(|error| os_error(path.as_str(), &error))?
            .len();
        let limit = u64::try_from(max_bytes).unwrap_or(u64::MAX);
        if len > limit {
            return Err(too_large(path, len, max_bytes));
        }
        // `len <= max_bytes`, so the capacity is bounded by the caller's limit.
        let mut bytes = Vec::with_capacity(usize::try_from(len).unwrap_or(max_bytes));
        // Read one byte past the limit to detect a file that grew after `metadata`.
        file.take(limit.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|error| os_error(path.as_str(), &error))?;
        if bytes.len() > max_bytes {
            return Err(too_large(path, bytes.len() as u64, max_bytes));
        }
        Ok(bytes)
    }

    fn exists(&self, path: &VirtualPath) -> Result<bool, IoError> {
        match self.resolve_file(path) {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == IoErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }

    fn list(&self) -> Result<Vec<VirtualPath>, IoError> {
        let mut out = Vec::new();
        list_dir(&self.root, None, 0, &mut out)?;
        out.sort();
        Ok(out)
    }
}

fn list_dir(
    dir: &Path,
    prefix: Option<&str>,
    depth: usize,
    out: &mut Vec<VirtualPath>,
) -> Result<(), IoError> {
    let label = dir.display().to_string();
    if depth > MAX_LIST_DEPTH {
        return Err(IoError::new(IoErrorKind::TooLarge)
            .with_path(label)
            .with_detail(format!("directory nesting exceeds {MAX_LIST_DEPTH} levels")));
    }
    let entries = fs::read_dir(dir).map_err(|error| os_error(&label, &error))?;
    for entry in entries {
        let entry = entry.map_err(|error| os_error(&label, &error))?;
        let Some(name) = entry.file_name().to_str().map(ToOwned::to_owned) else {
            continue;
        };
        let text = match prefix {
            Some(prefix) => format!("{prefix}/{name}"),
            None => name,
        };
        let Ok(path) = VirtualPath::new(&text) else {
            continue;
        };
        // `file_type` does not follow symbolic links, so links are never
        // descended into or listed (they could point outside the root).
        let file_type = entry
            .file_type()
            .map_err(|error| os_error(path.as_str(), &error))?;
        if file_type.is_dir() {
            list_dir(&entry.path(), Some(path.as_str()), depth + 1, out)?;
        } else if file_type.is_file() {
            if out.len() >= MAX_LISTED_FILES {
                return Err(IoError::new(IoErrorKind::TooLarge)
                    .with_path(label)
                    .with_detail(format!("source holds more than {MAX_LISTED_FILES} files")));
            }
            out.push(path);
        }
    }
    Ok(())
}

/// Files held in memory, for tests and generated data.
#[derive(Debug, Clone, Default)]
pub struct MemorySource {
    files: BTreeMap<VirtualPath, Vec<u8>>,
    label: String,
}

impl MemorySource {
    /// An empty source named `label`.
    pub fn new(label: impl Into<String>) -> Self {
        Self {
            files: BTreeMap::new(),
            label: label.into(),
        }
    }

    /// Adds or replaces the file at `path`.
    pub fn insert(&mut self, path: VirtualPath, bytes: Vec<u8>) {
        self.files.insert(path, bytes);
    }

    /// Removes the file at `path`, returning its bytes.
    pub fn remove(&mut self, path: &VirtualPath) -> Option<Vec<u8>> {
        self.files.remove(path)
    }
}

impl ByteSource for MemorySource {
    fn label(&self) -> &str {
        &self.label
    }

    fn read(&self, path: &VirtualPath, max_bytes: usize) -> Result<Vec<u8>, IoError> {
        let bytes = self.files.get(path).ok_or_else(|| {
            IoError::new(IoErrorKind::NotFound)
                .with_path(path.as_str())
                .with_detail(format!("no such file in memory source `{}`", self.label))
        })?;
        if bytes.len() > max_bytes {
            return Err(too_large(path, bytes.len() as u64, max_bytes));
        }
        Ok(bytes.clone())
    }

    fn exists(&self, path: &VirtualPath) -> Result<bool, IoError> {
        Ok(self.files.contains_key(path))
    }

    fn list(&self) -> Result<Vec<VirtualPath>, IoError> {
        if self.files.len() > MAX_LISTED_FILES {
            return Err(IoError::new(IoErrorKind::TooLarge)
                .with_path(self.label.as_str())
                .with_detail(format!("source holds more than {MAX_LISTED_FILES} files")));
        }
        Ok(self.files.keys().cloned().collect())
    }
}

#[track_caller]
fn too_large(path: &VirtualPath, len: u64, max_bytes: usize) -> IoError {
    IoError::new(IoErrorKind::TooLarge)
        .with_path(path.as_str())
        .with_detail(format!(
            "{len} bytes exceeds the limit of {max_bytes} bytes"
        ))
}

#[track_caller]
fn os_error(path: &str, error: &std::io::Error) -> IoError {
    let kind = if error.kind() == ErrorKind::NotFound {
        IoErrorKind::NotFound
    } else {
        IoErrorKind::ReadFailed
    };
    IoError::new(kind).with_path(path).with_cause(error)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "spawn-io-{name}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn vp(path: &str) -> VirtualPath {
        VirtualPath::new(path).unwrap()
    }

    #[test]
    fn directory_source_reads_lists_and_bounds_files() {
        let temp = TempDir::new("read");
        fs::create_dir_all(temp.0.join("models/crate")).unwrap();
        fs::write(temp.0.join("models/crate/crate.gltf"), b"{}").unwrap();
        fs::write(temp.0.join("readme.txt"), b"hello world").unwrap();
        // A backslash is a separator on Windows; elsewhere it is a legal name
        // character that `list` must skip.
        #[cfg(unix)]
        fs::write(temp.0.join("bad name\\.txt"), b"x").unwrap();

        let source = DirectorySource::new(&temp.0).unwrap();
        assert_eq!(source.read(&vp("readme.txt"), 64).unwrap(), b"hello world");
        assert_eq!(
            source.read(&vp("models/crate/crate.gltf"), 2).unwrap(),
            b"{}"
        );
        assert!(source.exists(&vp("readme.txt")).unwrap());
        assert!(!source.exists(&vp("missing.txt")).unwrap());
        assert!(!source.exists(&vp("models")).unwrap());

        let too_large = source.read(&vp("readme.txt"), 4).unwrap_err();
        assert_eq!(too_large.kind(), IoErrorKind::TooLarge);
        assert_eq!(too_large.path(), Some("readme.txt"));
        let missing = source.read(&vp("missing.txt"), 4).unwrap_err();
        assert_eq!(missing.kind(), IoErrorKind::NotFound);
        let directory = source.read(&vp("models"), 4).unwrap_err();
        assert_eq!(directory.kind(), IoErrorKind::NotFound);

        let listed: Vec<String> = source
            .list()
            .unwrap()
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(listed, ["models/crate/crate.gltf", "readme.txt"]);
    }

    #[cfg(unix)]
    #[test]
    fn directory_source_rejects_symlinks_leaving_the_root() {
        let outside = TempDir::new("outside");
        fs::write(outside.0.join("secret.txt"), b"secret").unwrap();
        let temp = TempDir::new("links");
        std::os::unix::fs::symlink(outside.0.join("secret.txt"), temp.0.join("link.txt")).unwrap();
        std::os::unix::fs::symlink(&outside.0, temp.0.join("linkdir")).unwrap();

        let source = DirectorySource::new(&temp.0).unwrap();
        let error = source.read(&vp("link.txt"), 64).unwrap_err();
        assert_eq!(error.kind(), IoErrorKind::OutsideRoot);
        let error = source.read(&vp("linkdir/secret.txt"), 64).unwrap_err();
        assert_eq!(error.kind(), IoErrorKind::OutsideRoot);
        assert!(source.list().unwrap().is_empty());
    }

    #[test]
    fn directory_source_requires_an_existing_directory() {
        let temp = TempDir::new("root");
        let error = DirectorySource::new(temp.0.join("missing")).unwrap_err();
        assert_eq!(error.kind(), IoErrorKind::NotFound);
        fs::write(temp.0.join("file"), b"x").unwrap();
        let error = DirectorySource::new(temp.0.join("file")).unwrap_err();
        assert_eq!(error.kind(), IoErrorKind::NotFound);
    }

    #[test]
    fn memory_source_matches_directory_semantics() {
        let mut source = MemorySource::new("test");
        source.insert(vp("b.bin"), vec![1, 2, 3]);
        source.insert(vp("a/c.bin"), vec![4]);
        assert_eq!(source.read(&vp("b.bin"), 3).unwrap(), [1, 2, 3]);
        assert_eq!(
            source.read(&vp("b.bin"), 2).unwrap_err().kind(),
            IoErrorKind::TooLarge
        );
        assert_eq!(
            source.read(&vp("x.bin"), 2).unwrap_err().kind(),
            IoErrorKind::NotFound
        );
        assert_eq!(source.list().unwrap(), [vp("a/c.bin"), vp("b.bin")]);
        assert_eq!(source.remove(&vp("b.bin")), Some(vec![1, 2, 3]));
        assert!(!source.exists(&vp("b.bin")).unwrap());
        assert_eq!(source.label(), "test");
    }
}
