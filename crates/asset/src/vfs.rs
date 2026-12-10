//! Virtual filesystem with RAGE-style mount roots.
//!
//! RAGE addresses content through virtual roots such as `common:/`,
//! `platform:/`, `update:/`, `audio:/`, `assets:/` and `replay:/`. A retail
//! install is an overlay: the base game, title updates and DLC packs all expose
//! the same logical namespace, with later mounts shadowing earlier ones.
//!
//! This module implements that namespace over ordinary directories. It
//! normalizes separators, rejects traversal outside a mount, resolves
//! case-insensitively when the exact name is missing (matching a Windows
//! install), and lists the merged view of every mount for a prefix.

use std::fmt;
use std::io;
use std::path::{Component, Path, PathBuf};

#[derive(Debug)]
pub enum VfsError {
    /// The path is not `root:/relative` or escapes its mount.
    InvalidPath(String),
    /// No mount has the requested file or directory.
    NotFound(String),
    Io(io::Error),
}

impl fmt::Display for VfsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            VfsError::InvalidPath(p) => write!(f, "invalid virtual path: {p}"),
            VfsError::NotFound(p) => write!(f, "virtual path not found: {p}"),
            VfsError::Io(e) => write!(f, "virtual filesystem I/O error: {e}"),
        }
    }
}

impl std::error::Error for VfsError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            VfsError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for VfsError {
    fn from(value: io::Error) -> Self {
        VfsError::Io(value)
    }
}

#[derive(Debug, Clone)]
struct Mount {
    /// Lowercase root without separators, e.g. `common`.
    prefix: String,
    root: PathBuf,
}

/// Ordered overlay of directory mounts.
#[derive(Debug, Clone, Default)]
pub struct VirtualFileSystem {
    mounts: Vec<Mount>,
}

impl VirtualFileSystem {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a mount. Later mounts shadow earlier ones for the same prefix and
    /// path, which models `update:/` overriding the base game.
    pub fn mount(&mut self, prefix: &str, root: impl Into<PathBuf>) -> &mut Self {
        let prefix = normalize_prefix(prefix);
        self.mounts.push(Mount {
            prefix,
            root: root.into(),
        });
        self
    }

    pub fn mount_count(&self) -> usize {
        self.mounts.len()
    }

    pub fn mounts(&self) -> impl Iterator<Item = (&str, &Path)> {
        self.mounts
            .iter()
            .map(|m| (m.prefix.as_str(), m.root.as_path()))
    }

    /// Parses `root:/a/b` (or `root:a\b`) into a lowercase root and a safe
    /// relative path. `..` may never climb above the mount.
    pub fn split(&self, path: &str) -> Result<(String, PathBuf), VfsError> {
        let unified = path.replace('\\', "/");
        let (root, rest) = match unified.split_once(':') {
            Some((root, rest)) => (root, rest),
            None => {
                return Err(VfsError::InvalidPath(path.to_string()));
            }
        };
        if root.is_empty() {
            return Err(VfsError::InvalidPath(path.to_string()));
        }
        let root = root.trim_matches('/').to_ascii_lowercase();
        if root.is_empty() {
            return Err(VfsError::InvalidPath(path.to_string()));
        }

        let mut relative = PathBuf::new();
        for component in rest.trim_start_matches('/').split('/') {
            match component {
                "" | "." => continue,
                ".." => {
                    if !relative.pop() {
                        return Err(VfsError::InvalidPath(path.to_string()));
                    }
                }
                other => {
                    if !is_plain_component(other) {
                        return Err(VfsError::InvalidPath(path.to_string()));
                    }
                    relative.push(other);
                }
            }
        }
        Ok((root, relative))
    }

    /// Resolves a virtual path to the first existing file or directory,
    /// searching the newest mount first.
    pub fn resolve(&self, path: &str) -> Option<PathBuf> {
        let (root, relative) = self.split(path).ok()?;
        for mount in self.mounts.iter().rev() {
            if mount.prefix != root {
                continue;
            }
            let candidate = mount.root.join(&relative);
            if candidate.exists() {
                return Some(candidate);
            }
            if let Some(found) = case_insensitive(&mount.root, &relative) {
                return Some(found);
            }
        }
        None
    }

    pub fn exists(&self, path: &str) -> bool {
        self.resolve(path).is_some()
    }

