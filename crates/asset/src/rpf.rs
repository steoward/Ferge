//! Clean-Room RPFv7 Archive Format Reader & Streamer.
//!
//! Implements a safe, zero-warning parser and streaming pipeline for Rockstar Package Format (RPF7)
//! archives utilized in Grand Theft Auto V and related titles.
//!
//! Designed strictly under Clean-Room Reverse Engineering principles:
//! - Operates purely on binary specifications without reverse-engineered Rockstar code or proprietary assets.
//! - Reads local user archives on the fly from disk for educational and benchmarking purposes.
//! - Provides synthetic RPF generation for headless CI environments.
//!
//! Resource entries are decoded through [`crate::rage::RageImage`]: the
//! in-archive 16-byte prefix is skipped, the RSC7 header is rebuilt from the
//! TOC system/graphics flag words, and the DEFLATE body is inflated with the
//! same bounded inflater used for loose resources. Binaries keep their raw
//! byte APIs.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufReader, Cursor, Read, Seek, SeekFrom, Write};
use std::path::Path;

use crate::rage::{
    RageError, RageHeader, RageImage, MAX_RESOURCE_IMAGE_SIZE, RSC7_HEADER_SIZE, RSC7_MAGIC,
    RSC7_VERSION_BOUNDS, RSC7_VERSION_DRAWABLE, RSC7_VERSION_DRAWABLE_DICT, RSC7_VERSION_FRAGMENT,
    RSC7_VERSION_TEXTURE_DICT,
};

/// RPF Magic Number for version 7 (`RPF7` in ASCII, little-endian: 0x52504637).
pub const RPF7_MAGIC: u32 = 0x52504637;

/// Directory identifier marker in RPF7 TOC (0x7FFFFF00).
pub const RPF7_DIRECTORY_IDENT: u32 = 0x7FFFFF00;

/// Sector alignment size for RPF file offsets (512 bytes).
pub const RPF7_SECTOR_SIZE: u64 = 512;

/// OpenIV unencrypted marker (`OPEN` in ASCII: 0x4E45504F).
pub const RPF7_OPEN_ENCRYPTION: u32 = 0x4E45504F;

/// Read-buffer capacity used for file-backed archives.
///
/// One MiB turns the header/TOC parse into a single buffered read and serves
/// sixteen 64 KiB streaming chunks per read syscall instead of one each.
const RPF_READ_BUFFER_SIZE: usize = 1024 * 1024;

/// RPF Archive Encryption Mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RpfEncryption {
    None,
    Open,
    Aes,
    Ng,
    Unknown(u32),
}

impl RpfEncryption {
    pub fn from_u32(val: u32) -> Self {
        match val {
            0 => RpfEncryption::None,
            RPF7_OPEN_ENCRYPTION => RpfEncryption::Open,
            0x0FFFFFFF | 0x0FEFFFFF | 0x0FFFFFF9 => RpfEncryption::Aes,
            other => RpfEncryption::Unknown(other),
        }
    }

    pub fn is_unencrypted(&self) -> bool {
        matches!(self, RpfEncryption::None | RpfEncryption::Open)
    }
}

/// Errors occurring during RPF archive operations.
#[derive(Debug)]
pub enum RpfError {
    Io(std::io::Error),
    InvalidMagic(u32),
    UnsupportedEncryption(RpfEncryption),
    /// A single TOC entry is flagged encrypted inside an otherwise readable
    /// archive. Its payload is ciphertext; NG/AES decryption is out of scope.
    EncryptedEntry(String),
    InvalidTOC(String),
    EntryNotFound(String),
    DecompressionFailed(String),
    /// A resource entry could not be decoded into a RAGE image.
    Resource(RageError),
}

impl From<std::io::Error> for RpfError {
    fn from(err: std::io::Error) -> Self {
        RpfError::Io(err)
    }
}

impl From<RageError> for RpfError {
    fn from(err: RageError) -> Self {
        RpfError::Resource(err)
    }
}

impl std::fmt::Display for RpfError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RpfError::Io(e) => write!(f, "RPF IO error: {}", e),
            RpfError::InvalidMagic(m) => write!(f, "Invalid RPF magic: 0x{:08X} (expected RPF7)", m),
            RpfError::UnsupportedEncryption(enc) => write!(f, "Unsupported RPF encryption: {:?}", enc),
            RpfError::EncryptedEntry(name) => write!(
                f,
                "RPF entry '{}' is encrypted; NG/AES decryption is unsupported",
                name
            ),
            RpfError::InvalidTOC(msg) => write!(f, "Corrupted RPF Table of Contents: {}", msg),
            RpfError::EntryNotFound(path) => write!(f, "RPF entry not found: {}", path),
            RpfError::DecompressionFailed(msg) => write!(f, "RPF decompression failed: {}", msg),
            RpfError::Resource(e) => write!(f, "RPF resource decode failed: {}", e),
        }
    }
}

impl std::error::Error for RpfError {}

/// Directory entry in the RPF TOC hierarchy.
#[derive(Debug, Clone)]
pub struct RpfDirectoryEntry {
    pub name: String,
    pub name_offset: u32,
    pub start_index: u32,
    pub entries_count: u32,
    pub virtual_path: String,
}

/// Standard raw or compressed binary file entry (textures, audio, scripts, models).
#[derive(Debug, Clone)]
pub struct RpfBinaryFileEntry {
    pub name: String,
    pub name_offset: u32,
    pub file_offset: u64, // Absolute byte offset in archive
    pub file_size: u32,   // Compressed byte size (or 0 if uncompressed)
    pub uncompressed_size: u32,
    pub is_encrypted: bool,
    pub virtual_path: String,
}

impl RpfBinaryFileEntry {
    /// Returns the effective payload size stored on disk in the archive.
    #[inline]
    pub fn on_disk_size(&self) -> u64 {
        if self.file_size == 0 {
            self.uncompressed_size as u64
        } else {
            self.file_size as u64
        }
    }

    /// Whether this entry is stored compressed via Deflate.
    #[inline]
    pub fn is_compressed(&self) -> bool {
        self.file_size > 0
    }
}

/// Compiled RAGE Resource file entry (e.g. .ytd, .ydr, .yft).
#[derive(Debug, Clone)]
pub struct RpfResourceFileEntry {
    pub name: String,
    pub name_offset: u32,
    pub file_offset: u64, // Absolute byte offset in archive
    pub file_size: u32,
    pub system_flags: u32,
    pub graphics_flags: u32,
    pub virtual_path: String,
}

impl RpfResourceFileEntry {
    /// Reconstructs the RSC7 header that this TOC entry describes.
    ///
    /// The RPF TOC stores the system and graphics flag words but not the
    /// resource version, and the 16-byte prefix in front of an in-archive
    /// payload is not a plaintext RSC7 header (`docs/re/format-gaps.md` §0.3),
    /// so the version is inferred from the file extension (0 when unknown).
    pub fn rsc7_header(&self) -> RageHeader {
        RageHeader {
            magic: RSC7_MAGIC,
            version: resource_version_from_name(&self.name),
            system_flags: self.system_flags,
            graphics_flags: self.graphics_flags,
        }
    }
}

/// Best-effort RSC7 resource version for a file name.
///
/// Only a real extension is consulted: the archive TOC does not carry the
/// version. A name with no dot at all (`"ydr"`), a trailing dot (`"clip."`) or
/// a leading dot (`".ytd"`, where the dot is part of the file name rather than
/// an extension, matching `Path::extension`) reports 0 - the documented
/// "unknown" version - instead of a guessed one.
fn resource_version_from_name(name: &str) -> u32 {
    let lower = name.to_ascii_lowercase();
    // Only the final path segment can carry an extension; a directory that
    // happens to end in `.ytd` must not lend its suffix to the file.
    let file_name = lower.rsplit(['/', '\\']).next().unwrap_or("");
    let Some((stem, extension)) = file_name.rsplit_once('.') else {
        return 0;
    };
    if stem.is_empty() || extension.is_empty() {
        return 0;
    }
    match extension {
        "ydr" => RSC7_VERSION_DRAWABLE,
        "ydd" => RSC7_VERSION_DRAWABLE_DICT,
        "yft" => RSC7_VERSION_FRAGMENT,
        "ytd" => RSC7_VERSION_TEXTURE_DICT,
        "ybn" => RSC7_VERSION_BOUNDS,
        _ => 0,
    }
}

/// Single item within the RPF virtual filesystem.
#[derive(Debug, Clone)]
pub enum RpfEntry {
    Directory(RpfDirectoryEntry),
    BinaryFile(RpfBinaryFileEntry),
    ResourceFile(RpfResourceFileEntry),
}

impl RpfEntry {
    pub fn name(&self) -> &str {
        match self {
            RpfEntry::Directory(d) => &d.name,
            RpfEntry::BinaryFile(b) => &b.name,
            RpfEntry::ResourceFile(r) => &r.name,
        }
    }

    pub fn virtual_path(&self) -> &str {
        match self {
            RpfEntry::Directory(d) => &d.virtual_path,
            RpfEntry::BinaryFile(b) => &b.virtual_path,
            RpfEntry::ResourceFile(r) => &r.virtual_path,
        }
    }

    pub fn is_file(&self) -> bool {
        !matches!(self, RpfEntry::Directory(_))
    }
}

/// Normalizes one path byte for case-insensitive lookup: backslashes become
/// forward slashes and ASCII letters fold to lower case.
#[inline]
fn normalize_path_byte(byte: u8) -> u8 {
    match byte {
        b'\\' => b'/',
        other => other.to_ascii_lowercase(),
    }
}

/// Allocation-free iterator over the normalized form of a virtual path.
fn normalized_path_bytes(path: &str) -> impl Iterator<Item = u8> + '_ {
    path.bytes().map(normalize_path_byte)
}

/// Case-insensitive, separator-insensitive virtual path equality.
///
/// Fast path only: ASCII case is folded, `\` and `/` are equivalent, but
/// segments are not normalized and non-ASCII letters are compared verbatim.
/// [`normalize_path_full`] is the slow-path superset used on lookup misses.
fn paths_eq(a: &str, b: &str) -> bool {
    normalized_path_bytes(a).eq(normalized_path_bytes(b))
}

/// Whether `path` needs the allocating normalizer instead of the byte-wise
/// fast path: non-ASCII text, a leading/trailing separator (either kind), an
/// empty segment (repeated or mixed separators) or a `.`/`..` segment.
fn needs_slow_normalization(path: &str) -> bool {
    !path.is_ascii()
        || path.starts_with(['/', '\\'])
        || path.ends_with(['/', '\\'])
        || path
            .split(['/', '\\'])
            .any(|segment| segment.is_empty() || segment == "." || segment == "..")
}

/// Fully normalizes a path for the slow lookup path: separators folded,
/// empty/`.` segments dropped, `..` resolved lexically, and every character
/// lowercased with Unicode rules. Allocates, so only used after a fast-path
/// miss. Unicode normalization (NFC) is not applied.
fn normalize_path_full(path: &str) -> String {
    let mut segments: Vec<String> = Vec::new();
    for segment in path.split(['/', '\\']) {
        match segment {
            "" | "." => {}
            ".." => {
                segments.pop();
            }
            other => segments.push(other.to_lowercase()),
        }
    }
    segments.join("/")
}

