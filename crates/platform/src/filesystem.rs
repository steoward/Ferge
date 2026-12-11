use std::fs::{File, OpenOptions};
use std::hash::{BuildHasher, Hash, Hasher};
use std::io::{self, Read, Write, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FileMode {
    Read,
    Write,
    Append,
    ReadWrite,
    ReadAppend,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SeekOrigin {
    Start,
    Current,
    End,
}

pub struct FileHandle {
    file: File,
    path: PathBuf,
}

impl FileHandle {
    pub fn open(path: impl AsRef<Path>, mode: FileMode) -> io::Result<Self> {
        let file = match mode {
            FileMode::Read => File::open(&path)?,
            FileMode::Write => File::create(&path)?,
            FileMode::Append => OpenOptions::new().append(true).create(true).open(&path)?,
            FileMode::ReadWrite => OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&path)?,
            FileMode::ReadAppend => OpenOptions::new().read(true).append(true).create(true).open(&path)?,
        };
        Ok(Self {
            file,
            path: path.as_ref().to_path_buf(),
        })
    }

    pub fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.file.read(buf)
    }

    pub fn read_to_end(&mut self) -> io::Result<Vec<u8>> {
        let mut buf = Vec::new();
        self.file.read_to_end(&mut buf)?;
        Ok(buf)
    }

    pub fn read_to_string(&mut self) -> io::Result<String> {
        let mut s = String::new();
        self.file.read_to_string(&mut s)?;
        Ok(s)
    }

    pub fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.file.write(buf)
    }

    pub fn write_all(&mut self, buf: &[u8]) -> io::Result<()> {
        self.file.write_all(buf)
    }

    pub fn seek(&mut self, pos: SeekOrigin, offset: i64) -> io::Result<u64> {
        let seek_from = match pos {
            SeekOrigin::Start => {
                // `offset as u64` would wrap a negative offset into a huge
                // forward seek (and a following write into a sparse file).
                if offset < 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "cannot seek before the start of the file",
                    ));
                }
                SeekFrom::Start(offset as u64)
            }
            SeekOrigin::Current => SeekFrom::Current(offset),
            SeekOrigin::End => SeekFrom::End(offset),
        };
        self.file.seek(seek_from)
    }

    pub fn position(&mut self) -> io::Result<u64> {
        self.file.stream_position()
    }

    pub fn size(&self) -> io::Result<u64> {
        Ok(self.file.metadata()?.len())
    }

    pub fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }

    pub fn close(self) -> io::Result<()> {
        drop(self.file);
        Ok(())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

pub struct FileSystem;

impl FileSystem {
    pub fn exists(path: impl AsRef<Path>) -> bool {
        path.as_ref().exists()
    }

    pub fn is_file(path: impl AsRef<Path>) -> bool {
        path.as_ref().is_file()
    }

    pub fn is_dir(path: impl AsRef<Path>) -> bool {
        path.as_ref().is_dir()
    }

    pub fn file_size(path: impl AsRef<Path>) -> io::Result<u64> {
        Ok(std::fs::metadata(path)?.len())
    }

    pub fn create_dir(path: impl AsRef<Path>) -> io::Result<()> {
        std::fs::create_dir(path)
    }

    pub fn create_dir_all(path: impl AsRef<Path>) -> io::Result<()> {
        std::fs::create_dir_all(path)
    }

    pub fn remove_file(path: impl AsRef<Path>) -> io::Result<()> {
        std::fs::remove_file(path)
    }

    pub fn remove_dir(path: impl AsRef<Path>) -> io::Result<()> {
        std::fs::remove_dir(path)
    }

    pub fn remove_dir_all(path: impl AsRef<Path>) -> io::Result<()> {
        std::fs::remove_dir_all(path)
    }

    pub fn read_to_string(path: impl AsRef<Path>) -> io::Result<String> {
        std::fs::read_to_string(path)
    }

    pub fn read_to_bytes(path: impl AsRef<Path>) -> io::Result<Vec<u8>> {
        std::fs::read(path)
    }

    pub fn write_string(path: impl AsRef<Path>, contents: impl AsRef<str>) -> io::Result<()> {
        std::fs::write(path, contents.as_ref())
    }

    pub fn write_bytes(path: impl AsRef<Path>, contents: &[u8]) -> io::Result<()> {
        std::fs::write(path, contents)
    }

    pub fn list_dir(path: impl AsRef<Path>) -> io::Result<Vec<PathBuf>> {
        let mut entries = Vec::new();
        for entry in std::fs::read_dir(path)? {
            let entry = entry?;
            entries.push(entry.path());
        }
        Ok(entries)
    }

    pub fn copy(from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<u64> {
        std::fs::copy(from, to)
    }

    pub fn rename(from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<()> {
        std::fs::rename(from, to)
    }

    /// Writes `contents` through a sibling temporary file and renames it into
    /// place, so a process crash can never leave a half-written file at
    /// `path` (readers see either the old or the new contents, never a mix).
    ///
    /// This is process-interruption safety rather than a power-loss guarantee:
    /// the contents are flushed before the rename, and the parent directory is
    /// synced afterwards on a best-effort basis (fsync on Unix, FlushFileBuffers
    /// on a directory handle on Windows; failures are ignored). The rename
    /// *replaces* `path`: hard links to the old file are broken, a symbolic
    /// link at `path` is replaced rather than followed, open handles keep
    /// reading the old file (a Windows target held open without delete sharing
    /// makes the rename fail instead), and the old file's permissions/ACLs are
    /// not carried over. On Windows a read-only target makes the rename fail;
    /// on Unix it would be replaced. Concurrent readers see the old or the new
    /// contents, never a mix, but on Windows they can transiently fail to open
    /// the path while it is being replaced, so retry those errors. A process
    /// crash between temp creation and rename can orphan a dot-prefixed
    /// `.ferge-tmp-*` file; nothing sweeps those automatically.
    ///
    /// The temporary file lives in the same directory as `path` (one volume),
    /// with a fixed-length unpredictable name created exclusively: it cannot
    /// collide with pre-existing files or exceed the name limit because of a
    /// long target name. The parent directory must already exist.
    pub fn write_bytes_atomic(path: impl AsRef<Path>, contents: &[u8]) -> io::Result<()> {
        let path = path.as_ref();
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));

        // `create_new` never truncates an existing file (or follows a
        // symlink); retry on the astronomically unlikely name collision.
        let (tmp, mut file) = {
            let mut attempt = 0;
            loop {
                let candidate = atomic_temp_path(parent);
                match OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&candidate)
                {
                    Ok(file) => break (candidate, file),
                    Err(err) if err.kind() == io::ErrorKind::AlreadyExists && attempt < 16 => {
                        attempt += 1;
                    }
                    Err(err) => return Err(err),
                }
            }
        };

        let written = file
            .write_all(contents)
            .and_then(|()| file.sync_all());
        drop(file);
        let result = written.and_then(|()| {
            std::fs::rename(&tmp, path)?;
            let _ = sync_directory(parent);
            Ok(())
        });
        if result.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        result
    }

    /// [`Self::write_bytes_atomic`] for text.
    pub fn write_string_atomic(
        path: impl AsRef<Path>,
        contents: impl AsRef<str>,
    ) -> io::Result<()> {
        Self::write_bytes_atomic(path, contents.as_ref().as_bytes())
    }
}