    pub fn read(&self, path: &str) -> Result<Vec<u8>, VfsError> {
        match self.resolve(path) {
            Some(p) => Ok(std::fs::read(p)?),
            None => Err(VfsError::NotFound(path.to_string())),
        }
    }

    pub fn read_text(&self, path: &str) -> Result<String, VfsError> {
        match self.resolve(path) {
            Some(p) => Ok(std::fs::read_to_string(p)?),
            None => Err(VfsError::NotFound(path.to_string())),
        }
    }

    /// Merged directory listing across every mount of the same prefix.
    /// Directories carry a trailing `/`, entries are deduplicated and sorted.
    pub fn list(&self, path: &str) -> Result<Vec<String>, VfsError> {
        let (root, relative) = self.split(path)?;
        let mut entries = Vec::new();
        let mut found_dir = false;
        for mount in self.mounts.iter().rev() {
            if mount.prefix != root {
                continue;
            }
            let dir = match case_insensitive(&mount.root, &relative) {
                Some(p) => p,
                None => continue,
            };
            if !dir.is_dir() {
                continue;
            }
            found_dir = true;
            for entry in std::fs::read_dir(&dir)? {
                let entry = entry?;
                let mut name = entry.file_name().to_string_lossy().into_owned();
                if entry.file_type()?.is_dir() {
                    name.push('/');
                }
                entries.push(name);
            }
        }
        if !found_dir {
            return Err(VfsError::NotFound(path.to_string()));
        }
        entries.sort_by_key(|e| e.to_lowercase());
        entries.dedup_by(|a, b| names_eq(a, b));
        Ok(entries)
    }
}

fn normalize_prefix(prefix: &str) -> String {
    prefix
        .trim()
        .trim_matches(|c| c == ':' || c == '/')
        .to_ascii_lowercase()
}

/// True when `component` is a plain relative name.
///
/// Windows path parsing treats `C:` (any single letter + colon) as a drive
/// prefix and `\`/`/`-rooted names as absolute; `PathBuf::push` would then
/// replace the mount-relative path and escape the mount root. The letter+colon
/// test is explicit so it also runs on non-Windows hosts.
fn is_plain_component(component: &str) -> bool {
    let bytes = component.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return false;
    }
    Path::new(component)
        .components()
        .all(|c| matches!(c, Component::Normal(_)))
}

/// Case-insensitive name comparison matching a Windows install.
///
/// ASCII is the fast path; anything else falls back to Unicode lowercase so
/// `CAFÉ.dds` finds `café.dds` instead of silently missing it.
fn names_eq(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b) || a.to_lowercase() == b.to_lowercase()
}