/// FNV-1a hash of the normalized path, computed without allocating.
///
/// Used as the `path_map` key; the stored entry path is verified on lookup so
/// a collision can never resolve to the wrong entry.
fn path_hash(path: &str) -> u64 {
    const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut hash = FNV_OFFSET_BASIS;
    for byte in normalized_path_bytes(path) {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash
}

/// Clean-room RPF7 Archive reader and progressive streaming handle.
pub struct RpfArchive<R> {
    reader: R,
    encryption: RpfEncryption,
    entries: Vec<RpfEntry>,
    /// Normalized-path hash -> entry indices sharing that hash. Keys are
    /// hashed once at load and lookups hash the query in place, so path
    /// resolution allocates nothing. A bucket holds more than one index only
    /// on a hash collision (or a duplicate path), and every candidate is
    /// verified with `paths_eq`, so a collision never resolves to the wrong
    /// entry.
    path_map: HashMap<u64, Vec<usize>>,
    /// Total length of the underlying stream, measured once at load. Payload
    /// ranges are validated against it before anything is allocated.
    stream_len: u64,
    /// Logical stream position. `None` means it is unknown after an I/O error,
    /// which forces the next access to seek absolutely.
    pos: Option<u64>,
    total_files: usize,
    total_folders: usize,
}

impl RpfArchive<BufReader<File>> {
    /// Opens an RPF archive directly from a file path on disk.
    ///
    /// The file is read through a large [`BufReader`] so the header/TOC parse
    /// and every subsequent entry read share one buffered stream instead of
    /// paying a seek+read syscall pair per access.
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self, RpfError> {
        let file = File::open(path)?;
        let reader = BufReader::with_capacity(RPF_READ_BUFFER_SIZE, file);
        Self::from_reader(reader)
    }
}

impl RpfArchive<Cursor<Vec<u8>>> {
    /// Parses an in-memory RPF archive byte slice.
    pub fn from_bytes(data: Vec<u8>) -> Result<Self, RpfError> {
        let cursor = Cursor::new(data);
        Self::from_reader(cursor)
    }
}

impl<R: Read + Seek> RpfArchive<R> {
    /// Reads and initializes an RPF7 archive from any Seek + Read stream.
    pub fn from_reader(mut reader: R) -> Result<Self, RpfError> {
        // Measure the stream first so the header and both TOC tables can then
        // be read back-to-back. With a buffered reader that keeps the whole
        // TOC in one buffer fill instead of invalidating it between seeks.
        let stream_len = reader.seek(SeekFrom::End(0))?;
        reader.seek(SeekFrom::Start(0))?;

        let mut header_buf = [0u8; 16];
        reader.read_exact(&mut header_buf)?;

        let magic = u32::from_le_bytes([header_buf[0], header_buf[1], header_buf[2], header_buf[3]]);
        if magic != RPF7_MAGIC {
            return Err(RpfError::InvalidMagic(magic));
        }

        let entry_count = u32::from_le_bytes([header_buf[4], header_buf[5], header_buf[6], header_buf[7]]) as usize;
        let names_length = u32::from_le_bytes([header_buf[8], header_buf[9], header_buf[10], header_buf[11]]) as usize;
        let enc_raw = u32::from_le_bytes([header_buf[12], header_buf[13], header_buf[14], header_buf[15]]);
        let encryption = RpfEncryption::from_u32(enc_raw);

        // Validate the TOC claims against the stream length before allocating:
        // a 16-byte file claiming 10,000,000 entries must not reserve 160 MiB.
        let toc_bytes = entry_count
            .checked_mul(16)
            .ok_or_else(|| RpfError::InvalidTOC("TOC entry count overflows its byte size".into()))?;
        let available = stream_len.saturating_sub(16);
        let claimed = (toc_bytes as u64)
            .checked_add(names_length as u64)
            .ok_or_else(|| RpfError::InvalidTOC("TOC size overflows u64".into()))?;
        if claimed > available {
            return Err(RpfError::InvalidTOC(format!(
                "header claims {claimed} TOC bytes but only {available} bytes follow it"
            )));
        }

        // Read TOC entries table (the reader is positioned right after the
        // 16-byte header).
        let mut entries_data = Vec::new();
        entries_data.try_reserve_exact(toc_bytes).map_err(|error| {
            RpfError::InvalidTOC(format!("cannot reserve {toc_bytes} TOC bytes: {error}"))
        })?;
        entries_data.resize(toc_bytes, 0);
        reader.read_exact(&mut entries_data)?;

        // Read string names table
        let mut names_data = Vec::new();
        names_data.try_reserve_exact(names_length).map_err(|error| {
            RpfError::InvalidTOC(format!(
                "cannot reserve {names_length} name-table bytes: {error}"
            ))
        })?;
        names_data.resize(names_length, 0);
        reader.read_exact(&mut names_data)?;

        let get_string = |offset: usize| -> String {
            if offset >= names_data.len() {
                return String::new();
            }
            let sub = &names_data[offset..];
            let len = sub.iter().position(|&b| b == 0).unwrap_or(sub.len());
            String::from_utf8_lossy(&sub[..len]).to_string()
        };

        // Fallible reserve, like the two tables above. The count is bounded by
        // the stream itself - every declared entry must be backed by 16 TOC
        // bytes, so `entry_count <= stream_len / 16` - but at that bound one
        // slot of `RpfEntry` still costs several times its 16 TOC bytes, so a
        // crafted archive could ask for a multiple of its own size in one
        // infallible allocation: an OOM abort instead of a typed error.
        let mut raw_entries: Vec<RpfEntry> = Vec::new();
        raw_entries.try_reserve_exact(entry_count).map_err(|error| {
            RpfError::InvalidTOC(format!(
                "cannot reserve {entry_count} TOC entry slots: {error}"
            ))
        })?;

        for i in 0..entry_count {
            let chunk = &entries_data[i * 16..(i + 1) * 16];
            let w0 = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
            let w1 = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
            let w2 = u32::from_le_bytes([chunk[8], chunk[9], chunk[10], chunk[11]]);
            let w3 = u32::from_le_bytes([chunk[12], chunk[13], chunk[14], chunk[15]]);

            if w1 == RPF7_DIRECTORY_IDENT {
                let name_off = w0 & 0xFFFF;
                let name = get_string(name_off as usize);
                raw_entries.push(RpfEntry::Directory(RpfDirectoryEntry {
                    name,
                    name_offset: name_off,
                    start_index: w2,
                    entries_count: w3,
                    virtual_path: String::new(),
                }));
            } else if (w1 & 0x8000_0000) == 0 {
                // Binary File Entry
                let buf = u64::from_le_bytes([
                    chunk[0], chunk[1], chunk[2], chunk[3],
                    chunk[4], chunk[5], chunk[6], chunk[7],
                ]);
                let name_off = (buf & 0xFFFF) as u32;
                let file_size = ((buf >> 16) & 0xFFFFFF) as u32;
                let file_offset_sectors = (buf >> 40) & 0xFFFFFF;
                let file_offset_bytes = file_offset_sectors * RPF7_SECTOR_SIZE;
                let uncompressed_size = w2;
                let is_encrypted = w3 != 0;
                let name = get_string(name_off as usize);

                raw_entries.push(RpfEntry::BinaryFile(RpfBinaryFileEntry {
                    name,
                    name_offset: name_off,
                    file_offset: file_offset_bytes,
                    file_size,
                    uncompressed_size,
                    is_encrypted,
                    virtual_path: String::new(),
                }));
            } else {
                // Resource File Entry
                let name_off = u16::from_le_bytes([chunk[0], chunk[1]]) as u32;
                let file_size = (chunk[2] as u32) | ((chunk[3] as u32) << 8) | ((chunk[4] as u32) << 16);
                let fo_sectors = (((chunk[5] as u32) | ((chunk[6] as u32) << 8) | ((chunk[7] as u32) << 16)) & 0x7FFFFF) as u64;
                let file_offset_bytes = fo_sectors * RPF7_SECTOR_SIZE;
                let name = get_string(name_off as usize);

                raw_entries.push(RpfEntry::ResourceFile(RpfResourceFileEntry {
                    name,
                    name_offset: name_off,
                    file_offset: file_offset_bytes,
                    file_size,
                    system_flags: w2,
                    graphics_flags: w3,
                    virtual_path: String::new(),
                }));
            }
        }

        // A header encryption word does not prove the TOC is ciphertext: mods
        // and synthetic archives carry the NG word over a plaintext TOC, which
        // must keep parsing (payload reads still reject the archive). Decide
        // from the TOC itself: only a structurally plausible plaintext TOC is
        // accepted under an encryption word; anything else is reported as the
        // encryption instead of being exposed as fabricated entries.
        if !encryption.is_unencrypted() {
            validate_plaintext_toc(&raw_entries, names_data.len())
                .map_err(|_reason| RpfError::UnsupportedEncryption(encryption))?;
        }

        // Reconstruct Virtual Path Hierarchy
        let mut path_map: HashMap<u64, Vec<usize>> = HashMap::with_capacity(entry_count);
        if !raw_entries.is_empty() {
            // The root of the virtual tree is entry 0 and must be a directory;
            // otherwise every entry below it would be silently unreachable.
            if !matches!(raw_entries[0], RpfEntry::Directory(_)) {
                return Err(RpfError::InvalidTOC(
                    "root TOC entry is not a directory".into(),
                ));
            }

            // A crafted TOC can make a directory's range include itself. The
            // visited set expands each directory once; the expansion budget is
            // a hard backstop so a regression cannot loop forever.
            let mut visited_directories: HashSet<usize> = HashSet::new();
            let mut expansions = 0usize;
            let expansion_budget = raw_entries.len().max(1);
            // The expansion budget alone still lets every directory claim
            // every entry: `entries` expansions times `entries` children is
            // quadratic work (a 1 MiB TOC is ~4 billion path formats), and a
            // crafted archive can push the stack once per claimed child. A
            // well-formed tree visits each entry exactly once, so a linear
            // budget leaves real archives untouched while bounding the work.
            let mut child_visits = 0usize;
            let child_visit_budget = raw_entries.len().saturating_mul(4).saturating_add(16);
            let mut stack = vec![(0usize, String::new())];
            'expand: while let Some((dir_idx, current_path)) = stack.pop() {
                if !visited_directories.insert(dir_idx) {
                    continue;
                }
                expansions += 1;
                if expansions > expansion_budget {
                    break;
                }
                let (start_idx, count) = if let RpfEntry::Directory(ref d) = raw_entries[dir_idx] {
                    (d.start_index as usize, d.entries_count as usize)
                } else {
                    continue;
                };

                for i in start_idx..start_idx.saturating_add(count) {
                    if i >= raw_entries.len() {
                        break;
                    }
                    child_visits += 1;
                    if child_visits > child_visit_budget {
                        break 'expand;
                    }
                    let child_name = raw_entries[i].name().to_string();
                    let child_path = if current_path.is_empty() {
                        child_name
                    } else {
                        format!("{}/{}", current_path, child_name)
                    };

                    // The first parent to reach an entry owns its path: a
                    // crafted TOC where two directories claim the same child
                    // must not rewrite it (which would leave one path key
                    // pointing at an entry with a different `virtual_path`).
                    match &mut raw_entries[i] {
                        RpfEntry::Directory(d) => {
                            if d.virtual_path.is_empty() {
                                d.virtual_path = child_path.clone();
                                stack.push((i, child_path.clone()));
                            }
                        }
                        RpfEntry::BinaryFile(b) => {
                            if b.virtual_path.is_empty() {
                                b.virtual_path = child_path.clone();
                            }
                        }
                        RpfEntry::ResourceFile(r) => {
                            if r.virtual_path.is_empty() {
                                r.virtual_path = child_path.clone();
                            }
                        }
                    }

                    // Index only the path the entry actually kept, and only
                    // once per normalized path: duplicates are first-wins and
                    // the later entry stays unaddressable instead of silently
                    // replacing the earlier one. Hash the normalized path
                    // once at load; the entry keeps its original-case path for
                    // display and verification.
                    if raw_entries[i].virtual_path() == child_path {
                        let bucket = path_map.entry(path_hash(&child_path)).or_default();
                        if !bucket
                            .iter()
                            .any(|&index| paths_eq(raw_entries[index].virtual_path(), &child_path))
                        {
                            bucket.push(i);
                        }
                    }
                }
            }
        }

        let mut archive = Self {
            reader,
            encryption,
            entries: raw_entries,
            path_map,
            stream_len,
            pos: Some(16 + toc_bytes as u64 + names_length as u64),
            total_files: 0,
            total_folders: 0,
        };

        // Count only entries that are actually addressable. An orphan (not in
        // any directory range) or a duplicate path is reachable by no query,
        // so counting it as a file would overstate the archive contents.
        for index in 0..archive.entries.len() {
            if archive.entries[index].is_file() && archive.is_addressable(index) {
                archive.total_files += 1;
            }
        }
        // The root directory is the archive itself and has the empty path.
        archive.total_folders = usize::from(!archive.entries.is_empty());
        for index in 1..archive.entries.len() {
            if matches!(archive.entries[index], RpfEntry::Directory(_))
                && archive.is_addressable(index)
            {
                archive.total_folders += 1;
            }
        }

        Ok(archive)
    }

    #[inline]
    pub fn encryption(&self) -> RpfEncryption {
        self.encryption
    }

    #[inline]
    pub fn entries(&self) -> &[RpfEntry] {
        &self.entries
    }

    #[inline]
    pub fn total_files(&self) -> usize {
        self.total_files
    }

    #[inline]
    pub fn total_directories(&self) -> usize {
        self.total_folders
    }

    /// Resolves an entry by its virtual hierarchy path (case-insensitive).
    ///
    /// The fast path hashes the query in place with backslashes folded to `/`
    /// and ASCII case ignored, so resolving a canonical path allocates
    /// nothing. Queries that need richer normalization (non-ASCII case,
    /// redundant separators, `.`/`..` segments) fall back to an allocating
    /// scan instead of silently missing.
    pub fn get_entry(&self, path: &str) -> Option<&RpfEntry> {
        self.lookup_index(path).map(|index| &self.entries[index])
    }

    /// Whether `index` is reachable through its own virtual path.
    fn is_addressable(&self, index: usize) -> bool {
        let path = self.entries[index].virtual_path();
        !path.is_empty() && self.lookup_index(path) == Some(index)
    }

    /// Resolves `path` to an entry index without allocating on the fast path.
    fn lookup_index(&self, path: &str) -> Option<usize> {
        if let Some(bucket) = self.path_map.get(&path_hash(path)) {
            for &index in bucket {
                if paths_eq(self.entries[index].virtual_path(), path) {
                    return Some(index);
                }
            }
        }
        if !needs_slow_normalization(path) {
            return None;
        }
        // Slow path: fully normalize the query and every stored path. Only
        // reached for queries the byte-wise fast path cannot represent.
        // Entries without a virtual path (orphans outside every directory
        // range) are never candidates: they are addressable by no query.
        let normalized = normalize_path_full(path);
        (0..self.entries.len()).rev().find(|&index| {
            let stored = self.entries[index].virtual_path();
            !stored.is_empty() && normalize_path_full(stored) == normalized
        })
    }

    fn lookup_index_or_err(&self, path: &str) -> Result<usize, RpfError> {
        self.lookup_index(path)
            .ok_or_else(|| RpfError::EntryNotFound(path.to_string()))
    }

    /// Reads raw byte slice of an entry directly by virtual path.
    pub fn read_raw_by_path(&mut self, path: &str) -> Result<Vec<u8>, RpfError> {
        let index = self.lookup_index_or_err(path)?;
        self.read_entry_raw_at(index)
    }

    /// Reads and decompresses file entry directly by virtual path.
    ///
    /// Resource entries are decoded into their RAGE memory image; use
    /// [`RpfArchive::read_resource_image_by_path`] when the RSC7 header is
    /// needed as well.
    pub fn read_decompressed_by_path(&mut self, path: &str) -> Result<Vec<u8>, RpfError> {
        let index = self.lookup_index_or_err(path)?;
        self.read_entry_decompressed_at(index)
    }

    /// Reads raw byte slice of an entry directly from the archive.
    pub fn read_entry_raw(&mut self, entry: &RpfEntry) -> Result<Vec<u8>, RpfError> {
        match entry {
            RpfEntry::Directory(_) => Err(RpfError::InvalidTOC("Cannot read bytes from directory".into())),
            RpfEntry::BinaryFile(bin) => self.read_payload(bin.file_offset, bin.on_disk_size() as usize),
            RpfEntry::ResourceFile(res) => self.read_payload(res.file_offset, res.file_size as usize),
        }
    }

    /// Reads one entry's raw payload by index, without cloning the entry.
    fn read_entry_raw_at(&mut self, index: usize) -> Result<Vec<u8>, RpfError> {
        let (offset, size) = match &self.entries[index] {
            RpfEntry::Directory(_) => {
                return Err(RpfError::InvalidTOC("Cannot read bytes from directory".into()))
            }
            RpfEntry::BinaryFile(bin) => (bin.file_offset, bin.on_disk_size() as usize),
            RpfEntry::ResourceFile(res) => (res.file_offset, res.file_size as usize),
        };
        self.read_payload(offset, size)
    }

    /// Seeks only when needed, so a sequential entry read keeps the buffered
    /// reader's window instead of paying a `SeekFrom::Start` that discards it.
    ///
    /// A short forward gap is skipped by reading instead of seeking: for a
    /// buffered reader those bytes are already in memory, while any absolute
    /// seek would throw the whole buffer away.
    ///
    /// Any I/O error clears [`Self::pos`]: a failed read may already have
    /// consumed bytes, so the tracked position can no longer be trusted and
    /// the next access must seek absolutely instead of silently reading from
    /// the middle of an entry.
    fn seek_to(&mut self, offset: u64) -> Result<(), RpfError> {
        if self.pos == Some(offset) {
            return Ok(());
        }
        if let Some(position) = self.pos {
            if offset > position && offset - position <= RPF_READ_BUFFER_SIZE as u64 {
                let mut scratch = [0u8; 8192];
                let mut remaining = offset - position;
                while remaining > 0 {
                    let chunk = remaining.min(scratch.len() as u64) as usize;
                    if let Err(error) = self.reader.read_exact(&mut scratch[..chunk]) {
                        self.pos = None;
                        return Err(error.into());
                    }
                    remaining -= chunk as u64;
                }
                self.pos = Some(offset);
                return Ok(());
            }
        }
        match self.reader.seek(SeekFrom::Start(offset)) {
            Ok(_) => {
                self.pos = Some(offset);
                Ok(())
            }
            Err(error) => {
                self.pos = None;
                Err(error.into())
            }
        }
    }

    /// Validates that `[offset, offset + size)` lies inside the stream before
    /// anything is allocated or read.
    fn checked_payload_end(&self, offset: u64, size: u64) -> Result<u64, RpfError> {
        let end = offset.checked_add(size).ok_or_else(|| {
            RpfError::InvalidTOC(format!("payload range {offset}+{size} overflows u64"))
        })?;
        if end > self.stream_len {
            return Err(RpfError::InvalidTOC(format!(
                "payload range {offset}..{end} lies beyond the {}-byte archive",
                self.stream_len
            )));
        }
        Ok(end)
    }

    /// Seeks once and reads exactly `size` bytes at an absolute archive offset.
    fn read_payload(&mut self, offset: u64, size: usize) -> Result<Vec<u8>, RpfError> {
        let end = self.checked_payload_end(offset, size as u64)?;
        self.seek_to(offset)?;
        let mut buf = vec![0u8; size];
        if let Err(error) = self.reader.read_exact(&mut buf) {
            // A partial read leaves the physical cursor inside the payload.
            self.pos = None;
            return Err(error.into());
        }
        self.pos = Some(end);
        Ok(buf)
    }

    /// Reads and decompresses file entry bytes if compressed.
    ///
    /// Resource entries are decoded into their RAGE memory image; see
    /// [`RpfArchive::read_resource_image`] for the header as well.
    pub fn read_entry_decompressed(&mut self, entry: &RpfEntry) -> Result<Vec<u8>, RpfError> {
        match entry {
            RpfEntry::Directory(_) => Err(RpfError::InvalidTOC("Cannot decompress directory".into())),
            RpfEntry::BinaryFile(bin) => {
                self.ensure_binary_unencrypted(&bin.name, bin.is_encrypted)?;
                let raw = self.read_entry_raw(entry)?;
                if bin.is_compressed() {
                    inflate_binary(&raw, bin.uncompressed_size as usize)
                } else {
                    Ok(raw)
                }
            }
            RpfEntry::ResourceFile(res) => {
                // RPF-resident resources are decoded from the TOC flags and the
                // DEFLATE stream that follows the opaque 16-byte prefix.
                Ok(self.read_resource_image(res)?.image)
            }
        }
    }

    /// Reads and decompresses an entry by index, without cloning it first.
    fn read_entry_decompressed_at(&mut self, index: usize) -> Result<Vec<u8>, RpfError> {
        // Split the borrow: extract what the read needs from the entry before
        // touching the reader again.
        let binary = match &self.entries[index] {
            RpfEntry::Directory(_) => {
                return Err(RpfError::InvalidTOC("Cannot decompress directory".into()))
            }
            RpfEntry::BinaryFile(bin) => {
                self.ensure_binary_unencrypted(&bin.name, bin.is_encrypted)?;
                Some((
                    bin.file_offset,
                    bin.on_disk_size() as usize,
                    bin.is_compressed(),
                    bin.uncompressed_size as usize,
                ))
            }
            RpfEntry::ResourceFile(_) => None,
        };
        match binary {
            Some((offset, size, compressed, uncompressed_size)) => {
                let raw = self.read_payload(offset, size)?;
                if compressed {
                    inflate_binary(&raw, uncompressed_size)
                } else {
                    Ok(raw)
                }
            }
            None => self.read_resource_image_at(index).map(|image| image.image),
        }
    }

    /// Rejects archives whose payloads are encrypted.
    ///
    /// AES/NG archives cannot be decoded without the archive key, so reads
    /// fail loudly instead of inflating ciphertext into garbage.
    fn ensure_unencrypted(&self) -> Result<(), RpfError> {
        if self.encryption.is_unencrypted() {
            Ok(())
        } else {
            Err(RpfError::UnsupportedEncryption(self.encryption))
        }
    }

    /// Rejects a binary entry whose payload is ciphertext: either the archive
    /// itself is encrypted or the individual TOC entry is flagged encrypted.
    fn ensure_binary_unencrypted(
        &self,
        entry_name: &str,
        entry_encrypted: bool,
    ) -> Result<(), RpfError> {
        self.ensure_unencrypted()?;
        if entry_encrypted {
            return Err(RpfError::EncryptedEntry(entry_name.to_string()));
        }
        Ok(())
    }

    /// Decodes an RPF-resident resource into a [`RageImage`].
    ///
    /// The RPF TOC carries the system/graphics flag words, so the RSC7 header
    /// is rebuilt from them, and the DEFLATE body starts 16 bytes into the
    /// stored payload. The decompressed image is capped at
    /// [`MAX_RESOURCE_IMAGE_SIZE`] by the RAGE inflater.
    pub fn read_resource_image(
        &mut self,
        entry: &RpfResourceFileEntry,
    ) -> Result<RageImage, RpfError> {
        self.read_resource_image_with_limit(entry, MAX_RESOURCE_IMAGE_SIZE)
    }

    /// Decodes an RPF-resident resource, rejecting images larger than
    /// `max_image_size` bytes.
    ///
    /// The limit is enforced while inflating (see [`RageImage::decode_with_limit`]),
    /// so a decompression bomb is rejected without allocating past the cap.
    pub fn read_resource_image_with_limit(
        &mut self,
        entry: &RpfResourceFileEntry,
        max_image_size: usize,
    ) -> Result<RageImage, RpfError> {
        self.read_resource_payload(
            entry.file_offset,
            entry.file_size as usize,
            entry.rsc7_header(),
            max_image_size,
        )
    }

    /// Decodes a resource entry by index, without cloning it.
    fn read_resource_image_at(&mut self, index: usize) -> Result<RageImage, RpfError> {
        let (offset, stored_size, header) = match &self.entries[index] {
            RpfEntry::ResourceFile(res) => {
                (res.file_offset, res.file_size as usize, res.rsc7_header())
            }
            _ => return Err(RpfError::InvalidTOC("entry is not a RAGE resource file".into())),
        };
        self.read_resource_payload(offset, stored_size, header, MAX_RESOURCE_IMAGE_SIZE)
    }

    /// Shared resource decode: validates the TOC claims, rebuilds the RSC7
    /// header and inflates the DEFLATE body with a bounded inflater.
    fn read_resource_payload(
        &mut self,
        file_offset: u64,
        stored_size: usize,
        header: RageHeader,
        max_image_size: usize,
    ) -> Result<RageImage, RpfError> {
        self.ensure_unencrypted()?;

        if stored_size < RSC7_HEADER_SIZE {
            return Err(RpfError::Resource(RageError::Truncated {
                need: RSC7_HEADER_SIZE,
                have: stored_size,
            }));
        }
        // An RSC7 allocation always reserves at least one page in one of the
        // two segments; both words zero means the TOC entry is malformed.
        if header.system_flags == 0 && header.graphics_flags == 0 {
            return Err(RpfError::Resource(RageError::Malformed(
                "resource entry carries zero system and graphics flags",
            )));
        }

        // The body is everything after the opaque 16-byte prefix. Validate the
        // whole stored extent against the stream before allocating `container`.
        let body_offset = file_offset
            .checked_add(RSC7_HEADER_SIZE as u64)
            .ok_or_else(|| {
                RpfError::InvalidTOC(format!(
                    "resource payload offset {file_offset} overflows the stream position"
                ))
            })?;
        let end = self.checked_payload_end(body_offset, (stored_size - RSC7_HEADER_SIZE) as u64)?;

        let mut container = vec![0u8; stored_size];
        container[0..4].copy_from_slice(&header.magic.to_le_bytes());
        container[4..8].copy_from_slice(&header.version.to_le_bytes());
        container[8..12].copy_from_slice(&header.system_flags.to_le_bytes());
        container[12..16].copy_from_slice(&header.graphics_flags.to_le_bytes());

        // The 16-byte prefix is opaque metadata, not an RSC7 header; the
        // DEFLATE stream starts right after it.
        self.seek_to(body_offset)?;
        if let Err(error) = self.reader.read_exact(&mut container[RSC7_HEADER_SIZE..]) {
            // A partial read leaves the physical cursor inside the payload.
            self.pos = None;
            return Err(error.into());
        }
        self.pos = Some(end);

        RageImage::decode_with_limit(&container, max_image_size).map_err(RpfError::Resource)
    }

    /// Decodes a resource entry by its virtual hierarchy path.
    pub fn read_resource_image_by_path(&mut self, path: &str) -> Result<RageImage, RpfError> {
        // Check encryption before the lookup: the TOC of an AES/NG archive may
        // itself be ciphertext, so a path miss must not mask the real reason.
        self.ensure_unencrypted()?;
        let index = self.lookup_index_or_err(path)?;
        if !matches!(self.entries[index], RpfEntry::ResourceFile(_)) {
            return Err(RpfError::InvalidTOC(format!(
                "entry '{}' is not a RAGE resource file",
                self.entries[index].virtual_path()
            )));
        }
        self.read_resource_image_at(index)
    }

    /// Streams raw entry bytes into any Write destination with zero redundant allocations.
    ///
    /// This is a raw API: for an encrypted entry it returns the stored
    /// (ciphertext) bytes unchanged, exactly like [`RpfArchive::read_entry_raw`].
    pub fn stream_entry_raw<W: Write>(&mut self, entry: &RpfEntry, writer: &mut W) -> Result<usize, RpfError> {
        let (offset, size) = match entry {
            RpfEntry::Directory(_) => return Err(RpfError::InvalidTOC("Cannot stream directory".into())),
            RpfEntry::BinaryFile(b) => (b.file_offset, b.on_disk_size() as usize),
            RpfEntry::ResourceFile(r) => (r.file_offset, r.file_size as usize),
        };

        self.checked_payload_end(offset, size as u64)?;
        self.seek_to(offset)?;
        let mut buffer = [0u8; 64 * 1024]; // 64 KB streaming buffer
        let mut remaining = size;
        let mut total_written = 0;

        while remaining > 0 {
            let to_read = remaining.min(buffer.len());
            if let Err(error) = self.reader.read_exact(&mut buffer[..to_read]) {
                self.pos = None;
                return Err(error.into());
            }
            if let Err(error) = writer.write_all(&buffer[..to_read]) {
                // The chunk was consumed from the reader but not delivered.
                self.pos = None;
                return Err(error.into());
            }
            if let Some(position) = self.pos.as_mut() {
                *position += to_read as u64;
            }
            remaining -= to_read;
            total_written += to_read;
        }

        Ok(total_written)
    }
}

