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
/// Only the extension is consulted: the archive TOC does not carry the
/// version. Unknown extensions report 0 rather than a guessed version.
fn resource_version_from_name(name: &str) -> u32 {
    let lower = name.to_ascii_lowercase();
    match lower.rsplit('.').next().unwrap_or("") {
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
fn paths_eq(a: &str, b: &str) -> bool {
    normalized_path_bytes(a).eq(normalized_path_bytes(b))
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
    /// Normalized-path hash -> entry index. Keys are hashed once at load and
    /// lookups hash the query in place, so path resolution allocates nothing.
    path_map: HashMap<u64, usize>,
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

        let mut raw_entries: Vec<RpfEntry> = Vec::with_capacity(entry_count);
        let mut total_files = 0;
        let mut total_folders = 0;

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
                total_folders += 1;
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
                total_files += 1;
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
                total_files += 1;
            }
        }

        // Reconstruct Virtual Path Hierarchy
        let mut path_map = HashMap::with_capacity(entry_count);
        if !raw_entries.is_empty() {
            // Root directory is always index 0
            if let RpfEntry::Directory(ref mut root) = raw_entries[0] {
                root.virtual_path = String::new();
            }

            // A crafted TOC can make a directory's range include itself. The
            // visited set expands each directory once; the expansion budget is
            // a hard backstop so a regression cannot loop forever.
            let mut visited_directories: HashSet<usize> = HashSet::new();
            let mut expansions = 0usize;
            let expansion_budget = raw_entries.len().max(1);
            let mut stack = vec![(0usize, String::new())];
            while let Some((dir_idx, current_path)) = stack.pop() {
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
                    let child_name = raw_entries[i].name().to_string();
                    let child_path = if current_path.is_empty() {
                        child_name
                    } else {
                        format!("{}/{}", current_path, child_name)
                    };

                    // Hash the normalized path once at load; the entry keeps
                    // its original-case path for display and verification.
                    path_map.insert(path_hash(&child_path), i);
                    match &mut raw_entries[i] {
                        RpfEntry::Directory(d) => {
                            d.virtual_path = child_path.clone();
                            stack.push((i, child_path));
                        }
                        RpfEntry::BinaryFile(b) => b.virtual_path = child_path,
                        RpfEntry::ResourceFile(r) => r.virtual_path = child_path,
                    }
                }
            }
        }

        Ok(Self {
            reader,
            encryption,
            entries: raw_entries,
            path_map,
            total_files,
            total_folders,
        })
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
    /// The query is hashed in place with backslashes folded to `/` and ASCII
    /// case ignored, so resolving a path allocates nothing.
    pub fn get_entry(&self, path: &str) -> Option<&RpfEntry> {
        self.lookup_index(path).map(|index| &self.entries[index])
    }

    /// Resolves `path` to an entry index without allocating.
    fn lookup_index(&self, path: &str) -> Option<usize> {
        let index = *self.path_map.get(&path_hash(path))?;
        if paths_eq(self.entries[index].virtual_path(), path) {
            return Some(index);
        }
        // A hash collision must never resolve to the wrong entry. Scan in
        // reverse so duplicate paths keep the last-inserted entry, matching
        // the map's overwrite semantics; index 0 is the root directory, which
        // is not addressable by path.
        self.entries
            .iter()
            .enumerate()
            .rev()
            .find(|(index, entry)| {
                (*index != 0 || !entry.virtual_path().is_empty())
                    && paths_eq(entry.virtual_path(), path)
            })
            .map(|(index, _)| index)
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

    /// Seeks once and reads exactly `size` bytes at an absolute archive offset.
    fn read_payload(&mut self, offset: u64, size: usize) -> Result<Vec<u8>, RpfError> {
        self.reader.seek(SeekFrom::Start(offset))?;
        let mut buf = vec![0u8; size];
        self.reader.read_exact(&mut buf)?;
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
                let raw = self.read_entry_raw(entry)?;
                if bin.is_compressed() {
                    inflate_binary(&raw)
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
                Some((bin.file_offset, bin.on_disk_size() as usize, bin.is_compressed()))
            }
            RpfEntry::ResourceFile(_) => None,
        };
        match binary {
            Some((offset, size, compressed)) => {
                let raw = self.read_payload(offset, size)?;
                if compressed {
                    inflate_binary(&raw)
                } else {
                    Ok(raw)
                }
            }
            None => self.read_resource_image_at(index).map(|image| image.image),
        }
    }

    /// Rejects archives whose payloads are encrypted.
    ///
    /// AES/NG archives cannot be decoded without the archive key, so resource
    /// reads fail loudly instead of inflating ciphertext into garbage.
    fn ensure_unencrypted(&self) -> Result<(), RpfError> {
        if self.encryption.is_unencrypted() {
            Ok(())
        } else {
            Err(RpfError::UnsupportedEncryption(self.encryption))
        }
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

        let mut container = vec![0u8; stored_size];
        container[0..4].copy_from_slice(&header.magic.to_le_bytes());
        container[4..8].copy_from_slice(&header.version.to_le_bytes());
        container[8..12].copy_from_slice(&header.system_flags.to_le_bytes());
        container[12..16].copy_from_slice(&header.graphics_flags.to_le_bytes());

        // The 16-byte prefix is opaque metadata, not an RSC7 header; the
        // DEFLATE stream starts right after it.
        self.reader
            .seek(SeekFrom::Start(file_offset + RSC7_HEADER_SIZE as u64))?;
        self.reader
            .read_exact(&mut container[RSC7_HEADER_SIZE..])?;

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
    pub fn stream_entry_raw<W: Write>(&mut self, entry: &RpfEntry, writer: &mut W) -> Result<usize, RpfError> {
        let (offset, size) = match entry {
            RpfEntry::Directory(_) => return Err(RpfError::InvalidTOC("Cannot stream directory".into())),
            RpfEntry::BinaryFile(b) => (b.file_offset, b.on_disk_size() as usize),
            RpfEntry::ResourceFile(r) => (r.file_offset, r.file_size as usize),
        };

        self.reader.seek(SeekFrom::Start(offset))?;
        let mut buffer = [0u8; 64 * 1024]; // 64 KB streaming buffer
        let mut remaining = size;
        let mut total_written = 0;

        while remaining > 0 {
            let to_read = remaining.min(buffer.len());
            self.reader.read_exact(&mut buffer[..to_read])?;
            writer.write_all(&buffer[..to_read])?;
            remaining -= to_read;
            total_written += to_read;
        }

        Ok(total_written)
    }
}