/// Walks `relative` under `root` one component at a time, preferring an exact
/// match and falling back to a case-insensitive one.
fn case_insensitive(root: &Path, relative: &Path) -> Option<PathBuf> {
    let mut current = root.to_path_buf();
    for component in relative.components() {
        let name = component.as_os_str().to_string_lossy();
        let exact = current.join(name.as_ref());
        if exact.exists() {
            current = exact;
            continue;
        }
        let mut matched = None;
        for entry in std::fs::read_dir(&current).ok()? {
            let entry = entry.ok()?;
            if names_eq(&entry.file_name().to_string_lossy(), &name) {
                matched = Some(entry.path());
                break;
            }
        }
        current = matched?;
    }
    current.exists().then_some(current)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let path = std::env::temp_dir().join(format!(
                "ferge-vfs-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn write(path: &Path, text: &str) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn resolves_and_reads_a_mounted_file() {
        let dir = TempDir::new();
        write(&dir.path().join("data/version.txt"), "v1");
        let mut vfs = VirtualFileSystem::new();
        vfs.mount("common", dir.path());
        assert_eq!(vfs.read_text("common:/data/version.txt").unwrap(), "v1");
        assert!(vfs.exists("common:\\data\\version.txt"));
    }

    #[test]
    fn later_mounts_shadow_earlier_ones() {
        let base = TempDir::new();
        let update = TempDir::new();
        write(&base.path().join("data/x.txt"), "base");
        write(&update.path().join("data/x.txt"), "update");
        let mut vfs = VirtualFileSystem::new();
        vfs.mount("common", base.path());
        vfs.mount("common", update.path());
        assert_eq!(vfs.read_text("common:/data/x.txt").unwrap(), "update");
    }

    #[test]
    fn falls_back_to_a_case_insensitive_match() {
        let dir = TempDir::new();
        write(&dir.path().join("data/Handling.dat"), "handling");
        let mut vfs = VirtualFileSystem::new();
        vfs.mount("common", dir.path());
        assert_eq!(vfs.read_text("common:/data/handling.dat").unwrap(), "handling");
    }

    #[test]
    fn rejects_traversal_above_the_mount() {
        let dir = TempDir::new();
        let mut vfs = VirtualFileSystem::new();
        vfs.mount("common", dir.path());
        assert!(matches!(
            vfs.split("common:/../../secret"),
            Err(VfsError::InvalidPath(_))
        ));
        // A traversal that stays inside is normalised away.
        assert_eq!(
            vfs.split("common:/a/../b").unwrap().1,
            PathBuf::from("b")
        );
    }

    #[test]
    fn missing_paths_report_not_found() {
        let dir = TempDir::new();
        let mut vfs = VirtualFileSystem::new();
        vfs.mount("common", dir.path());
        assert!(matches!(
            vfs.read("common:/nope.txt"),
            Err(VfsError::NotFound(_))
        ));
        assert!(!vfs.exists("platform:/anything"));
    }

    #[test]
    fn lists_the_merged_directory_view() {
        let base = TempDir::new();
        let dlc = TempDir::new();
        write(&base.path().join("data/a.txt"), "a");
        write(&base.path().join("data/b.txt"), "b");
        write(&dlc.path().join("data/b.txt"), "b2");
        write(&dlc.path().join("data/c.txt"), "c");
        let mut vfs = VirtualFileSystem::new();
        vfs.mount("common", base.path());
        vfs.mount("common", dlc.path());
        let listing = vfs.list("common:/data").unwrap();
        assert_eq!(listing, vec!["a.txt", "b.txt", "c.txt"]);
    }

    #[test]
    fn prefixes_are_case_insensitive_and_normalized() {
        let dir = TempDir::new();
        write(&dir.path().join("f.txt"), "x");
        let mut vfs = VirtualFileSystem::new();
        vfs.mount("Common:/", dir.path());
        assert!(vfs.exists("COMMON:/f.txt"));
        assert_eq!(vfs.mounts().next().unwrap().0, "common");
    }

    #[test]
    fn rejects_drive_and_root_prefixed_components() {
        let dir = TempDir::new();
        write(&dir.path().join("data/ok.txt"), "ok");
        let mut vfs = VirtualFileSystem::new();
        vfs.mount("common", dir.path());

        // `PathBuf::push` replaces the whole path when it sees a Windows
        // prefix, so `C:` anywhere in the relative part used to escape the
        // mount root (e.g. onto C:\Windows).
        for hostile in [
            "common:/data/C:/Windows",
            r"common:\data\C:boom",
            "common:/data/C:stream.txt",
            "common:/d:/x",
        ] {
            assert!(
                matches!(vfs.split(hostile), Err(VfsError::InvalidPath(_))),
                "{hostile} must be rejected"
            );
            assert!(vfs.resolve(hostile).is_none(), "{hostile} must not resolve");
        }
        // The mount itself is still usable.
        assert!(vfs.exists("common:/data/ok.txt"));
    }

    #[test]
    fn rejects_a_root_that_normalizes_to_empty() {
        let vfs = VirtualFileSystem::new();
        assert!(matches!(vfs.split("/:/x"), Err(VfsError::InvalidPath(_))));
    }

    #[test]
    fn name_comparison_is_unicode_case_insensitive() {
        assert!(names_eq("Handling.dat", "HANDLING.DAT"));
        assert!(names_eq("CAFÉ.dds", "café.dds"));
        assert!(!names_eq("a.txt", "b.txt"));
    }

    #[test]
    fn merged_listing_deduplicates_names_that_differ_only_by_unicode_case() {
        let base = TempDir::new();
        let update = TempDir::new();
        write(&base.path().join("Café.txt"), "base");
        write(&update.path().join("CAFÉ.txt"), "update");
        let mut vfs = VirtualFileSystem::new();
        vfs.mount("common", base.path());
        vfs.mount("common", update.path());
        let listing = vfs.list("common:/").unwrap();
        assert_eq!(listing.len(), 1, "{listing:?}");
    }
}