/// Structural plausibility of a TOC read under an encryption word.
///
/// The header word cannot tell a plaintext TOC (mods, synthetic archives)
/// from ciphertext (stock NG archives), so this validates the shape every
/// plaintext TOC satisfies: a root directory, in-bounds directory child
/// ranges, and name offsets pointing inside the name table. The `Err` reason
/// is for debugging only; the caller reports it as `UnsupportedEncryption`.
fn validate_plaintext_toc(entries: &[RpfEntry], names_len: usize) -> Result<(), &'static str> {
    let Some(root) = entries.first() else {
        return Err("no TOC entries to read as plaintext");
    };
    if !matches!(root, RpfEntry::Directory(_)) {
        return Err("root TOC entry is not a directory");
    }
    if names_len == 0 && entries.len() > 1 {
        return Err("named entries without a name table");
    }
    for entry in entries {
        let name_offset = match entry {
            RpfEntry::Directory(d) => d.name_offset,
            RpfEntry::BinaryFile(b) => b.name_offset,
            RpfEntry::ResourceFile(r) => r.name_offset,
        } as usize;
        // The root's name is the empty string, the only offset an empty name
        // table can represent.
        if name_offset >= names_len && !(name_offset == 0 && names_len == 0) {
            return Err("name offset outside the name table");
        }
        if let RpfEntry::Directory(d) = entry {
            let end = (d.start_index as usize)
                .checked_add(d.entries_count as usize)
                .ok_or("directory range overflows")?;
            if end > entries.len() {
                return Err("directory range outside the TOC");
            }
        }
    }
    Ok(())
}

/// Inflates a stored binary payload, rejecting output larger than `limit`.
///
/// GTA 5 entries are either zlib-wrapped or raw DEFLATE. The zlib header is
/// sniffed first so a raw stream goes straight to the raw inflater instead of
/// paying a failed zlib attempt (and its allocation) on every file. Every
/// attempt is bounded by `limit` (the TOC's `uncompressed_size`), so a
/// decompression bomb is a typed error instead of an OOM abort.
fn inflate_binary(raw: &[u8], limit: usize) -> Result<Vec<u8>, RpfError> {
    use miniz_oxide::inflate::TINFLStatus;

    let mut first_status = None;
    if has_zlib_header(raw) {
        match miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(raw, limit) {
            Ok(decompressed) => return Ok(decompressed),
            Err(error) => first_status = Some(error.status),
        }
        // Some community tools mislabel raw DEFLATE with a zlib-looking
        // prefix; retry the raw inflater on the payload without that prefix.
        if let Some(body) = raw.get(2..) {
            match miniz_oxide::inflate::decompress_to_vec_with_limit(body, limit) {
                Ok(decompressed) => return Ok(decompressed),
                Err(error) => {
                    first_status.get_or_insert(error.status);
                }
            }
        }
    }
    match miniz_oxide::inflate::decompress_to_vec_with_limit(raw, limit) {
        Ok(decompressed) => Ok(decompressed),
        Err(error) => {
            let status = error.status;
            // `DecompressError` owns the partial output; never Debug-format it
            // (that would materialise the whole buffer as text). The status is
            // enough to classify the failure.
            drop(error);
            let bomb = status == TINFLStatus::HasMoreOutput
                || first_status == Some(TINFLStatus::HasMoreOutput);
            if bomb {
                Err(RpfError::DecompressionFailed(format!(
                    "decompressed payload exceeds the {limit} bytes claimed by the archive TOC"
                )))
            } else {
                Err(RpfError::DecompressionFailed(format!(
                    "invalid DEFLATE stream ({status:?})"
                )))
            }
        }
    }
}

/// Whether `data` starts with a well-formed zlib (RFC 1950) header.
///
/// Mirrors the two-byte validity test zlib performs: DEFLATE compression
/// method, a window size no larger than 32 KiB (`CINFO <= 7`), no preset
/// dictionary, and a header checksum divisible by 31.
fn has_zlib_header(data: &[u8]) -> bool {
    match data {
        [cmf, flg, ..] => {
            cmf & 0x0F == 8
                && (cmf >> 4) <= 7
                && (flg & 0x20) == 0
                && (u16::from(*cmf) << 8 | u16::from(*flg)) % 31 == 0
        }
        _ => false,
    }
}

/// Creates a compliant synthetic RPF7 container for unit testing and CI benchmarking.
pub fn create_synthetic_rpf(files: &[(&str, &[u8], bool)]) -> Vec<u8> {
    // files: (name, bytes, compress)
    let mut out = Vec::new();

    let entry_count = (1 + files.len()) as u32; // 1 root directory + files
    let mut names_table = Vec::new();
    let mut name_offsets = Vec::new();

    // Root directory name is empty string at offset 0
    names_table.push(0u8);

    for (name, _, _) in files {
        let off = names_table.len() as u32;
        name_offsets.push(off);
        names_table.extend_from_slice(name.as_bytes());
        names_table.push(0u8); // null terminator
    }

    let names_len = names_table.len() as u32;

    // Build header (16 bytes)
    out.extend_from_slice(&RPF7_MAGIC.to_le_bytes());
    out.extend_from_slice(&entry_count.to_le_bytes());
    out.extend_from_slice(&names_len.to_le_bytes());
    out.extend_from_slice(&RPF7_OPEN_ENCRYPTION.to_le_bytes());

    // Prepare payload data and offsets
    let header_and_toc_size = 16 + (entry_count as usize * 16) + names_len as usize;
    let aligned_first_payload = header_and_toc_size.div_ceil(RPF7_SECTOR_SIZE as usize) * (RPF7_SECTOR_SIZE as usize);

    let mut current_offset = aligned_first_payload as u64;
    let mut file_entries_meta = Vec::new();
    let mut payloads = Vec::new();

    for (i, (_, data, compress)) in files.iter().enumerate() {
        let name_off = name_offsets[i];
        let (mut stored_bytes, file_size_flag) = if *compress {
            let deflated = miniz_oxide::deflate::compress_to_vec_zlib(data, 6);
            let dlen = deflated.len() as u32;
            (deflated, dlen)
        } else {
            (data.to_vec(), 0u32)
        };

        let sector_off = current_offset / RPF7_SECTOR_SIZE;
        file_entries_meta.push((name_off, sector_off, file_size_flag, data.len() as u32));

        let payload_len = stored_bytes.len();
        let aligned_len = payload_len.div_ceil(RPF7_SECTOR_SIZE as usize) * (RPF7_SECTOR_SIZE as usize);
        stored_bytes.resize(aligned_len, 0u8);

        current_offset += aligned_len as u64;
        payloads.push(stored_bytes);
    }

    // Write TOC entry 0: Root directory
    let root_w0 = 0u32;
    let root_w1 = RPF7_DIRECTORY_IDENT;
    let root_w2 = 1u32; // start_idx
    let root_w3 = files.len() as u32; // count
    out.extend_from_slice(&root_w0.to_le_bytes());
    out.extend_from_slice(&root_w1.to_le_bytes());
    out.extend_from_slice(&root_w2.to_le_bytes());
    out.extend_from_slice(&root_w3.to_le_bytes());

    // Write File Entries (entries 1..N)
    for (name_off, sector_off, file_size, uncomp) in file_entries_meta {
        let buf = (name_off as u64 & 0xFFFF)
            | (((file_size as u64) & 0xFFFFFF) << 16)
            | (((sector_off) & 0xFFFFFF) << 40);

        out.extend_from_slice(&buf.to_le_bytes());
        out.extend_from_slice(&uncomp.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes()); // not encrypted
    }

    // Write names table
    out.extend_from_slice(&names_table);

    // Pad to first payload sector
    while out.len() < aligned_first_payload {
        out.push(0u8);
    }

    // Write payloads
    for p in payloads {
        out.extend_from_slice(&p);
    }

    out
}

/// One resource entry for [`create_synthetic_resource_rpf`].
#[derive(Debug, Clone, Copy)]
pub struct SyntheticResourceEntry<'a> {
    /// File name (the synthetic archive has a flat root).
    pub name: &'a str,
    /// TOC system-segment flag word.
    pub system_flags: u32,
    /// TOC graphics-segment flag word.
    pub graphics_flags: u32,
    /// Uncompressed RAGE memory image (must be page aligned to decode).
    pub image: &'a [u8],
}