/// A fixed-length, unguessable sibling name for the atomic write.
///
/// `RandomState` is seeded from OS entropy, so the nonce cannot be predicted
/// by another process; the process id and counter keep names unique within
/// this one. The name never includes the target's name, so a 255-character
/// target does not push the temporary past the filesystem limit.
fn atomic_temp_path(dir: &Path) -> PathBuf {
    static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);
    let id = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    id.hash(&mut hasher);
    std::process::id().hash(&mut hasher);
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0)
        .hash(&mut hasher);
    dir.join(format!(
        ".ferge-tmp-{:x}-{:016x}",
        std::process::id(),
        hasher.finish()
    ))
}

/// Makes the rename durable on filesystems that need the directory entry
/// flushed. The caller treats this as best effort and ignores errors.
#[cfg(unix)]
fn sync_directory(path: &Path) -> io::Result<()> {
    File::open(path)?.sync_all()
}

/// On Windows a directory cannot be opened by `File::open`: the handle needs
/// `FILE_FLAG_BACKUP_SEMANTICS`, and `FlushFileBuffers` (what `sync_all`
/// calls) needs write access. `OpenOptionsExt::custom_flags` exposes the flag,
/// so the directory entry can be flushed instead of trusting the journal.
#[cfg(windows)]
fn sync_directory(path: &Path) -> io::Result<()> {
    use std::os::windows::fs::OpenOptionsExt;

    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    OpenOptions::new()
        .write(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?
        .sync_all()
}

#[cfg(not(any(unix, windows)))]
fn sync_directory(_path: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(label: &str) -> PathBuf {
        static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "ow_platform_{label}_{}_{}",
            std::process::id(),
            TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn write_and_read_round_trip() {
        let dir = temp_dir("round_trip");
        let text_path = dir.join("hello.txt");
        FileSystem::write_string(&text_path, "hello world").unwrap();
        assert!(FileSystem::exists(&text_path));
        assert!(FileSystem::is_file(&text_path));
        assert_eq!(FileSystem::file_size(&text_path).unwrap(), 11);
        assert_eq!(FileSystem::read_to_string(&text_path).unwrap(), "hello world");

        let bytes_path = dir.join("bytes.bin");
        FileSystem::write_bytes(&bytes_path, &[0, 1, 2, 255]).unwrap();
        assert_eq!(FileSystem::read_to_bytes(&bytes_path).unwrap(), vec![0, 1, 2, 255]);

        FileSystem::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn atomic_write_creates_then_replaces_the_file() {
        let dir = temp_dir("atomic_replace");
        let path = dir.join("settings.ini");

        FileSystem::write_string_atomic(&path, "first").unwrap();
        assert_eq!(FileSystem::read_to_string(&path).unwrap(), "first");

        // Replacing an existing file must work on Windows too.
        FileSystem::write_string_atomic(&path, "second").unwrap();
        assert_eq!(FileSystem::read_to_string(&path).unwrap(), "second");

        // No temporary files are left behind. Temp names are dot-hidden and
        // have no extension, so match the prefix rather than ".tmp".
        let leftovers: Vec<PathBuf> = FileSystem::list_dir(&dir)
            .unwrap()
            .into_iter()
            .filter(|entry| {
                entry
                    .file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with(".ferge-tmp-"))
            })
            .collect();
        assert!(leftovers.is_empty(), "temporary files left: {leftovers:?}");

        FileSystem::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn atomic_write_cleans_up_when_the_rename_fails() {
        let dir = temp_dir("atomic_failure");
        let target = dir.join("occupied");
        FileSystem::create_dir(&target).unwrap();

        // Renaming a file over a directory fails; the temp file must go away.
        let result = FileSystem::write_bytes_atomic(&target, b"data");
        assert!(result.is_err());
        assert!(FileSystem::is_dir(&target));

        let entries = FileSystem::list_dir(&dir).unwrap();
        assert_eq!(entries, vec![target]);

        FileSystem::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn atomic_write_does_not_clobber_predictable_temp_files() {
        let dir = temp_dir("atomic_squat");
        let target = dir.join("victim.txt");

        // The old scheme used <file>.<pid>.<counter>.tmp, starting at 0.
        let planted_file = dir.join(format!("victim.txt.{}.0.tmp", std::process::id()));
        FileSystem::write_string(&planted_file, "sentinel").unwrap();
        let planted_dir = dir.join(format!("victim.txt.{}.1.tmp", std::process::id()));
        FileSystem::create_dir(&planted_dir).unwrap();

        FileSystem::write_string_atomic(&target, "payload").unwrap();

        assert_eq!(FileSystem::read_to_string(&target).unwrap(), "payload");
        assert_eq!(
            FileSystem::read_to_string(&planted_file).unwrap(),
            "sentinel",
            "a pre-existing file was consumed"
        );
        assert!(FileSystem::is_dir(&planted_dir));

        FileSystem::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn atomic_temp_names_are_fixed_length_and_unique() {
        let dir = temp_dir("atomic_names");
        let first = atomic_temp_path(&dir);
        let second = atomic_temp_path(&dir);
        assert_ne!(first, second);
        for candidate in [first, second] {
            let name = candidate.file_name().unwrap().to_string_lossy().into_owned();
            assert!(name.starts_with(".ferge-tmp-"), "{name}");
            assert!(name.len() <= 48, "temp name too long: {name}");
        }
        FileSystem::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn atomic_write_handles_long_file_names() {
        let dir = temp_dir("atomic_long");
        let path = dir.join(format!("{}.txt", "a".repeat(150)));
        FileSystem::write_string_atomic(&path, "long").unwrap();
        assert_eq!(FileSystem::read_to_string(&path).unwrap(), "long");
        FileSystem::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn atomic_write_requires_the_parent_directory() {
        let dir = temp_dir("atomic_missing_parent");
        let path = dir.join("missing").join("file.txt");
        assert!(FileSystem::write_bytes_atomic(&path, b"data").is_err());
        assert!(!FileSystem::exists(&path));
        FileSystem::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn atomic_write_flushes_an_owned_directory() {
        let dir = temp_dir("dir_sync");
        // Best effort in production, but an owned writable directory must be
        // flushable on every supported platform.
        sync_directory(&dir).unwrap();
        FileSystem::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn concurrent_atomic_writers_never_tear_and_leave_no_temps() {
        use std::sync::atomic::AtomicBool;
        use std::sync::Arc;

        let dir = temp_dir("atomic_concurrent");
        let path = dir.join("shared.bin");
        let payloads: Vec<Vec<u8>> = (0..4u8)
            .map(|index| vec![b'a' + index; 2048 + index as usize * 512])
            .collect();
        // Seed the file so the reader never races the first creation.
        FileSystem::write_bytes(&path, &payloads[0]).unwrap();

        let stop = Arc::new(AtomicBool::new(false));
        let writers: Vec<_> = payloads
            .clone()
            .into_iter()
            .map(|payload| {
                let path = path.clone();
                std::thread::spawn(move || {
                    for _ in 0..20 {
                        FileSystem::write_bytes_atomic(&path, &payload).unwrap();
                    }
                })
            })
            .collect();

        let reader = {
            let path = path.clone();
            let stop = Arc::clone(&stop);
            let payloads = payloads.clone();
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    match FileSystem::read_to_bytes(&path) {
                        Ok(bytes) => assert!(
                            payloads
                                .iter()
                                .any(|payload| payload.as_slice() == bytes.as_slice()),
                            "torn read of {} bytes",
                            bytes.len()
                        ),
                        // Windows can transiently refuse to open the target
                        // while it is being replaced. That is an availability
                        // race, not a torn read: retry instead of failing.
                        Err(err)
                            if matches!(
                                err.kind(),
                                io::ErrorKind::PermissionDenied | io::ErrorKind::NotFound
                            ) =>
                        {
                            std::thread::yield_now();
                        }
                        Err(err) => panic!("unexpected read error: {err}"),
                    }
                }
            })
        };

        // Collect writer panics instead of unwinding immediately, so the
        // reader is always stopped and joined.
        let mut writer_panic = None;
        for writer in writers {
            if let Err(payload) = writer.join() {
                writer_panic.get_or_insert(payload);
            }
        }
        stop.store(true, Ordering::Relaxed);
        reader.join().unwrap();

        let leftovers: Vec<PathBuf> = FileSystem::list_dir(&dir)
            .unwrap()
            .into_iter()
            .filter(|entry| {
                entry
                    .file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with(".ferge-tmp-"))
            })
            .collect();
        assert!(leftovers.is_empty(), "temporary files left: {leftovers:?}");
        assert!(payloads.contains(&FileSystem::read_to_bytes(&path).unwrap()));

        FileSystem::remove_dir_all(&dir).unwrap();
        if let Some(payload) = writer_panic {
            std::panic::resume_unwind(payload);
        }
    }

    #[test]
    fn seeking_before_the_start_is_rejected() {
        let dir = temp_dir("negative_seek");
        let path = dir.join("data.bin");
        FileSystem::write_string(&path, "abc").unwrap();

        let mut file = FileHandle::open(&path, FileMode::Read).unwrap();
        let error = file.seek(SeekOrigin::Start, -1).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(file.position().unwrap(), 0);

        // A non-negative start offset still works.
        assert_eq!(file.seek(SeekOrigin::Start, 1).unwrap(), 1);
        let mut buf = [0u8; 1];
        file.read(&mut buf).unwrap();
        assert_eq!(&buf, b"b");

        FileSystem::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn file_handle_seeks_reads_and_appends() {
        let dir = temp_dir("file_handle");
        let path = dir.join("data.bin");

        {
            let mut file = FileHandle::open(&path, FileMode::ReadWrite).unwrap();
            file.write_all(b"abcdef").unwrap();
            assert_eq!(file.position().unwrap(), 6);
            assert_eq!(file.size().unwrap(), 6);
            file.seek(SeekOrigin::Start, 2).unwrap();
            let mut buf = [0u8; 3];
            file.read(&mut buf).unwrap();
            assert_eq!(&buf, b"cde");
            file.seek(SeekOrigin::End, 0).unwrap();
            file.write_all(b"gh").unwrap();
            file.flush().unwrap();
            file.close().unwrap();
        }

        {
            let mut append = FileHandle::open(&path, FileMode::Append).unwrap();
            append.write_all(b"ij").unwrap();
        }

        assert_eq!(FileSystem::read_to_bytes(&path).unwrap(), b"abcdefghij");
        assert_eq!(
            FileHandle::open(&path, FileMode::Read).unwrap().path(),
            path.as_path()
        );
        FileSystem::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn directory_helpers_list_copy_rename_and_remove() {
        let dir = temp_dir("dir_helpers");
        let nested = dir.join("a").join("b");
        FileSystem::create_dir_all(&nested).unwrap();
        assert!(FileSystem::is_dir(&nested));

        let source = nested.join("source.txt");
        FileSystem::write_string(&source, "payload").unwrap();
        assert_eq!(FileSystem::list_dir(&nested).unwrap(), vec![source.clone()]);

        let copy = dir.join("copy.txt");
        assert_eq!(FileSystem::copy(&source, &copy).unwrap(), 7);
        let renamed = dir.join("renamed.txt");
        FileSystem::rename(&copy, &renamed).unwrap();
        assert!(!FileSystem::exists(&copy));
        assert_eq!(FileSystem::read_to_string(&renamed).unwrap(), "payload");

        FileSystem::remove_file(&renamed).unwrap();
        FileSystem::remove_file(&source).unwrap();
        FileSystem::remove_dir(&nested).unwrap();
        FileSystem::remove_dir_all(&dir).unwrap();
        assert!(!FileSystem::exists(&dir));
    }

    #[cfg(windows)]
    #[test]
    fn windows_paths_with_backslashes_spaces_and_unicode() {
        let dir = temp_dir("windows_paths");
        // A relative path whose components use the native separator.
        let relative = Path::new(r"sub folder\nested");
        let unicode_name = "üñïçødé 文件.txt";
        let full = dir.join(relative).join(unicode_name);

        FileSystem::create_dir_all(full.parent().unwrap()).unwrap();
        FileSystem::write_string_atomic(&full, "unicode payload").unwrap();

        assert!(FileSystem::exists(&full));
        assert!(full.to_string_lossy().contains("文件"));
        assert_eq!(FileSystem::read_to_string(&full).unwrap(), "unicode payload");

        let listing = FileSystem::list_dir(full.parent().unwrap()).unwrap();
        assert_eq!(listing, vec![full.clone()]);

        // `Path` joins keep the native separator on Windows.
        assert!(dir.join("a").join("b").to_string_lossy().contains('\\'));

        FileSystem::remove_dir_all(&dir).unwrap();
    }
}