/// Inflates a stored binary payload.
///
/// GTA 5 entries are either zlib-wrapped or raw DEFLATE. The zlib header is
/// sniffed first so a raw stream goes straight to the raw inflater instead of
/// paying a failed zlib attempt (and its allocation) on every file.
fn inflate_binary(raw: &[u8]) -> Result<Vec<u8>, RpfError> {
    if has_zlib_header(raw) {
        match miniz_oxide::inflate::decompress_to_vec_zlib(raw) {
            Ok(decompressed) => Ok(decompressed),
            // Some community tools mislabel raw DEFLATE with a zlib-looking
            // prefix; keep the raw fallback for those.
            Err(_) => miniz_oxide::inflate::decompress_to_vec(raw)
                .map_err(|e| RpfError::DecompressionFailed(format!("{:?}", e))),
        }
    } else {
        miniz_oxide::inflate::decompress_to_vec(raw)
            .map_err(|e| RpfError::DecompressionFailed(format!("{:?}", e)))
    }
}

/// Whether `data` starts with a well-formed zlib (RFC 1950) header.
///
/// This is the same two-byte validity test zlib itself performs: a DEFLATE
/// compression method and a header checksum divisible by 31.
fn has_zlib_header(data: &[u8]) -> bool {
    match data {
        [cmf, flg, ..] => {
            cmf & 0x0F == 8 && (u16::from(*cmf) << 8 | u16::from(*flg)) % 31 == 0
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
            assert!(matches!(error, RpfError::InvalidTOC(_)), "{error:?}");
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
        assert!(!has_zlib_header(&[]));
        assert!(!has_zlib_header(&[0x78]));

        let data: Vec<u8> = (0..4096).map(|i| (i * 7 % 251) as u8).collect();
        let zlib = miniz_oxide::deflate::compress_to_vec_zlib(&data, 6);
        let raw = miniz_oxide::deflate::compress_to_vec(&data, 6);
        assert_eq!(inflate_binary(&zlib).expect("zlib inflates"), data);
        // Raw DEFLATE is inflated even if its first bytes happen to look like
        // a zlib header (the fallback keeps that case working).
        assert_eq!(inflate_binary(&raw).expect("raw inflates"), data);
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
        let real_index = archive.path_map[&path_hash("real.bin")];
        // Force a collision: "other.bin" now maps to the "real.bin" slot.
        archive.path_map.insert(path_hash("other.bin"), real_index);

        assert!(archive.get_entry("other.bin").is_none());
        assert!(archive.get_entry("real.bin").is_some());
    }
}