/// Creates a synthetic RPF7 archive holding RAGE resource entries.
///
/// Each entry is stored the way GTA V stores resources: an opaque 16-byte
/// prefix followed by the raw-DEFLATE stream of the image, with the system and
/// graphics flag words in the TOC entry. The prefix is zero-filled here; real
/// archives put unestablished metadata in it (`docs/re/format-gaps.md` §0.3).
pub fn create_synthetic_resource_rpf(entries: &[SyntheticResourceEntry<'_>]) -> Vec<u8> {
    let mut out = Vec::new();

    let entry_count = (1 + entries.len()) as u32; // 1 root directory + files
    let mut names_table = Vec::new();
    let mut name_offsets = Vec::new();

    // Root directory name is empty string at offset 0.
    names_table.push(0u8);

    for entry in entries {
        name_offsets.push(names_table.len() as u32);
        names_table.extend_from_slice(entry.name.as_bytes());
        names_table.push(0u8); // null terminator
    }

    let names_len = names_table.len() as u32;

    // Build header (16 bytes).
    out.extend_from_slice(&RPF7_MAGIC.to_le_bytes());
    out.extend_from_slice(&entry_count.to_le_bytes());
    out.extend_from_slice(&names_len.to_le_bytes());
    out.extend_from_slice(&RPF7_OPEN_ENCRYPTION.to_le_bytes());

    let header_and_toc_size = 16 + (entry_count as usize * 16) + names_len as usize;
    let aligned_first_payload =
        header_and_toc_size.div_ceil(RPF7_SECTOR_SIZE as usize) * (RPF7_SECTOR_SIZE as usize);

    let mut current_offset = aligned_first_payload as u64;
    let mut file_entries_meta = Vec::new();
    let mut payloads = Vec::new();

    for (i, entry) in entries.iter().enumerate() {
        let compressed = miniz_oxide::deflate::compress_to_vec(entry.image, 6);
        let mut stored_bytes = Vec::with_capacity(RSC7_HEADER_SIZE + compressed.len());
        stored_bytes.extend_from_slice(&[0u8; RSC7_HEADER_SIZE]);
        stored_bytes.extend_from_slice(&compressed);

        let sector_off = current_offset / RPF7_SECTOR_SIZE;
        file_entries_meta.push((
            name_offsets[i],
            sector_off,
            stored_bytes.len() as u32,
            entry.system_flags,
            entry.graphics_flags,
        ));

        let aligned_len =
            stored_bytes.len().div_ceil(RPF7_SECTOR_SIZE as usize) * (RPF7_SECTOR_SIZE as usize);
        stored_bytes.resize(aligned_len, 0u8);

        current_offset += aligned_len as u64;
        payloads.push(stored_bytes);
    }

    // TOC entry 0: root directory.
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&RPF7_DIRECTORY_IDENT.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes()); // start_idx
    out.extend_from_slice(&(entries.len() as u32).to_le_bytes()); // count

    // TOC entries 1..N: resource files.
    for (name_off, sector_off, file_size, system_flags, graphics_flags) in file_entries_meta {
        out.extend_from_slice(&(name_off as u16).to_le_bytes());
        let size = file_size.to_le_bytes();
        out.extend_from_slice(&size[..3]);
        // Bit 23 of the offset field marks the entry as a resource; the
        // reader masks it off before scaling the sector offset.
        let sector = ((sector_off as u32) | 0x800000).to_le_bytes();
        out.extend_from_slice(&sector[..3]);
        out.extend_from_slice(&system_flags.to_le_bytes());
        out.extend_from_slice(&graphics_flags.to_le_bytes());
    }

    out.extend_from_slice(&names_table);

    while out.len() < aligned_first_payload {
        out.push(0u8);
    }

    for payload in payloads {
        out.extend_from_slice(&payload);
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rage::RAGE_PAGE_SIZE;

    fn repo_asset(relative: &str) -> Option<std::path::PathBuf> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(relative);
        path.exists().then_some(path)
    }

    fn synthetic_resource_archive(encryption_word: u32) -> Vec<u8> {
        let image = vec![0x5Au8; 2 * RAGE_PAGE_SIZE];
        let mut bytes = create_synthetic_resource_rpf(&[SyntheticResourceEntry {
            name: "va_test.ycd",
            system_flags: 0x20020000,
            graphics_flags: 0xE0000000,
            image: &image,
        }]);
        bytes[12..16].copy_from_slice(&encryption_word.to_le_bytes());
        bytes
    }

    /// Byte offset of the first file payload: entry 0 is the root directory,
    /// entry 1 starts at byte 32 and stores its sector offset at bytes 5..8.
    fn first_resource_payload_offset(archive: &[u8]) -> usize {
        let entry = &archive[32..48];
        let raw = (entry[5] as u64) | ((entry[6] as u64) << 8) | ((entry[7] as u64) << 16);
        ((raw & 0x7FFFFF) * RPF7_SECTOR_SIZE) as usize
    }

    /// Patches one 32-bit TOC word of `entry_index` (0 = root directory).
    fn set_toc_word(archive: &mut [u8], entry_index: usize, word: usize, value: u32) {
        let at = 16 + entry_index * 16 + word * 4;
        archive[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }

    /// Counts the underlying `Read`/`Seek` calls made through it.
    struct CountingReader<R> {
        inner: R,
        seeks: std::rc::Rc<std::cell::Cell<u64>>,
        reads: std::rc::Rc<std::cell::Cell<u64>>,
    }

    impl<R: Read> Read for CountingReader<R> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.reads.set(self.reads.get() + 1);
            self.inner.read(buf)
        }
    }

    impl<R: Seek> Seek for CountingReader<R> {
        fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
            self.seeks.set(self.seeks.get() + 1);
            self.inner.seek(pos)
        }
    }

    /// Lets reads through up to `fail_at`, then fails once. `read_exact` sees a
    /// partial read followed by an error, exactly like a truncated file or a
    /// network filesystem error.
    struct FailOnceReader {
        inner: Cursor<Vec<u8>>,
        fail_at: u64,
        failed: bool,
    }

    impl Read for FailOnceReader {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.failed {
                return self.inner.read(buf);
            }
            let position = self.inner.position();
            if position >= self.fail_at {
                self.failed = true;
                return Err(std::io::Error::other("injected read failure"));
            }
            let allowed = (self.fail_at - position) as usize;
            let take = buf.len().min(allowed);
            self.inner.read(&mut buf[..take])
        }
    }

    impl Seek for FailOnceReader {
        fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
            self.inner.seek(pos)
        }
    }

    /// Fails every write.
    struct FailingWriter;

    impl Write for FailingWriter {
        fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("injected write failure"))
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// Minimal nested archive: root -> Textures -> {Diffuse_2K.DDS, ÄRGER.dds}.
    fn nested_archive() -> Vec<u8> {
        let mut names = vec![0u8]; // root ""
        let textures = names.len() as u32;
        names.extend_from_slice(b"Textures\0");
        let diffuse = names.len() as u32;
        names.extend_from_slice(b"Diffuse_2K.DDS\0");
        let umlaut = names.len() as u32;
        names.extend_from_slice("ÄRGER.dds\0".as_bytes());

        let mut bytes = Vec::new();
        bytes.extend_from_slice(&RPF7_MAGIC.to_le_bytes());
        bytes.extend_from_slice(&4u32.to_le_bytes());
        bytes.extend_from_slice(&(names.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&RPF7_OPEN_ENCRYPTION.to_le_bytes());

        // Entry 0: root directory, range 1..2 (the Textures directory).
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&RPF7_DIRECTORY_IDENT.to_le_bytes());
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&1u32.to_le_bytes());
        // Entry 1: Textures directory, range 2..4 (both files).
        bytes.extend_from_slice(&textures.to_le_bytes());
        bytes.extend_from_slice(&RPF7_DIRECTORY_IDENT.to_le_bytes());
        bytes.extend_from_slice(&2u32.to_le_bytes());
        bytes.extend_from_slice(&2u32.to_le_bytes());
        // Entries 2 and 3: zero-size binary files.
        for name in [diffuse, umlaut] {
            bytes.extend_from_slice(&(name as u64).to_le_bytes());
            bytes.extend_from_slice(&0u32.to_le_bytes());
            bytes.extend_from_slice(&0u32.to_le_bytes());
        }
        bytes.extend_from_slice(&names);
        bytes
    }

    #[test]
    fn test_synthetic_rpf_generation_and_reading() {
        let raw_data1 = b"Ferge High-Throughput Texture Streaming Test Data 001";
        let raw_data2 = b"Procedural Mipmap Level Pyramidal Layer Binary Blob 002";

        let archive_bytes = create_synthetic_rpf(&[
            ("diffuse_2k.dds", raw_data1, false),
            ("normal_4k.dds", raw_data2, true),
        ]);

        let mut archive = RpfArchive::from_bytes(archive_bytes).expect("Failed to parse synthetic RPF");
        assert_eq!(archive.total_files(), 2);
        assert_eq!(archive.total_directories(), 1);

        // Test uncompressed entry
        let content1 = archive.read_decompressed_by_path("diffuse_2k.dds").expect("Read 1 failed");
        assert_eq!(content1, raw_data1);

        // Test compressed entry
        let content2 = archive.read_decompressed_by_path("normal_4k.dds").expect("Read 2 failed");
        assert_eq!(content2, raw_data2);

        // Test streaming to writer
        let entry1 = archive.get_entry("diffuse_2k.dds").expect("Entry 1 missing").clone();
        let mut stream_sink = Vec::new();
        let bytes_written = archive.stream_entry_raw(&entry1, &mut stream_sink).expect("Stream failed");
        assert_eq!(bytes_written, raw_data1.len());
        assert_eq!(stream_sink, raw_data1);
    }

    #[test]
    fn test_resource_header_is_built_from_toc_flags() {
        let entry = RpfResourceFileEntry {
            name: "adder.yft".into(),
            name_offset: 0,
            file_offset: 0,
            file_size: 0,
            system_flags: 0xA01612A3,
            graphics_flags: 0x20000000,
            virtual_path: "adder.yft".into(),
        };

        let header = entry.rsc7_header();
        assert_eq!(header.magic, RSC7_MAGIC);
        assert_eq!(header.version, RSC7_VERSION_FRAGMENT);
        assert_eq!(header.system_flags, 0xA01612A3);
        assert_eq!(header.graphics_flags, 0x20000000);

        let unknown_extension = RpfResourceFileEntry {
            name: "clip.bin".into(),
            ..entry
        };
        assert_eq!(unknown_extension.rsc7_header().version, 0);
    }

    /// RPF-IO F9: only a real extension may synthesize an RSC7 version. A
    /// dot-less name, a trailing dot and a dot-prefixed name all used to be
    /// mapped to whatever followed the split, so `"ydr"` and `".ytd"` claimed a
    /// drawable/texture-dictionary version for a name that carries none.
    #[test]
    fn test_version_synthesis_requires_a_real_extension() {
        assert_eq!(resource_version_from_name("adder.yft"), RSC7_VERSION_FRAGMENT);
        assert_eq!(resource_version_from_name("ADD.ydr"), RSC7_VERSION_DRAWABLE);
        assert_eq!(resource_version_from_name("veh.ydd"), RSC7_VERSION_DRAWABLE_DICT);
        assert_eq!(resource_version_from_name("txd.ytd"), RSC7_VERSION_TEXTURE_DICT);
        assert_eq!(resource_version_from_name("bnd.ybn"), RSC7_VERSION_BOUNDS);

        // No extension at all: the name itself is not an extension.
        for name in ["ydr", "ytd", "a/b/adder.yft.bak", "clip.bin", ""] {
            assert_eq!(
                resource_version_from_name(name),
                0,
                "{name:?} must not synthesize a version"
            );
        }
        // Empty stem or empty extension: the dot is part of the name.
        for name in [".ytd", "clip.", ".", "a/.yft"] {
            assert_eq!(
                resource_version_from_name(name),
                0,
                "{name:?} has no extension, only a dot in the name"
            );
        }
    }

    #[test]
    fn test_synthetic_resource_rpf_decodes_to_page_aligned_image() {
        let image: Vec<u8> = (0..8 * 1024).map(|i| (i % 251) as u8).collect();
        let archive_bytes = create_synthetic_resource_rpf(&[SyntheticResourceEntry {
            name: "va_test.ycd",
            system_flags: 0x20020000,
            graphics_flags: 0xE0000000,
            image: &image,
        }]);

        let mut archive =
            RpfArchive::from_bytes(archive_bytes).expect("Failed to parse synthetic resource RPF");
        assert_eq!(archive.total_files(), 1);
        assert_eq!(archive.encryption(), RpfEncryption::Open);

        let decoded = archive
            .read_resource_image_by_path("va_test.ycd")
            .expect("Failed to decode resource entry");
        assert_eq!(decoded.image, image);
        assert_eq!(decoded.image.len() % RAGE_PAGE_SIZE, 0);
        assert_eq!(decoded.header.magic, RSC7_MAGIC);
        assert_eq!(decoded.header.system_flags, 0x20020000);
        assert_eq!(decoded.header.graphics_flags, 0xE0000000);

        // The generic decompressed reader now returns the image itself for
        // resource entries instead of the raw stored chunk.
        let decompressed = archive
            .read_decompressed_by_path("va_test.ycd")
            .expect("Failed to read decompressed resource");
        assert_eq!(decompressed, image);
    }

    #[test]
    fn test_resource_entry_with_zero_flags_is_rejected() {
        let image = vec![0u8; RAGE_PAGE_SIZE];
        let bytes = create_synthetic_resource_rpf(&[SyntheticResourceEntry {
            name: "zero.ycd",
            system_flags: 0,
            graphics_flags: 0,
            image: &image,
        }]);
        let mut archive = RpfArchive::from_bytes(bytes).expect("Failed to parse synthetic RPF");

        let err = archive
            .read_resource_image_by_path("zero.ycd")
            .expect_err("zero flag words must be rejected");
        assert!(matches!(err, RpfError::Resource(RageError::Malformed(_))));
    }

    #[test]
    fn test_truncated_resource_payload_is_a_typed_error() {
        let image = vec![0u8; RAGE_PAGE_SIZE];
        let mut bytes = create_synthetic_resource_rpf(&[SyntheticResourceEntry {
            name: "trunc.ycd",
            system_flags: 0x20020000,
            graphics_flags: 0xE0000000,
            image: &image,
        }]);
        // Entry 1 starts at byte 32; its 24-bit on-disk size is at bytes 2..5.
        // Shrink it below the 16-byte in-archive prefix.
        bytes[34] = 8;
        bytes[35] = 0;
        bytes[36] = 0;

        let mut archive = RpfArchive::from_bytes(bytes).expect("Failed to parse synthetic RPF");
        let err = archive
            .read_resource_image_by_path("trunc.ycd")
            .expect_err("truncated payload must be rejected");
        assert!(matches!(
            err,
            RpfError::Resource(RageError::Truncated {
                need: RSC7_HEADER_SIZE,
                have: 8
            })
        ));
    }

    #[test]
    fn test_corrupt_resource_payload_is_a_typed_error() {
        let image = vec![0u8; RAGE_PAGE_SIZE];
        let mut bytes = create_synthetic_resource_rpf(&[SyntheticResourceEntry {
            name: "corrupt.ycd",
            system_flags: 0x20020000,
            graphics_flags: 0xE0000000,
            image: &image,
        }]);
        let payload = first_resource_payload_offset(&bytes);
        for byte in &mut bytes[payload + RSC7_HEADER_SIZE..payload + RSC7_HEADER_SIZE + 32] {
            *byte = 0xFF;
        }

        let mut archive = RpfArchive::from_bytes(bytes).expect("Failed to parse synthetic RPF");
        let err = archive
            .read_resource_image_by_path("corrupt.ycd")
            .expect_err("corrupt DEFLATE body must be rejected");
        assert!(matches!(err, RpfError::Resource(RageError::Inflate(_))));
    }

    #[test]
    fn test_resource_decompression_bomb_is_capped() {
        // 1 MiB of zeros compresses to a few hundred bytes.
        let image = vec![0u8; 1024 * 1024];
        let bytes = create_synthetic_resource_rpf(&[SyntheticResourceEntry {
            name: "bomb.ycd",
            system_flags: 0x20040000,
            graphics_flags: 0xE0000000,
            image: &image,
        }]);
        let mut archive = RpfArchive::from_bytes(bytes).expect("Failed to parse synthetic RPF");
        let entry = match archive.get_entry("bomb.ycd").expect("entry missing").clone() {
            RpfEntry::ResourceFile(res) => res,
            other => panic!("expected a resource entry, got {other:?}"),
        };

        let err = archive
            .read_resource_image_with_limit(&entry, RAGE_PAGE_SIZE)
            .expect_err("decompression bomb must be capped");
        assert!(matches!(
            err,
            RpfError::Resource(RageError::TooLarge {
                limit: RAGE_PAGE_SIZE
            })
        ));
    }

    #[test]
    fn test_resource_read_rejects_encrypted_archive() {
        for encryption_word in [0x0FEFFFFF_u32, 0x0FFFFFFF, 0xDEAD_BEEF] {
            let bytes = synthetic_resource_archive(encryption_word);
            let mut archive =
                RpfArchive::from_bytes(bytes).expect("TOC is plaintext in this synthetic archive");
            let expected = archive.encryption();
            assert!(!expected.is_unencrypted());

            let err = archive
                .read_resource_image_by_path("va_test.ycd")
                .expect_err("encrypted archive must be rejected");
            match err {
                RpfError::UnsupportedEncryption(enc) => assert_eq!(enc, expected),
                other => panic!("expected UnsupportedEncryption, got {other:?}"),
            }

            // The encryption check runs before the lookup, so even an
            // unresolvable path reports the real blocker.
            let err = archive
                .read_resource_image_by_path("does_not_exist.ycd")
                .expect_err("encrypted archive must be rejected before lookup");
            assert!(matches!(err, RpfError::UnsupportedEncryption(_)));
        }
    }

    #[test]
    fn test_local_gta5_rpf_inspection_if_available() {
        let gta5_rpf_path = Path::new(r"D:\Games\Grand Theft Auto V\mods\x64e.rpf");
        if !gta5_rpf_path.exists() {
            println!("GTA 5 x64e.rpf not found, skipping.");
            return;
        }

        let archive = RpfArchive::open(gta5_rpf_path).expect("Failed to open local GTA 5 x64e.rpf");
        println!(
            "Local GTA 5 x64e.rpf verified: {} files, {} folders, encryption={:?}",
            archive.total_files(),
            archive.total_directories(),
            archive.encryption()
        );
        assert!(archive.total_files() > 10);
        let entry = archive.get_entry("levels/gta5/vehicles.rpf");
        assert!(entry.is_some());
        let mut archive_mut = archive;
        let veh_bytes = archive_mut
            .read_decompressed_by_path("levels/gta5/vehicles.rpf")
            .expect("Failed to read vehicles.rpf");
        let mut inner_archive =
            RpfArchive::from_bytes(veh_bytes).expect("Failed to parse inner vehicles.rpf");
        assert_eq!(inner_archive.total_files(), 1118);

        if !inner_archive.encryption().is_unencrypted() {
            println!("inner vehicles.rpf is encrypted, skipping resource decode.");
            return;
        }

        // RPF-resident resources decode to page-aligned images; their header
        // flags come from the TOC entry.
        let clips: Vec<RpfResourceFileEntry> = inner_archive
            .entries()
            .iter()
            .filter_map(|entry| match entry {
                RpfEntry::ResourceFile(res)
                    if res.name.to_ascii_lowercase().ends_with(".ycd") =>
                {
                    Some(res.clone())
                }
                _ => None,
            })
            .take(3)
            .collect();
        assert!(!clips.is_empty(), "vehicles.rpf should contain .ycd resources");
        for clip in &clips {
            let image = inner_archive
                .read_resource_image(clip)
                .expect("Failed to decode RPF-resident .ycd");
            assert_eq!(image.image.len() % RAGE_PAGE_SIZE, 0);
            assert_eq!(image.header.system_flags, clip.system_flags);
            assert_eq!(image.header.graphics_flags, clip.graphics_flags);
        }

        // The same asset also exists loose in the repository: both paths must
        // produce the identical image.
        let Some(loose_path) = repo_asset("game/assets/extracted/vehicles_loose/policeold1.yft")
        else {
            println!("loose policeold1.yft not found, skipping byte comparison.");
            return;
        };
        let loose_bytes = std::fs::read(&loose_path).expect("Failed to read loose policeold1.yft");
        let loose = RageImage::decode(&loose_bytes).expect("Failed to decode loose policeold1.yft");
        let entry = inner_archive
            .get_entry("policeold1.yft")
            .expect("policeold1.yft missing from vehicles.rpf")
            .clone();
        let RpfEntry::ResourceFile(res) = entry else {
            panic!("policeold1.yft is expected to be a resource entry");
        };
        let resident = inner_archive
            .read_resource_image(&res)
            .expect("Failed to decode RPF-resident policeold1.yft");

        assert_eq!(resident.image.len() % RAGE_PAGE_SIZE, 0);
        assert_eq!(resident.header.system_flags, loose.header.system_flags);
        assert_eq!(resident.header.graphics_flags, loose.header.graphics_flags);
        assert_eq!(resident.header.version, loose.header.version);
        assert_eq!(resident.image, loose.image);
    }

    #[test]
    fn test_toc_claims_are_validated_before_allocation() {
        for (entry_count, names_length) in [(10_000_000u32, 1_048_576u32), (u32::MAX, 0)] {
            let mut bytes = Vec::new();
            bytes.extend_from_slice(&RPF7_MAGIC.to_le_bytes());
            bytes.extend_from_slice(&entry_count.to_le_bytes());
            bytes.extend_from_slice(&names_length.to_le_bytes());
            bytes.extend_from_slice(&RPF7_OPEN_ENCRYPTION.to_le_bytes());

            let error = match RpfArchive::from_bytes(bytes) {
                Ok(_) => panic!("a 16-byte file cannot back a huge TOC claim"),
                Err(error) => error,
            };
            let RpfError::InvalidTOC(reason) = &error else {
                panic!("{error:?}");
            };
            // The claim check must fire, not a later read or reserve: a refused
            // TOC is a typed error about the declared extents ("header claims
            // N TOC bytes but only M follow"), and the entry-slot reserve is
            // only reachable once the claim is coherent.
            assert!(
                reason.starts_with("header claims"),
                "the claim check must reject the extents before any read or reserve: {reason}"
            );
        }
    }

    #[test]
    fn test_directory_cycle_is_guarded() {
        // Two TOC entries: a root directory whose range includes itself, and
        // one file. Path reconstruction must terminate and still reach the file.
        let mut names = Vec::new();
        names.push(0u8); // root ""
        names.extend_from_slice(b"file.bin\0");

        let mut bytes = Vec::new();
        bytes.extend_from_slice(&RPF7_MAGIC.to_le_bytes());
        bytes.extend_from_slice(&2u32.to_le_bytes());
        bytes.extend_from_slice(&(names.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&RPF7_OPEN_ENCRYPTION.to_le_bytes());
        // Entry 0: root directory, range 0..2 (includes itself).
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&RPF7_DIRECTORY_IDENT.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&2u32.to_le_bytes());
        // Entry 1: binary file "file.bin" at names offset 1, zero size.
        bytes.extend_from_slice(&1u64.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&names);

        let archive = RpfArchive::from_bytes(bytes).expect("cyclic TOC still terminates");
        assert_eq!(archive.total_files(), 1);
        assert!(archive.get_entry("file.bin").is_some());
    }

    #[test]
    fn test_path_lookup_is_case_and_separator_insensitive() {
        let archive_bytes =
            create_synthetic_rpf(&[("Textures/Diffuse_2K.DDS", b"payload", false)]);
        let mut archive = RpfArchive::from_bytes(archive_bytes).expect("synthetic RPF parses");

        for path in [
            "Textures/Diffuse_2K.DDS",
            "textures/diffuse_2k.dds",
            "TEXTURES\\DIFFUSE_2K.DDS",
            "textures\\diffuse_2k.dds",
        ] {
            assert!(archive.get_entry(path).is_some(), "lookup failed for {path}");
            assert_eq!(
                archive.read_raw_by_path(path).expect("read by path"),
                b"payload"
            );
        }
        assert!(archive.get_entry("textures/missing.dds").is_none());
    }

    #[test]
    fn test_zlib_header_sniff_selects_inflater() {
        assert!(has_zlib_header(&[0x78, 0x9C])); // zlib default compression
        assert!(has_zlib_header(&[0x78, 0x01])); // zlib fastest
        assert!(!has_zlib_header(&[0x78, 0x9D])); // bad FCHECK
        assert!(!has_zlib_header(&[0x77, 0x9C])); // not DEFLATE
        assert!(!has_zlib_header(&[0x88, 0x1C])); // CINFO = 8, window > 32 KiB
        assert!(!has_zlib_header(&[0x78, 0xBB])); // FDICT set, needs a dictionary
        assert!(!has_zlib_header(&[]));
        assert!(!has_zlib_header(&[0x78]));

        let data: Vec<u8> = (0..4096).map(|i| (i * 7 % 251) as u8).collect();
        let zlib = miniz_oxide::deflate::compress_to_vec_zlib(&data, 6);
        let raw = miniz_oxide::deflate::compress_to_vec(&data, 6);
        assert!(!has_zlib_header(&raw), "canonical raw DEFLATE must not sniff as zlib");
        assert_eq!(inflate_binary(&zlib, data.len()).expect("zlib inflates"), data);
        assert_eq!(inflate_binary(&raw, data.len()).expect("raw inflates"), data);

        // Community tools sometimes prefix raw DEFLATE with a zlib-looking
        // header but no Adler-32; the fallback must strip that prefix.
        let mut prefixed = vec![0x78, 0x9C];
        prefixed.extend_from_slice(&raw);
        assert_eq!(
            inflate_binary(&prefixed, data.len()).expect("header-prefixed raw inflates"),
            data
        );

        // The cap is enforced on every fallback attempt.
        let err = inflate_binary(&zlib, 16).expect_err("oversized output must be capped");
        assert!(matches!(err, RpfError::DecompressionFailed(_)), "{err:?}");
    }

    #[test]
    fn test_open_reads_through_buffered_file() {
        let path = std::env::temp_dir().join(format!(
            "ow_asset_rpf_open_{}.rpf",
            std::process::id()
        ));
        let bytes = create_synthetic_rpf(&[("buffered.bin", b"buffered payload", true)]);
        std::fs::write(&path, bytes).expect("write temporary archive");

        let mut archive = RpfArchive::open(&path).expect("open buffered archive");
        assert_eq!(archive.total_files(), 1);
        assert_eq!(
            archive
                .read_decompressed_by_path("BUFFERED.BIN")
                .expect("read through the buffered file"),
            b"buffered payload"
        );
        drop(archive);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn test_hash_collision_never_aliases_another_entry() {
        let archive_bytes = create_synthetic_rpf(&[("real.bin", b"real", false)]);
        let mut archive = RpfArchive::from_bytes(archive_bytes).expect("synthetic RPF parses");
        let real_index = archive.path_map[&path_hash("real.bin")][0];
        // Force a collision: "other.bin" now maps to the "real.bin" slot.
        archive.path_map.insert(path_hash("other.bin"), vec![real_index]);

        assert!(archive.get_entry("other.bin").is_none());
        assert!(archive.get_entry("real.bin").is_some());
    }

    #[test]
    fn test_collision_bucket_recovers_the_victim() {
        let archive_bytes =
            create_synthetic_rpf(&[("real.bin", b"real", false), ("other.bin", b"other", false)]);
        let mut archive = RpfArchive::from_bytes(archive_bytes).expect("synthetic RPF parses");
        let real = archive.path_map[&path_hash("real.bin")][0];
        let other = archive.path_map[&path_hash("other.bin")][0];
        // Simulate a collision where the victim was pushed behind another
        // entry: the bucket must still resolve each path to its own entry.
        archive.path_map.insert(path_hash("real.bin"), vec![other, real]);

        assert_eq!(archive.get_entry("real.bin").map(RpfEntry::name), Some("real.bin"));
        assert_eq!(archive.get_entry("other.bin").map(RpfEntry::name), Some("other.bin"));
    }

    #[test]
    fn test_binary_inflate_is_bounded_by_toc_size() {
        let data = vec![0x41u8; 64 * 1024];
        let mut bytes = create_synthetic_rpf(&[("bomb.bin", &data, true)]);
        // Entry 1's `w2` is its uncompressed size: claim 16 bytes for a 64 KiB
        // output, which must be a typed error instead of an unbounded inflate.
        set_toc_word(&mut bytes, 1, 2, 16);
        let mut archive = RpfArchive::from_bytes(bytes).expect("synthetic RPF parses");
        let err = archive
            .read_decompressed_by_path("bomb.bin")
            .expect_err("TOC size must cap the output");
        assert!(matches!(err, RpfError::DecompressionFailed(_)), "{err:?}");

        // With the true size the same entry decodes through both binary APIs.
        let mut bytes = create_synthetic_rpf(&[("bomb.bin", &data, true)]);
        set_toc_word(&mut bytes, 1, 2, data.len() as u32);
        let mut archive = RpfArchive::from_bytes(bytes).expect("synthetic RPF parses");
        assert_eq!(
            archive.read_decompressed_by_path("bomb.bin").expect("bounded inflate"),
            data
        );
        let entry = archive.get_entry("bomb.bin").expect("entry").clone();
        assert_eq!(
            archive.read_entry_decompressed(&entry).expect("bounded inflate by entry"),
            data
        );
    }

    #[test]
    fn test_binary_entry_encryption_is_rejected() {
        // Archive-level encryption word: the binary path must reject it too.
        let mut bytes = create_synthetic_rpf(&[("plain.bin", b"secret-plain", false)]);
        bytes[12..16].copy_from_slice(&0x0FEFFFFFu32.to_le_bytes());
        let mut archive =
            RpfArchive::from_bytes(bytes).expect("TOC is plaintext in this synthetic archive");
        let err = archive
            .read_decompressed_by_path("plain.bin")
            .expect_err("encrypted archive must be rejected");
        assert!(matches!(err, RpfError::UnsupportedEncryption(_)), "{err:?}");

        // Per-entry encryption flag inside an OPEN archive.
        let compressed = vec![0x42u8; 8 * 1024];
        let mut bytes = create_synthetic_rpf(&[
            ("plain.bin", b"secret-plain", false),
            ("packed.bin", &compressed, true),
        ]);
        set_toc_word(&mut bytes, 1, 3, 1);
        set_toc_word(&mut bytes, 2, 3, 1);
        let mut archive = RpfArchive::from_bytes(bytes).expect("synthetic RPF parses");
        for name in ["plain.bin", "packed.bin"] {
            let err = archive
                .read_decompressed_by_path(name)
                .expect_err("encrypted entry must be rejected");
            assert!(matches!(err, RpfError::EncryptedEntry(_)), "{name}: {err:?}");
        }
    }

    #[test]
    fn test_payload_extent_is_validated_before_allocation() {
        // A binary entry claiming ~4 GiB must fail before `vec![0; size]`.
        let mut bytes = create_synthetic_rpf(&[("huge.bin", b"tiny", false)]);
        set_toc_word(&mut bytes, 1, 2, u32::MAX);
        let mut archive = RpfArchive::from_bytes(bytes).expect("synthetic RPF parses");
        let err = archive
            .read_raw_by_path("huge.bin")
            .expect_err("oversized payload must be rejected");
        assert!(matches!(err, RpfError::InvalidTOC(_)), "{err:?}");

        // An offset past the end of the stream is rejected the same way.
        let mut bytes = create_synthetic_rpf(&[("far.bin", b"tiny", false)]);
        let mut word = u64::from_le_bytes(bytes[32..40].try_into().unwrap());
        word = (word & 0x0000_00FF_FFFF_FFFF) | (0x00FF_FFFFu64 << 40);
        bytes[32..40].copy_from_slice(&word.to_le_bytes());
        let mut archive = RpfArchive::from_bytes(bytes).expect("synthetic RPF parses");
        let err = archive
            .read_raw_by_path("far.bin")
            .expect_err("out-of-stream offset must be rejected");
        assert!(matches!(err, RpfError::InvalidTOC(_)), "{err:?}");

        // A resource whose stored size runs past EOF is a typed TOC error,
        // not a 16 MiB allocation followed by UnexpectedEof.
        let image = vec![0u8; RAGE_PAGE_SIZE];
        let mut bytes = create_synthetic_resource_rpf(&[SyntheticResourceEntry {
            name: "past.ycd",
            system_flags: 0x20020000,
            graphics_flags: 0xE0000000,
            image: &image,
        }]);
        bytes[34] = 0xFF;
        bytes[35] = 0xFF;
        bytes[36] = 0x0F;
        let mut archive = RpfArchive::from_bytes(bytes).expect("synthetic RPF parses");
        let err = archive
            .read_resource_image_by_path("past.ycd")
            .expect_err("out-of-stream resource must be rejected");
        assert!(matches!(err, RpfError::InvalidTOC(_)), "{err:?}");
    }

    #[test]
    fn test_resource_entry_offset_overflow_is_a_typed_error() {
        // `read_resource_image` takes a caller-built entry: an offset near
        // u64::MAX must be a typed TOC error, not an addition overflow panic.
        let bytes = create_synthetic_rpf(&[("a.bin", b"x", false)]);
        let mut archive = RpfArchive::from_bytes(bytes).expect("synthetic RPF parses");
        let entry = RpfResourceFileEntry {
            name: "overflow.ycd".into(),
            name_offset: 0,
            file_offset: u64::MAX,
            file_size: 32,
            system_flags: 0x20020000,
            graphics_flags: 0xE0000000,
            virtual_path: "overflow.ycd".into(),
        };
        let err = archive
            .read_resource_image(&entry)
            .expect_err("overflowing offset must be rejected");
        assert!(matches!(err, RpfError::InvalidTOC(_)), "{err:?}");
    }

    #[test]
    fn test_sequential_entry_reads_do_not_reseek() {
        let bytes =
            create_synthetic_rpf(&[("a.bin", b"first", false), ("b.bin", b"second", false)]);
        let seeks = std::rc::Rc::new(std::cell::Cell::new(0));
        let reads = std::rc::Rc::new(std::cell::Cell::new(0));
        let reader = CountingReader {
            inner: Cursor::new(bytes),
            seeks: seeks.clone(),
            reads: reads.clone(),
        };
        let mut archive = RpfArchive::from_reader(reader).expect("counting archive parses");

        assert_eq!(archive.read_raw_by_path("a.bin").expect("read a"), b"first");
        seeks.set(0);
        reads.set(0);
        assert_eq!(archive.read_raw_by_path("b.bin").expect("read b"), b"second");
        assert_eq!(seeks.get(), 0, "a contiguous read must not seek");
        assert_eq!(reads.get(), 2, "one skip plus one payload read");
    }

    #[test]
    fn test_io_failure_does_not_shift_the_next_read() {
        // Binary payload: the first read fails after two bytes were consumed.
        let bytes = create_synthetic_rpf(&[("a.bin", b"payload", false)]);
        let word = u64::from_le_bytes(bytes[32..40].try_into().unwrap());
        let payload_offset = ((word >> 40) & 0xFF_FFFF) * RPF7_SECTOR_SIZE;
        let reader = FailOnceReader {
            inner: Cursor::new(bytes),
            fail_at: payload_offset + 2,
            failed: false,
        };
        let mut archive = RpfArchive::from_reader(reader).expect("archive parses");
        let err = archive
            .read_raw_by_path("a.bin")
            .expect_err("injected read failure");
        assert!(matches!(err, RpfError::Io(_)), "{err:?}");
        // A stale `pos` would make this read start at payload_offset + 2.
        assert_eq!(
            archive.read_raw_by_path("a.bin").expect("second read"),
            b"payload"
        );

        // Resource payload: same failure shape inside the DEFLATE body read.
        let image = vec![0x5Au8; 2 * RAGE_PAGE_SIZE];
        let bytes = create_synthetic_resource_rpf(&[SyntheticResourceEntry {
            name: "va_test.ycd",
            system_flags: 0x20020000,
            graphics_flags: 0xE0000000,
            image: &image,
        }]);
        let body_offset = first_resource_payload_offset(&bytes) + RSC7_HEADER_SIZE;
        let reader = FailOnceReader {
            inner: Cursor::new(bytes),
            fail_at: body_offset as u64 + 2,
            failed: false,
        };
        let mut archive = RpfArchive::from_reader(reader).expect("archive parses");
        let err = archive
            .read_resource_image_by_path("va_test.ycd")
            .expect_err("injected read failure");
        assert!(matches!(err, RpfError::Io(_)), "{err:?}");
        assert_eq!(
            archive
                .read_resource_image_by_path("va_test.ycd")
                .expect("second read resyncs")
                .image,
            image
        );
    }

    #[test]
    fn test_stream_write_failure_does_not_shift_the_next_read() {
        let data = vec![0x7Eu8; 128 * 1024];
        let bytes = create_synthetic_rpf(&[("big.bin", &data, false)]);
        let mut archive = RpfArchive::from_bytes(bytes).expect("archive parses");
        let entry = archive.get_entry("big.bin").expect("entry").clone();

        let err = archive
            .stream_entry_raw(&entry, &mut FailingWriter)
            .expect_err("injected write failure");
        assert!(matches!(err, RpfError::Io(_)), "{err:?}");
        // One chunk was consumed from the reader before the write failed.
        assert_eq!(archive.read_raw_by_path("big.bin").expect("read after failure"), data);
    }

    #[test]
    fn test_nested_lookup_normalizes_segments_and_unicode_case() {
        let archive = RpfArchive::from_bytes(nested_archive()).expect("nested archive parses");
        assert_eq!(archive.total_files(), 2);
        assert_eq!(archive.total_directories(), 2);

        for path in [
            "Textures/Diffuse_2K.DDS",
            "textures/diffuse_2k.dds",
            "TEXTURES\\DIFFUSE_2K.DDS",
            "/textures/diffuse_2k.dds",
            "textures/diffuse_2k.dds/",
            "textures//diffuse_2k.dds",
            "./textures/diffuse_2k.dds",
            "textures/./diffuse_2k.dds",
            "textures/../textures/diffuse_2k.dds",
            "\\textures\\diffuse_2k.dds",
            "textures\\diffuse_2k.dds\\",
            "textures\\/diffuse_2k.dds",
        ] {
            assert!(archive.get_entry(path).is_some(), "lookup failed for {path}");
        }
        for path in ["Textures/ÄRGER.dds", "textures/ärger.dds"] {
            assert!(archive.get_entry(path).is_some(), "lookup failed for {path}");
        }
    }

    #[test]
    fn test_non_directory_root_is_rejected() {
        let mut names = vec![0u8];
        names.extend_from_slice(b"file.bin\0");

        let mut bytes = Vec::new();
        bytes.extend_from_slice(&RPF7_MAGIC.to_le_bytes());
        bytes.extend_from_slice(&1u32.to_le_bytes()); // entry 0 only
        bytes.extend_from_slice(&(names.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&RPF7_OPEN_ENCRYPTION.to_le_bytes());
        // Entry 0 is a binary file instead of the root directory.
        bytes.extend_from_slice(&1u64.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&names);

        let error = match RpfArchive::from_bytes(bytes) {
            Ok(_) => panic!("a non-directory root must be rejected"),
            Err(error) => error,
        };
        assert!(matches!(error, RpfError::InvalidTOC(_)), "{error:?}");
    }

    #[test]
    fn test_ciphertext_root_of_an_encrypted_archive_reports_encryption() {
        let mut bytes = create_synthetic_rpf(&[("a.bin", b"payload", false)]);
        // An NG archive stores ciphertext TOC entries, so entry 0 carries no
        // directory marker. The reader must name the real blocker (the
        // encryption) instead of a misleading "root is not a directory".
        bytes[20..24].copy_from_slice(&0u32.to_le_bytes()); // root w1
        bytes[12..16].copy_from_slice(&0x0FEFFFFFu32.to_le_bytes());

        let error = match RpfArchive::from_bytes(bytes) {
            Ok(_) => panic!("an encrypted archive with a ciphertext root must be rejected"),
            Err(error) => error,
        };
        assert!(
            matches!(error, RpfError::UnsupportedEncryption(RpfEncryption::Aes)),
            "{error:?}"
        );
    }

    #[test]
    fn test_orphan_entries_are_not_addressable() {
        // The root range covers entry 1 only; entry 2 is outside every
        // directory range. It has no virtual path, so no query - not even the
        // fully-normalized empty path - may resolve to it, and it must not be
        // counted as a file.
        let mut names = vec![0u8];
        names.extend_from_slice(b"kept.bin\0");
        names.extend_from_slice(b"orphan.bin\0");
        let orphan_name = names.len() - b"orphan.bin\0".len();

        let mut bytes = Vec::new();
        bytes.extend_from_slice(&RPF7_MAGIC.to_le_bytes());
        bytes.extend_from_slice(&3u32.to_le_bytes());
        bytes.extend_from_slice(&(names.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&RPF7_OPEN_ENCRYPTION.to_le_bytes());
        // Entry 0: root directory, range 1..1 (entry 1 only).
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&RPF7_DIRECTORY_IDENT.to_le_bytes());
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&1u32.to_le_bytes());
        // Entry 1: kept file.
        bytes.extend_from_slice(&1u64.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        // Entry 2: orphan file.
        bytes.extend_from_slice(&(orphan_name as u64).to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&names);

        let archive = RpfArchive::from_bytes(bytes).expect("orphan TOC parses");
        assert_eq!(archive.total_files(), 1, "the orphan is not addressable");
        for query in ["", "/", ".", "./", "/."] {
            assert!(
                archive.get_entry(query).is_none(),
                "{query:?} must not reach the orphan"
            );
        }
        assert!(archive.get_entry("kept.bin").is_some());
    }

    #[test]
    fn test_duplicate_paths_are_first_wins() {
        let bytes = create_synthetic_rpf(&[("A.bin", b"first", false), ("a.bin", b"second", false)]);
        let mut archive = RpfArchive::from_bytes(bytes).expect("synthetic RPF parses");

        assert_eq!(archive.total_files(), 1, "the shadowed duplicate is not addressable");
        assert_eq!(archive.get_entry("a.bin").map(RpfEntry::name), Some("A.bin"));
        assert_eq!(archive.read_raw_by_path("a.bin").expect("reads first"), b"first");
    }

    #[test]
    fn test_ng_header_word_over_a_plaintext_toc_still_parses() {
        // A mod or synthetic archive can carry the NG encryption word while
        // its TOC and entries are plaintext. The header word alone must not
        // make the archive unreadable as a listing; reads still reject it.
        let mut bytes = create_synthetic_rpf(&[
            ("plain.bin", b"plain payload", false),
            ("packed.bin", b"packed payload", true),
        ]);
        bytes[12..16].copy_from_slice(&0x0FEFFFFFu32.to_le_bytes());

        let mut archive = RpfArchive::from_bytes(bytes)
            .expect("a structurally plaintext TOC parses even under the NG word");
        assert_eq!(archive.encryption(), RpfEncryption::Aes);
        assert_eq!(archive.total_files(), 2);
        assert!(archive.get_entry("plain.bin").is_some());
        assert!(archive.get_entry("packed.bin").is_some());

        let err = archive
            .read_decompressed_by_path("plain.bin")
            .expect_err("payload reads stay rejected under the NG word");
        assert!(
            matches!(err, RpfError::UnsupportedEncryption(RpfEncryption::Aes)),
            "{err:?}"
        );
    }

    #[test]
    fn test_ng_archive_with_a_directory_ident_ciphertext_root_is_rejected_as_encrypted() {
        // Ciphertext TOC whose root word happens to equal the directory ident:
        // the root-directory heuristic alone cannot classify it, so the TOC
        // shape must. Its range words are garbage, so it is not a plaintext TOC.
        let mut bytes = create_synthetic_rpf(&[("a.bin", b"payload", false)]);
        bytes[12..16].copy_from_slice(&0x0FEFFFFFu32.to_le_bytes());
        bytes[20..24].copy_from_slice(&RPF7_DIRECTORY_IDENT.to_le_bytes());
        bytes[24..28].copy_from_slice(&0xDEAD_BEEFu32.to_le_bytes()); // start index
        bytes[28..32].copy_from_slice(&0x400u32.to_le_bytes()); // child count

        let error = match RpfArchive::from_bytes(bytes) {
            Ok(archive) => panic!(
                "ciphertext TOC must not parse, got {} fabricated entries",
                archive.entries().len()
            ),
            Err(error) => error,
        };
        assert!(
            matches!(error, RpfError::UnsupportedEncryption(RpfEncryption::Aes)),
            "{error:?}"
        );
    }

    #[test]
    fn test_ng_archive_with_an_empty_toc_is_rejected_as_encrypted() {
        // No TOC at all: nothing can be read as plaintext, so the honest
        // diagnosis is the encryption instead of an empty Ok archive.
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&RPF7_MAGIC.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&0x0FEFFFFFu32.to_le_bytes());

        let error = match RpfArchive::from_bytes(bytes) {
            Ok(archive) => panic!(
                "an NG archive with no TOC must not parse, got {} entries",
                archive.entries().len()
            ),
            Err(error) => error,
        };
        assert!(
            matches!(error, RpfError::UnsupportedEncryption(RpfEncryption::Aes)),
            "{error:?}"
        );
    }

    #[test]
    fn test_ng_archive_with_ciphertext_name_offsets_is_rejected_as_encrypted() {
        // Root looks like a plausible empty directory, but the child's name
        // offset points past the name table like ciphertext does.
        let mut bytes = create_synthetic_rpf(&[("a.bin", b"payload", false)]);
        bytes[12..16].copy_from_slice(&0x0FEFFFFFu32.to_le_bytes());
        set_toc_word(&mut bytes, 1, 0, 0xFFFF); // child name offset

        let error = match RpfArchive::from_bytes(bytes) {
            Ok(archive) => panic!(
                "ciphertext name offsets must not parse, got {} fabricated entries",
                archive.entries().len()
            ),
            Err(error) => error,
        };
        assert!(
            matches!(error, RpfError::UnsupportedEncryption(RpfEncryption::Aes)),
            "{error:?}"
        );
    }

    // -----------------------------------------------------------------------
    // Deterministic hostile-input sweep (rpf-fuzz)
    // -----------------------------------------------------------------------
    //
    // `RpfArchive` parses untrusted bytes: TOC counts, offsets and extents are
    // attacker-controlled, directory ranges may overlap, cycle or point outside
    // the TOC, and payloads may claim encryption or compression. This is a
    // normal `#[test]`, not a `cargo-fuzz` target, following
    // `crates/net/tests/fuzz_decoders.rs`: the corpus is generated from valid
    // seeds with a fixed xorshift seed, so every failure is reproducible byte
    // for byte and the sweep needs no new dependency.
    //
    // Per case the sweep asserts:
    // - no panic (caught and reported with the exact input),
    // - bounded work: bytes read are a linear function of the input length
    //   (a whole-sweep watchdog turns a loop into a failure, not a stuck
    //   suite),
    // - bounded allocation: peak heap use is a constant multiple of the input
    //   length (thread-local meter, so parallel tests cannot pollute it),
    // - typed rejects: an in-memory archive never reports `RpfError::Io` after
    //   its header was read, and a rejected read is always an `RpfError`
    //   variant, never a panic or a silently truncated success.

    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;
    use std::sync::mpsc;
    use std::time::Duration;

    /// Allocator that tracks live heap bytes and their peak per thread.
    struct PeakAllocator;

    thread_local! {
        static LIVE_BYTES: Cell<usize> = const { Cell::new(0) };
        static PEAK_BYTES: Cell<usize> = const { Cell::new(0) };
        static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
    }

    fn note_alloc(size: usize) {
        let _ = ALLOCATIONS.try_with(|count| count.set(count.get() + 1));
        let _ = LIVE_BYTES.try_with(|live| {
            let now = live.get() + size;
            live.set(now);
            let _ = PEAK_BYTES.try_with(|peak| peak.set(peak.get().max(now)));
        });
    }

    fn note_dealloc(size: usize) {
        let _ = LIVE_BYTES.try_with(|live| live.set(live.get().saturating_sub(size)));
    }

    unsafe impl GlobalAlloc for PeakAllocator {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            let pointer = System.alloc(layout);
            if !pointer.is_null() {
                note_alloc(layout.size());
            }
            pointer
        }

        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            let pointer = System.alloc_zeroed(layout);
            if !pointer.is_null() {
                note_alloc(layout.size());
            }
            pointer
        }

        unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            let new_pointer = System.realloc(pointer, layout, new_size);
            if !new_pointer.is_null() {
                note_dealloc(layout.size());
                note_alloc(new_size);
            }
            new_pointer
        }

        unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
            note_dealloc(layout.size());
            System.dealloc(pointer, layout);
        }
    }

    #[global_allocator]
    static PEAK_ALLOCATOR: PeakAllocator = PeakAllocator;

    /// Runs `work` and returns its value with the peak heap bytes it allocated
    /// on this thread above what was already live.
    fn measure_peak<T>(work: impl FnOnce() -> T) -> (T, usize) {
        let baseline = LIVE_BYTES.with(Cell::get);
        PEAK_BYTES.with(|peak| peak.set(baseline));
        let value = work();
        let peak = PEAK_BYTES.with(Cell::get);
        (value, peak.saturating_sub(baseline))
    }

    /// Runs `work` and returns its value with the number of heap allocations
    /// it made on this thread.
    fn measure_allocations<T>(work: impl FnOnce() -> T) -> (T, usize) {
        ALLOCATIONS.with(|count| count.set(0));
        let value = work();
        (value, ALLOCATIONS.with(Cell::get))
    }

    /// Metered in-memory archive source: counts the bytes read and seeks made
    /// so one case's work can be asserted against its input length.
    struct MeteredReader<'a> {
        inner: Cursor<&'a [u8]>,
        bytes_read: &'a Cell<u64>,
        seeks: &'a Cell<u64>,
    }

    impl Read for MeteredReader<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let read = self.inner.read(buf)?;
            self.bytes_read.set(self.bytes_read.get() + read as u64);
            Ok(read)
        }
    }

    impl Seek for MeteredReader<'_> {
        fn seek(&mut self, position: SeekFrom) -> std::io::Result<u64> {
            self.seeks.set(self.seeks.get() + 1);
            self.inner.seek(position)
        }
    }

    /// xorshift32 with a fixed seed: the corpus is identical on every run.
    struct Rng(u32);

    impl Rng {
        fn new(seed: u32) -> Self {
            Self(if seed == 0 { 0x9E37_79B9 } else { seed })
        }

        fn next_u32(&mut self) -> u32 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            self.0 = x;
            x
        }

        fn below(&mut self, bound: usize) -> usize {
            (self.next_u32() as usize) % bound.max(1)
        }

        fn byte(&mut self) -> u8 {
            (self.next_u32() >> 24) as u8
        }
    }

    /// Values on the parser's branch boundaries: zero and huge counts, the
    /// top bit that selects resource entries, the directory marker and the
    /// encryption words.
    const INTERESTING_WORDS: [u32; 13] = [
        0,
        1,
        2,
        0x10,
        0xFF,
        0xFFFF,
        0x7FFF_FFFF,
        0x8000_0000,
        0xFFFF_FFFF,
        RPF7_DIRECTORY_IDENT,
        0x0FEFFFFF,
        RPF7_OPEN_ENCRYPTION,
        RPF7_MAGIC,
    ];

    /// Hand-assembles an RPF7 container from raw TOC words and a name table.
    fn assemble_rpf(encryption: u32, names: &[u8], entries: &[[u32; 4]]) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(16 + entries.len() * 16 + names.len());
        bytes.extend_from_slice(&RPF7_MAGIC.to_le_bytes());
        bytes.extend_from_slice(&(entries.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&(names.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&encryption.to_le_bytes());
        for entry in entries {
            for word in entry {
                bytes.extend_from_slice(&word.to_le_bytes());
            }
        }
        bytes.extend_from_slice(names);
        bytes
    }

    /// Four TOC words of a binary-file entry.
    fn binary_entry(
        name_offset: u16,
        file_size: u32,
        sector: u32,
        uncompressed_size: u32,
        encrypted: u32,
    ) -> [u32; 4] {
        let packed = u64::from(name_offset)
            | (u64::from(file_size & 0x00FF_FFFF) << 16)
            | (u64::from(sector & 0x00FF_FFFF) << 40);
        [
            packed as u32,
            (packed >> 32) as u32,
            uncompressed_size,
            encrypted,
        ]
    }

    /// Four TOC words of a resource-file entry.
    fn resource_entry(
        name_offset: u16,
        file_size: u32,
        sector: u32,
        system_flags: u32,
        graphics_flags: u32,
    ) -> [u32; 4] {
        [
            u32::from(name_offset) | ((file_size & 0xFFFF) << 16),
            ((file_size >> 16) & 0xFF) | ((sector & 0x7F_FFFF) << 8),
            system_flags,
            graphics_flags,
        ]
    }

    /// Valid archives as seeds, plus the hostile TOC shapes the parser must
    /// survive. Every seed is also tried as every prefix.
    fn fuzz_seeds() -> Vec<Vec<u8>> {
        // The crate's own generators: raw, compressed and nested binary
        // entries, plus a resource entry with a real DEFLATE body.
        let mut seeds: Vec<Vec<u8>> = vec![
            create_synthetic_rpf(&[
                ("plain.bin", b"plain payload", false),
                ("packed.bin", &[0x42u8; 1536], true),
                ("Textures/Diffuse.DDS", b"dds", false),
            ]),
            create_synthetic_resource_rpf(&[SyntheticResourceEntry {
                name: "res.ycd",
                system_flags: 0x2002_0000,
                graphics_flags: 0xE000_0000,
                image: &(0..2 * RAGE_PAGE_SIZE).map(|i| (i % 251) as u8).collect::<Vec<u8>>(),
            }]),
            // Hand-assembled minimal archive: one empty root directory.
            assemble_rpf(RPF7_OPEN_ENCRYPTION, &[0], &[[0, RPF7_DIRECTORY_IDENT, 0, 0]]),
        ];

        // Root with one zero-length binary payload.
        let mut names = vec![0u8];
        names.extend_from_slice(b"a.bin\0");
        seeds.push(assemble_rpf(
            RPF7_OPEN_ENCRYPTION,
            &names,
            &[
                [0, RPF7_DIRECTORY_IDENT, 1, 1],
                binary_entry(1, 0, 0, 0, 0),
            ],
        ));

        // Root range includes itself (the pinned cycle shape) plus a file.
        let mut names = vec![0u8];
        names.extend_from_slice(b"file.bin\0");
        seeds.push(assemble_rpf(
            RPF7_OPEN_ENCRYPTION,
            &names,
            &[
                [0, RPF7_DIRECTORY_IDENT, 0, 2],
                binary_entry(1, 0, 0, 0, 0),
            ],
        ));

        // Two directories pointing at each other.
        let mut names = vec![0u8];
        names.extend_from_slice(b"dir\0");
        names.extend_from_slice(b"f.bin\0");
        seeds.push(assemble_rpf(
            RPF7_OPEN_ENCRYPTION,
            &names,
            &[
                [0, RPF7_DIRECTORY_IDENT, 1, 2],
                [1, RPF7_DIRECTORY_IDENT, 0, 2],
                binary_entry(5, 0, 0, 0, 0),
            ],
        ));

        // Every directory claims every entry: child visits would be quadratic
        // without a bound.
        let mut entries = vec![[0, RPF7_DIRECTORY_IDENT, 1, 23]];
        for _ in 1..24 {
            entries.push([1, RPF7_DIRECTORY_IDENT, 1, 23]);
        }
        seeds.push(assemble_rpf(RPF7_OPEN_ENCRYPTION, &[0, b'd', 0], &entries));

        // A directory range that starts past the TOC and saturates.
        seeds.push(assemble_rpf(
            RPF7_OPEN_ENCRYPTION,
            &[0],
            &[[0, RPF7_DIRECTORY_IDENT, u32::MAX, u32::MAX]],
        ));

        // A binary entry whose extent lies entirely outside the stream.
        let mut names = vec![0u8];
        names.extend_from_slice(b"huge.bin\0");
        seeds.push(assemble_rpf(
            RPF7_OPEN_ENCRYPTION,
            &names,
            &[
                [0, RPF7_DIRECTORY_IDENT, 1, 1],
                binary_entry(1, 0x00FF_FFFF, 0x00FF_FFFF, u32::MAX, 0),
            ],
        ));

        // Zero stored size but a huge claimed uncompressed size: the payload
        // extent is then the uncompressed one.
        seeds.push(assemble_rpf(
            RPF7_OPEN_ENCRYPTION,
            &names,
            &[
                [0, RPF7_DIRECTORY_IDENT, 1, 1],
                binary_entry(1, 0, 0, u32::MAX, 0),
            ],
        ));

        // Compressed flag over TOC bytes used as the payload.
        seeds.push(assemble_rpf(
            RPF7_OPEN_ENCRYPTION,
            &names,
            &[
                [0, RPF7_DIRECTORY_IDENT, 1, 1],
                binary_entry(1, 64, 0, 1 << 20, 0),
            ],
        ));

        // A zlib-looking prefix over garbage: the inflater fallback path.
        let mut bytes = assemble_rpf(
            RPF7_OPEN_ENCRYPTION,
            &names,
            &[
                [0, RPF7_DIRECTORY_IDENT, 1, 1],
                binary_entry(1, 16, 1, 64, 0),
            ],
        );
        bytes.resize(512, 0);
        bytes.extend_from_slice(&[0x78, 0x9C]);
        bytes.extend_from_slice(&[0xFF; 14]);
        seeds.push(bytes);

        // Encrypted-entry flag inside a plain archive.
        let mut names = vec![0u8];
        names.extend_from_slice(b"enc.bin\0");
        seeds.push(assemble_rpf(
            RPF7_OPEN_ENCRYPTION,
            &names,
            &[
                [0, RPF7_DIRECTORY_IDENT, 1, 1],
                binary_entry(1, 0, 0, 0, 1),
            ],
        ));

        // NG/AES header word over a structurally plaintext TOC: the listing
        // still parses, every read must report the encryption.
        seeds.push(assemble_rpf(
            0x0FEFFFFF,
            &names,
            &[
                [0, RPF7_DIRECTORY_IDENT, 1, 1],
                binary_entry(1, 0, 0, 0, 0),
            ],
        ));

        // NG/AES header word over a ciphertext-looking TOC.
        seeds.push(assemble_rpf(
            0x0FEFFFFF,
            &[0],
            &[[0, 0, 0xDEAD_BEEF, 0x400]],
        ));

        // Truncated resource: smaller than the 16-byte in-archive prefix.
        let mut names = vec![0u8];
        names.extend_from_slice(b"t.ycd\0");
        seeds.push(assemble_rpf(
            RPF7_OPEN_ENCRYPTION,
            &names,
            &[
                [0, RPF7_DIRECTORY_IDENT, 1, 1],
                resource_entry(1, 8, 0, 0xFFFF_FFFF, 0xFFFF_FFFF),
            ],
        ));

        // Resource with zero flag words.
        seeds.push(assemble_rpf(
            RPF7_OPEN_ENCRYPTION,
            &names,
            &[
                [0, RPF7_DIRECTORY_IDENT, 1, 1],
                resource_entry(1, 32, 0, 0, 0),
            ],
        ));

        // Resource whose "compressed" body is the TOC itself.
        seeds.push(assemble_rpf(
            RPF7_OPEN_ENCRYPTION,
            &names,
            &[
                [0, RPF7_DIRECTORY_IDENT, 1, 1],
                resource_entry(1, 64, 0, 0x2002_0000, 0xE000_0000),
            ],
        ));

        // Named entries with an empty name table.
        seeds.push(assemble_rpf(
            RPF7_OPEN_ENCRYPTION,
            &[],
            &[
                [0, RPF7_DIRECTORY_IDENT, 1, 1],
                binary_entry(5, 0, 0, 0, 0),
            ],
        ));

        // Name offsets past the name table and non-UTF-8 names.
        seeds.push(assemble_rpf(
            RPF7_OPEN_ENCRYPTION,
            &[0, 0xFF, 0xFE, 0x80],
            &[
                [0, RPF7_DIRECTORY_IDENT, 1, 2],
                binary_entry(0xFFFF, 0, 0, 0, 0),
                binary_entry(1, 0, 0, 0, 0),
            ],
        ));

        // A coherent all-zero TOC: one root directory over zeroed entries.
        let mut entries = vec![[0u32; 4]; 8];
        entries[0] = [0, RPF7_DIRECTORY_IDENT, 1, 7];
        seeds.push(assemble_rpf(RPF7_OPEN_ENCRYPTION, &[0], &entries));

        // A header with no TOC and no names at all.
        seeds.push(assemble_rpf(RPF7_OPEN_ENCRYPTION, &[], &[]));

        // A deep directory chain: path strings repeat every ancestor prefix.
        let mut names = vec![0u8];
        names.extend_from_slice(b"deepname\0");
        let depth = 16u32;
        let mut entries = vec![[0, RPF7_DIRECTORY_IDENT, 1, 1]];
        for index in 1..=depth {
            let (start, count) = if index < depth {
                (index + 1, 1)
            } else {
                (0, 0)
            };
            entries.push([1, RPF7_DIRECTORY_IDENT, start, count]);
        }
        seeds.push(assemble_rpf(RPF7_OPEN_ENCRYPTION, &names, &entries));

        seeds
    }

    /// One mutation of `seed`, biased towards the parser's boundary shapes:
    /// bit flips, truncation, extension, deletion, splicing, targeted header
    /// and TOC word overwrites, and magic forcing so a mutated seed still
    /// reaches the parser.
    fn mutate(rng: &mut Rng, seed: &[u8], corpus: &[Vec<u8>]) -> Vec<u8> {
        let mut bytes = seed.to_vec();
        let roll = rng.below(10);
        if roll == 0 && !bytes.is_empty() {
            let at = rng.below(bytes.len());
            bytes[at] ^= 1 << rng.below(8);
        } else if roll == 1 && !bytes.is_empty() {
            let at = rng.below(bytes.len());
            bytes[at] = rng.byte();
        } else if roll == 2 {
            let len = rng.below(bytes.len() + 1);
            bytes.truncate(len);
        } else if roll == 3 {
            for _ in 0..1 + rng.below(8) {
                bytes.push(rng.byte());
            }
        } else if roll == 4 && !bytes.is_empty() {
            let at = rng.below(bytes.len());
            bytes.remove(at);
        } else if roll == 5 {
            let at = rng.below(bytes.len() + 1);
            for _ in 0..rng.below(5) {
                bytes.insert(at, rng.byte());
            }
        } else if roll == 6 {
            let other = &corpus[rng.below(corpus.len())];
            if !other.is_empty() && !bytes.is_empty() {
                let from = rng.below(other.len());
                let to = from + rng.below(other.len() - from + 1);
                let at = rng.below(bytes.len());
                bytes.splice(at..at, other[from..to].iter().copied());
            }
        } else if roll == 7 && bytes.len() >= 16 {
            // Header word: entry count, name-table length or encryption.
            let at = 4 * (1 + rng.below(3));
            let value = INTERESTING_WORDS[rng.below(INTERESTING_WORDS.len())];
            bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
        } else if roll == 8 && bytes.len() >= 32 {
            // One TOC word of one entry.
            let entries = (bytes.len() - 16) / 16;
            let at = 16 + rng.below(entries) * 16 + rng.below(4) * 4;
            let value = INTERESTING_WORDS[rng.below(INTERESTING_WORDS.len())];
            bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
        } else if bytes.len() >= 4 {
            // Keep the magic so the parser is actually reached.
            bytes[0..4].copy_from_slice(&RPF7_MAGIC.to_le_bytes());
        }
        bytes
    }

    /// A random archive whose header claim is coherent, so the TOC read and
    /// path reconstruction are reached with random entry words.
    fn random_archive(rng: &mut Rng) -> Vec<u8> {
        let len = 16 + rng.below(400);
        let available = len - 16;
        let entry_count = rng.below(available / 16 + 1);
        let names_length = rng.below(available - entry_count * 16 + 1);
        let encryption = INTERESTING_WORDS[rng.below(INTERESTING_WORDS.len())];

        let mut bytes = Vec::with_capacity(len);
        bytes.extend_from_slice(&RPF7_MAGIC.to_le_bytes());
        bytes.extend_from_slice(&(entry_count as u32).to_le_bytes());
        bytes.extend_from_slice(&(names_length as u32).to_le_bytes());
        bytes.extend_from_slice(&encryption.to_le_bytes());
        for _ in 0..available {
            bytes.push(rng.byte());
        }
        bytes
    }

    /// Per-archive probe outcome.
    #[derive(Default)]
    struct Probe {
        parsed: bool,
        entries: usize,
        readable: usize,
    }

    /// Aggregate sweep counters, printed with `--nocapture`.
    #[derive(Default)]
    struct SweepStats {
        cases: usize,
        parsed: usize,
        entries_probed: usize,
        payloads_read: usize,
        max_peak: usize,
        max_bytes_read: u64,
        max_seeks: u64,
    }

    const MUTATIONS_PER_SEED: usize = 64;
    const RANDOM_CASES: usize = 400;
    const MAX_PROBED_ENTRIES: usize = 16;

    /// Peak heap bytes allowed for a case on an input of `len` bytes.
    ///
    /// The parse is a small multiple of the input (TOC tables are validated
    /// against the stream before reserving), but a read may legitimately
    /// inflate: DEFLATE expands at most ~1032:1 and miniz_oxide starts its
    /// output buffer at `2 * input` and doubles it, so ~4096 bytes per input
    /// byte covers a worst-case bomb while a count-based preallocation (a
    /// 16-byte file claiming 10M entries would need 160 MiB) is still far
    /// over budget.
    fn allocation_budget(len: usize) -> usize {
        4096 + 4096 * len
    }

    /// Bytes the archive may read for an input of `len` bytes: the stream once
    /// at open plus at most one extent-checked read per probed entry and API.
    fn read_budget(len: usize) -> u64 {
        (MAX_PROBED_ENTRIES as u64 * 5 + 2) * len as u64 + 4096
    }

    fn hex(bytes: &[u8]) -> String {
        let shown = &bytes[..bytes.len().min(64)];
        let mut text = String::with_capacity(shown.len() * 2 + 8);
        for byte in shown {
            text.push_str(&format!("{byte:02x}"));
        }
        if bytes.len() > shown.len() {
            text.push_str("..");
        }
        text
    }

    fn panic_message(payload: Box<dyn std::any::Any + Send>) -> String {
        payload
            .downcast_ref::<&str>()
            .map(|text| (*text).to_string())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "non-string panic payload".to_string())
    }

    /// Runs `work`, turning a panic into a failure that names the input.
    fn no_panic<T>(label: &str, input: &[u8], work: impl FnOnce() -> T) -> T {
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)) {
            Ok(value) => value,
            Err(payload) => panic!(
                "{label} panicked on a {}-byte input ({}): {}",
                input.len(),
                hex(input),
                panic_message(payload)
            ),
        }
    }

    /// A compact description of a read outcome; never formats the returned
    /// buffer itself (a successful inflate can be megabytes).
    fn outcome(result: &Result<Vec<u8>, RpfError>) -> String {
        match result {
            Ok(bytes) => {
                let len = bytes.len();
                format!("Ok({len} bytes)")
            }
            Err(error) => format!("Err({error:?})"),
        }
    }

    /// A raw read is extent-checked against the stream before it reads, so on
    /// an in-memory archive it never yields more bytes than the archive holds
    /// and never fails with I/O.
    fn check_raw_read(input: &[u8], result: &Result<Vec<u8>, RpfError>) {
        match result {
            Ok(bytes) => assert!(
                bytes.len() <= input.len(),
                "raw read returned {} bytes from a {}-byte archive",
                bytes.len(),
                input.len()
            ),
            Err(error) => check_error(error),
        }
    }

    /// A decompressed read may inflate past the input size, but a failure must
    /// still be a typed error, never I/O from an in-memory source.
    fn check_typed_read(result: &Result<Vec<u8>, RpfError>) {
        if let Err(error) = result {
            check_error(error);
        }
    }

    fn check_error(error: &RpfError) {
        assert!(
            !matches!(error, RpfError::Io(_)),
            "in-memory archive reported an I/O error: {error}"
        );
    }

    /// The only legitimate I/O error from an in-memory parse is the 16-byte
    /// header read on a short input; after that every extent is validated.
    fn check_parse_error(input: &[u8], error: &RpfError) {
        if matches!(error, RpfError::Io(_)) {
            assert!(
                input.len() < 16,
                "in-memory archive of {} bytes reported I/O: {error}",
                input.len()
            );
        }
        assert!(
            !matches!(error, RpfError::InvalidMagic(_))
                || !input.starts_with(&RPF7_MAGIC.to_le_bytes()),
            "RPF7 magic present but rejected as invalid: {error}"
        );
    }

    fn probe_reader(reader: MeteredReader<'_>, input: &[u8]) -> Probe {
        match RpfArchive::from_reader(reader) {
            Ok(mut archive) => probe_archive(&mut archive, input),
            Err(error) => {
                check_parse_error(input, &error);
                Probe::default()
            }
        }
    }

    /// Invariants every accepted archive must satisfy, then reads through the
    /// public entry APIs on a deterministic sample of entries.
    fn probe_archive<R: Read + Seek>(archive: &mut RpfArchive<R>, input: &[u8]) -> Probe {
        let mut probe = Probe {
            parsed: true,
            ..Probe::default()
        };

        // An accepted TOC can never describe more entries than its bytes hold
        // (16 per entry), and addressable counts can never exceed the entries.
        assert!(
            archive.entries().len() <= input.len() / 16,
            "accepted {} entries from a {}-byte archive",
            archive.entries().len(),
            input.len()
        );
        assert!(
            archive.total_files() + archive.total_directories() <= archive.entries().len(),
            "file/folder counts ({} + {}) exceed {} entries",
            archive.total_files(),
            archive.total_directories(),
            archive.entries().len()
        );

        // Every non-empty virtual path is assigned to an entry that resolves.
        for entry in archive.entries() {
            let path = entry.virtual_path();
            if !path.is_empty() {
                assert!(
                    archive.lookup_index(path).is_some(),
                    "assigned path {path:?} does not resolve"
                );
            }
        }

        let count = archive.entries().len();
        let mut indices = Vec::new();
        if count <= MAX_PROBED_ENTRIES {
            indices.extend(0..count);
        } else {
            let half = MAX_PROBED_ENTRIES / 2;
            indices.extend(0..half);
            indices.extend(count - half..count);
            for step in 0..half {
                indices.push((step * 7919 + 13) % count);
            }
            indices.sort_unstable();
            indices.dedup();
        }

        for index in indices {
            let entry = archive.entries()[index].clone();
            probe.entries += 1;
            probe_entry(archive, &entry, input, &mut probe);
        }
        probe
    }

    /// Drives every read API on one entry.
    fn probe_entry<R: Read + Seek>(
        archive: &mut RpfArchive<R>,
        entry: &RpfEntry,
        input: &[u8],
        probe: &mut Probe,
    ) {
        match entry {
            RpfEntry::Directory(_) => {
                assert!(matches!(
                    archive.read_entry_raw(entry),
                    Err(RpfError::InvalidTOC(_))
                ));
                assert!(matches!(
                    archive.read_entry_decompressed(entry),
                    Err(RpfError::InvalidTOC(_))
                ));
            }
            RpfEntry::BinaryFile(binary) => {
                let raw = archive.read_entry_raw(entry);
                check_raw_read(input, &raw);
                if raw.is_ok() {
                    probe.readable += 1;
                }

                let cooked = archive.read_entry_decompressed(entry);
                check_typed_read(&cooked);
                if !archive.encryption().is_unencrypted() {
                    assert!(
                        matches!(cooked, Err(RpfError::UnsupportedEncryption(_))),
                        "encrypted archive read did not report the encryption: {}",
                        outcome(&cooked)
                    );
                } else if binary.is_encrypted {
                    assert!(
                        matches!(cooked, Err(RpfError::EncryptedEntry(_))),
                        "encrypted entry read did not report the entry: {}",
                        outcome(&cooked)
                    );
                }

                let mut sink = Vec::new();
                match archive.stream_entry_raw(entry, &mut sink) {
                    Ok(written) => {
                        assert_eq!(written, sink.len());
                        assert!(written <= input.len());
                        probe.readable += 1;
                    }
                    Err(error) => check_error(&error),
                }

                if !binary.virtual_path.is_empty() {
                    let raw = archive.read_raw_by_path(&binary.virtual_path);
                    check_raw_read(input, &raw);
                    let cooked = archive.read_decompressed_by_path(&binary.virtual_path);
                    check_typed_read(&cooked);
                }
            }
            RpfEntry::ResourceFile(resource) => {
                let raw = archive.read_entry_raw(entry);
                check_raw_read(input, &raw);
                if raw.is_ok() {
                    probe.readable += 1;
                }

                let cooked = archive.read_entry_decompressed(entry);
                check_typed_read(&cooked);
                if !archive.encryption().is_unencrypted() {
                    assert!(
                        matches!(cooked, Err(RpfError::UnsupportedEncryption(_))),
                        "encrypted archive read did not report the encryption: {}",
                        outcome(&cooked)
                    );
                }

                if !resource.virtual_path.is_empty() {
                    let raw = archive.read_raw_by_path(&resource.virtual_path);
                    check_raw_read(input, &raw);
                    let cooked = archive.read_decompressed_by_path(&resource.virtual_path);
                    check_typed_read(&cooked);
                }
            }
        }
    }

    /// One fuzz case: parse and probe `input`, asserting no panic, bounded
    /// allocation, bounded I/O and typed errors.
    fn drive_case(input: &[u8], stats: &mut SweepStats) {
        let bytes_read = Cell::new(0u64);
        let seeks = Cell::new(0u64);
        let reader = MeteredReader {
            inner: Cursor::new(input),
            bytes_read: &bytes_read,
            seeks: &seeks,
        };
        let budget = allocation_budget(input.len());

        let (probe, peak) = no_panic("RPF archive", input, || {
            measure_peak(|| probe_reader(reader, input))
        });

        stats.cases += 1;
        if probe.parsed {
            stats.parsed += 1;
        }
        stats.entries_probed += probe.entries;
        stats.payloads_read += probe.readable;
        stats.max_peak = stats.max_peak.max(peak);
        stats.max_bytes_read = stats.max_bytes_read.max(bytes_read.get());
        stats.max_seeks = stats.max_seeks.max(seeks.get());

        assert!(
            peak <= budget,
            "RPF allocated {peak} bytes for a {}-byte input (budget {budget}): {}",
            input.len(),
            hex(input)
        );
        assert!(
            bytes_read.get() <= read_budget(input.len()),
            "RPF read {} bytes for a {}-byte input (budget {}): {}",
            bytes_read.get(),
            input.len(),
            read_budget(input.len()),
            hex(input)
        );
    }

    fn run_sweep() -> SweepStats {
        let seeds = fuzz_seeds();
        let mut rng = Rng::new(0xF0_0D_BA_11);
        let mut stats = SweepStats::default();

        // Every prefix of every seed: truncation is the classic parser bug.
        for seed in &seeds {
            for len in 0..=seed.len() {
                drive_case(&seed[..len], &mut stats);
            }
        }

        // Seeded mutations, biased towards TOC words and header claims.
        for _ in 0..seeds.len() * MUTATIONS_PER_SEED {
            let seed = &seeds[rng.below(seeds.len())];
            let mutated = mutate(&mut rng, seed, &seeds);
            drive_case(&mutated, &mut stats);
        }

        // Pure random bytes, half of them with a coherent RPF7 header so the
        // TOC parse and path reconstruction are reached.
        for index in 0..RANDOM_CASES {
            let bytes = if index % 2 == 0 {
                let len = rng.below(257);
                (0..len).map(|_| rng.byte()).collect()
            } else {
                random_archive(&mut rng)
            };
            drive_case(&bytes, &mut stats);
        }

        // File-backed `open` goes through the buffered reader: the same probes
        // on a few whole seeds, plus a truncated file that must be a typed
        // error rather than a panic.
        for (index, seed) in seeds.iter().take(4).enumerate() {
            let path = std::env::temp_dir().join(format!(
                "ow_asset_rpf_fuzz_{}_{index}.rpf",
                std::process::id()
            ));
            std::fs::write(&path, seed).expect("write fuzz archive");
            match RpfArchive::open(&path) {
                Ok(mut archive) => {
                    let probe = probe_archive(&mut archive, seed);
                    stats.parsed += 1;
                    stats.entries_probed += probe.entries;
                    stats.payloads_read += probe.readable;
                }
                Err(error) => check_parse_error(seed, &error),
            }
            let _ = std::fs::remove_file(&path);
        }

        let path = std::env::temp_dir().join(format!(
            "ow_asset_rpf_fuzz_{}_truncated.rpf",
            std::process::id()
        ));
        let mut short = RPF7_MAGIC.to_le_bytes().to_vec();
        short.extend_from_slice(&[0u8; 8]);
        std::fs::write(&path, short).expect("write truncated archive");
        let truncated = RpfArchive::open(&path);
        assert!(
            truncated.is_err(),
            "a 12-byte file cannot carry a 16-byte header"
        );
        assert!(
            matches!(truncated.err(), Some(RpfError::Io(_))),
            "a short header is an I/O error"
        );
        let _ = std::fs::remove_file(&path);

        stats
    }

    #[test]
    fn rpf_survives_hostile_inputs_without_panics_hangs_or_unbounded_allocation() {
        // A hang would never return; run the sweep on a worker and turn a
        // missed deadline into a failure instead of a stuck suite. The
        // deadline is two orders of magnitude above the ~1 s a debug build
        // needs.
        let (sender, receiver) = mpsc::channel();
        let _ = std::thread::spawn(move || {
            let outcome = std::panic::catch_unwind(run_sweep).map_err(panic_message);
            let _ = sender.send(outcome);
        });
        let stats = match receiver.recv_timeout(Duration::from_secs(120)) {
            Ok(Ok(stats)) => stats,
            Ok(Err(message)) => panic!("{message}"),
            Err(_) => panic!("the RPF fuzz sweep did not finish within 120 s (possible hang)"),
        };

        println!(
            "rpf fuzz: {} inputs; parsed {}; probed {} entries; {} payloads read; \
             peak allocation {} B; max bytes read {}; max seeks {}",
            stats.cases,
            stats.parsed,
            stats.entries_probed,
            stats.payloads_read,
            stats.max_peak,
            stats.max_bytes_read,
            stats.max_seeks,
        );
        assert!(
            stats.cases >= 5000,
            "the corpus must stay substantial: {}",
            stats.cases
        );
        assert!(
            stats.parsed > 0,
            "no hostile input parsed: the entry code was never reached"
        );
        assert!(
            stats.payloads_read > 0,
            "no entry payload was read successfully"
        );
    }

    /// A crafted TOC where every directory claims every entry used to make the
    /// path reconstruction do `entries²` child visits, each formatting a path:
    /// at 64 entries that is ~4 000 visits, and a 1 MiB archive is ~4 billion.
    /// The child-visit budget keeps the work linear. The pin counts real heap
    /// allocations during the parse (a thread-local meter, so parallel tests
    /// do not interfere): the bounded loop needs a constant per entry, the
    /// quadratic one needs two per (parent, child) pair.
    #[test]
    fn test_directory_child_visits_are_bounded() {
        let count = 64usize;
        let mut toc = vec![[0, RPF7_DIRECTORY_IDENT, 1, (count - 1) as u32]];
        for _ in 1..count {
            toc.push([1, RPF7_DIRECTORY_IDENT, 1, (count - 1) as u32]);
        }
        let bytes = assemble_rpf(RPF7_OPEN_ENCRYPTION, &[0, b'd', 0], &toc);

        let (parsed, allocations) = measure_allocations(|| RpfArchive::from_bytes(bytes));
        assert!(
            parsed.is_ok(),
            "overlapping directory ranges must still parse: {}",
            parsed.err().map(|error| error.to_string()).unwrap_or_default()
        );
        // Without the budget the visit loop alone allocates ~2 * 64 * 63
        // times; with it, a linear multiple of the 64 entries.
        assert!(
            allocations < count * count,
            "path reconstruction made {allocations} allocations for {count} entries - \
             the quadratic child-visit loop is back"
        );
    }
}
