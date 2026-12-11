# QA review — merged RPF I/O improvements (`crates/asset/src/rpf.rs`)

Scope: commit `90fcf58` ("buffered RPF I/O, allocation-free hashed path lookup and
decompressor sniffing") plus the shared resource-payload path it refactored
(`read_resource_payload`, from `ddcf60b`). Read-only review; no source files changed.

Method:

- Full read of `crates/asset/src/rpf.rs` (1,443 lines) and the shared decoder in
  `crates/asset/src/rage.rs` (`RageImage::decode_with_limit`, `inflate_resource_body`).
- `cargo test -p ow-asset rpf` — **20 passed** (see §Real-archive test for what that
  does and does not cover on this machine).
- A throwaway counting harness injected through the public generic API:
  `RpfArchive::from_reader(BufReader::with_capacity(1 MiB, Counting<File>))`
  (mirroring `RpfArchive::open` at `rpf.rs:282`), counting underlying `Read`/`Seek`
  calls at the `File` boundary — on Windows each such call is one
  `ReadFile`/`SetFilePointerEx` at the syscall boundary. Rust 1.93.1.
- `miniz_oxide` 0.8 experiments replicating `inflate_binary`/`has_zlib_header`
  byte-for-byte, and manual-TOC archives built byte-by-byte for orphan/overlap/
  non-directory-root shapes. The real archive
  `D:\Games\Grand Theft Auto V\mods\x64e.rpf` (2,141,206,528 bytes, `Open`,
  23 files / 6 dirs) was opened read-only.

Verdict: no wrong-entry aliasing for distinct normalized paths, and the shared
resource decode is internally consistent. But two of the headline perf claims are
defeated by an unconditional absolute seek, binary decompression is unbounded
(and ignores both the TOC size and encryption), and the zlib "mislabeled raw"
fallback does not handle the case its comment claims.

| # | Finding | Severity |
|---|---------|----------|
| F1 | Binary inflate is unbounded; TOC `uncompressed_size` ignored | **High** |
| F2 | Unconditional `SeekFrom::Start` discards the 1 MiB buffer on every entry read | Medium |
| F3 | Binary entries ignore archive encryption and per-entry `is_encrypted` | Medium |
| F4 | Zlib sniff fallback cannot decode header-prefixed raw DEFLATE; sniff accepts invalid headers; test overclaims | Medium |
| F5 | Path normalization is ASCII-only and segment-naïve despite "case-insensitive" docs | Low |
| F6 | Duplicate normalized paths silently overwrite; overlap/orphan/non-dir-root TOCs silently lose entries | Low |
| F7 | Hash-collision core guarantee holds, but fallback is O(n) forever and the test never builds a real collision | Low |
| F8 | Payload offset/size never validated against stream length before allocating | Medium |
| F9 | Synthesized RSC7 version: `.ycd` etc. → 0, bare names like `ydr` → 165 | Low |
| F10 | Real-archive test: meaningful here, vacuous in CI, and misses the new code paths | Low |

---

## F1 — Binary decompression has no size bound (decompression bomb)

- **Where:** `crates/asset/src/rpf.rs:780-792` (`inflate_binary`), called from
  `:601` and `:631`. Both call sites discard `uncompressed_size`:
  `read_entry_decompressed_at` extracts only `(file_offset, on_disk_size, is_compressed)`
  at `:622-624`.
- **Evidence:** `inflate_binary` uses unbounded
  `miniz_oxide::inflate::decompress_to_vec` / `decompress_to_vec_zlib`. Probe:
  synthetic compressed entry whose TOC `w2` was patched to claim
  `uncompressed_size = 16` decompressed to the full **1,048,576** bytes.
  Maximum stored binary size is 24-bit (16 MiB, `:389`); DEFLATE's max ratio
  (~1032×) puts the achievable allocation above 17 GiB from one entry — an OOM
  abort, not a recoverable error. This is inconsistent with the resource path in
  the same file, which is capped mid-inflate (`:732`, `rage.rs:338-394`), and
  with the TOC-claim validation added at `:317-330`.
- **Fix:** pass `bin.uncompressed_size` into `inflate_binary` and use
  `decompress_to_vec_with_limit` / `decompress_to_vec_zlib_with_limit`
  (already used at `rage.rs:374-377`), mapping `HasMoreOutput` to
  `DecompressionFailed`; verify output length equals the claimed size.
  Bound every fallback attempt this way (see F4).

## F2 — `SeekFrom::Start` before every entry read discards the 1 MiB buffer

- **Where:** `read_payload` `:585`, `stream_entry_raw` `:758`,
  `read_resource_payload` `:728`; claims at `:42-43` and `:277-279`
  ("instead of paying a seek+read syscall pair per access").
- **Evidence (counting harness, 4.5 MB synthetic archive, entries
  `a.bin`=100 B, `b.bin`, `big.bin`=4 MiB, `big4.bin`=300 KiB):**

  | Operation | Underlying seeks | Underlying reads | Bytes read |
  |---|---|---|---|
  | Parse (buffered) | 2 | 1 | 1,048,576 (≈126 B of TOC) |
  | Parse (unbuffered File) | 2 | 3 | 126 |
  | `read_raw_by_path("a.bin")` 100 B, buffer warm | **1** | **1** | **1,048,576** |
  | same again | **1** | **1** | **1,048,576** |
  | `read_raw_by_path("b.bin")` (next entry) | 1 | 1 | 1,048,576 |
  | `read_raw_by_path("big.bin")` 4 MiB | 1 | 1 | 4,194,304 |
  | `stream_entry_raw("big.bin")` 4 MiB, 64 KiB chunks | 1 | 4 | 4,194,304 |
  | `stream_entry_raw` unbuffered, same | 1 | 64 | 4,194,304 |

  Direct `BufReader` probe (rustc 1.93.1): `seek(SeekFrom::Start(512))` and
  `seek(SeekFrom::Current(-8))` **inside** a warm [0, 1 MiB) buffer each cost
  1 underlying seek and discard the buffer; `BufRead::seek_relative(-8)` cost
  **0 seeks / 0 reads**. So:
  - The parse claim is true (2 seeks + one fill for a < 1 MiB TOC; note the
    `SeekFrom::End(0)` + `SeekFrom::Start(0)` pair at `:301-302` still costs
    2 underlying seeks before the single fill).
  - The streaming-chunk claim is true **within** one `stream_entry_raw` call
    (4 reads vs 64).
  - The per-access claim is **false** for every by-path read
    (`read_raw_by_path`, `read_decompressed_by_path`, resource reads): each one
    pays seek+read exactly like the unbuffered code, plus a full 1 MiB
    kernel→user copy per access — ~10⁴× byte amplification for a 100 B entry,
    and up to ~1 GiB of pointless copying when extracting 1,118 small entries
    sequentially (the `vehicles.rpf` shape). Correctness is unaffected.
- **Fix:** track the logical stream position (own `pos` field maintained across
  reads, or `stream_position()`), and seek with `seek_relative(delta)` when the
  target is reachable in-buffer, falling back to `SeekFrom::Start` otherwise.
  The generic bound `R: Read + Seek` (`:295`) does not expose `seek_relative`;
  tighten payload paths to `R: BufRead + Seek` (`BufReader` and `Cursor` both
  qualify), or skip the seek entirely when target == current position (covers
  the common adjacent-entry extraction order). Add a counting-reader regression
  test: repeated small-entry reads must cost 0 underlying seeks/reads.

## F3 — Binary entries ignore encryption (archive-level and per-entry)

- **Where:** `ensure_unencrypted` (`:644-650`) is called only from the resource
  paths (`:703`, `:739`). Binary paths (`read_entry_raw` `:563-569`,
  `read_entry_decompressed` `:598-604`, `read_entry_decompressed_at` `:628-634`,
  `stream_entry_raw` `:751-772`) never check it. The per-entry flag
  `is_encrypted` is parsed at `:393`, stored at `:402`, and **read nowhere**
  (grep over `crates/` confirms only those two sites).
- **Evidence (probe, header/entry word patched in otherwise-plaintext synthetic
  archives):**
  - Header word = AES (`0x0FFFFFFF`), entry flag clear →
    `read_decompressed_by_path("plain.bin")` returned `Ok("secret-plain")`.
  - Header `Open`, entry `w3 = 1` (`is_encrypted`) → same `Ok`.
  - Encrypted + compressed → `Ok(12)` (plaintext) instead of an error.
  Consequences: an uncompressed encrypted binary is silently returned as if it
  were plaintext (ciphertext in real archives); a compressed one fails with a
  misleading inflate error. This contradicts the stated rationale at
  `:640-643` ("fail loudly instead of inflating ciphertext into garbage"),
  which the resource path implements but the binary path does not.
- **Fix:** in the binary *decompressed* paths, reject when
  `bin.is_encrypted || !self.encryption.is_unencrypted()` with
  `RpfError::UnsupportedEncryption` (add an entry-level variant if the
  archive-level value is misleading). Decide and document whether the raw APIs
  (`read_raw_by_path`, `stream_entry_raw`) intentionally return stored
  ciphertext bytes.

## F4 — Zlib sniff: fallback decodes the wrong slice; sniff accepts invalid headers; test overclaims

- **Where:** `:780-806`; test `:1393-1409`.
- **Evidence (miniz_oxide 0.8 replica of the exact code):**
  - Canonical streams route correctly: test data raw DEFLATE starts
    `ED CF C3 61` → `has_zlib_header = false`; zlib starts `78 9C` → `true`.
  - The claimed mislabeled case — **zlib header + raw DEFLATE, no Adler-32**
    (`[0x78, 0x9C] ++ raw_deflate(data)`): sniff says zlib; zlib attempt fails
    (`FailedCannotMakeProgress`); the fallback `decompress_to_vec(raw)` on the
    **full** payload (fake header included) fails (`Failed`);
    `decompress_to_vec(&raw[2..])` succeeds with the exact data. So for the
    case described at `:784-785` ("community tools mislabel raw DEFLATE with a
    zlib-looking prefix; keep the raw fallback for those"), **both attempts
    fail** — the fallback re-runs raw inflate on the wrong slice. (With a real
    Adler-32 appended the payload is simply a valid zlib stream and works.)
  - `has_zlib_header` (`:799-806`) checks only CM=8 and %31: 66 (CMF, FLG) pairs
    pass with CINFO > 7 (e.g. `88 1C`, window > 32 KiB — invalid per RFC 1950)
    and 66 pass with FDICT set (preset-dictionary streams miniz cannot decode).
    Those misroute into the broken fallback above.
  - Conversely, a *canonical* raw DEFLATE stream can essentially never pass the
    sniff: byte 0's low nibble is BFINAL|BTYPE|pad, which cannot be `8`
    (stored blocks pad bit 3 with 0; compressed blocks have BTYPE ≠ 00).
    Probe: **0 of 802** miniz raw streams (varied data/levels, incl.
    incompressible/stored blocks, `00 01 7C FE…`) passed. So silent
    mislabeling of canonical raw streams is not reachable in practice; the
    realistic defect is the failed interop case above, plus a theoretical
    crafted dual-interpretation payload (zlib attempt succeeds with wrong
    output, fallback never runs) that requires deliberate construction.
  - The test (`:1402-1408`) never asserts `has_zlib_header(&raw)` (it is false
    for its data) and never constructs a header-prefixed payload, so the
    comment at `:1406-1407` ("even if its first bytes happen to look like a
    zlib header (the fallback keeps that case working)") is untested and, per
    the experiment, wrong.
- **Fix:** try, in order: zlib(full) when sniffed; then raw(full[2..]); then
  raw(full) — each bounded by `uncompressed_size` (F1). Tighten the sniff to
  `cmf >> 4 <= 7` and `(flg & 0x20) == 0`. Add tests: header+raw without Adler,
  header+raw+Adler, CINFO=8 and FDICT headers, and an assertion of the sniff
  result for the raw fixture.

## F5 — Path normalization: ASCII-only, segment-naïve

- **Where:** `normalize_path_byte` `:230-235`, `paths_eq` `:242-245`, docs at
  `:242`, `:512-515`. Byte-wise folding is applied consistently to both stored
  paths and queries (so no internal mismatch, and UTF-8 multibyte sequences are
  never corrupted — continuation bytes are ≥ 0x80), but the semantics are narrower
  than "case-insensitive" suggests.
- **Evidence (probe, stored `Textures/Diffuse_2K.DDS` in a flat synthetic):**
  matches: exact, all-lower, `TEXTURES\DIFFUSE_2K.DDS`. Misses (`None`):
  `/textures/diffuse_2k.dds`, `textures/diffuse_2k.dds/`, `textures//diffuse_2k.dds`,
  `./textures/diffuse_2k.dds`, `textures/./diffuse_2k.dds`,
  `textures/../textures/diffuse_2k.dds`, trailing/leading space.
  Unicode (stored → query): `ÄRGER.dds` → `ärger.dds` **miss**;
  `café.dds` (composed) → `CAFÉ.dds` **miss**; composed → decomposed
  (`cafe\u{301}.dds`) **miss**; `STRASSE.dds` → `strasse.dds` hit, → `straße.dds`
  **miss**.
- **Impact:** GTA names are ASCII and in-repo callers pass exact or pre-lowered
  paths (`gta.rs:312`, `ycd.rs:1685`), so real-archive impact is low. But mods
  with non-ASCII names are unreachable case-insensitively, and any caller joining
  `PathBuf`s (trailing separator, `/` prefix) misses. Note also the unit test at
  `:1373-1391` does not exercise directory reconstruction at all: it stores the
  slashes *inside one flat file name* in a synthetic archive, not nested
  directory entries (nested traversal is only covered by the real-archive
  `levels/gta5/vehicles.rpf` lookup, exact-case).
- **Fix:** either document precisely ("ASCII case-insensitive; `\` ≡ `/`; no
  segment normalization") at `:242`/`:512`, or add segment normalization
  (strip leading `/`, collapse `//`, resolve `.`/`..` lexically) and Unicode
  lowercase + NFC as a slow path for non-ASCII queries/names. Add a nested-
  directory synthetic test (real directory entries, not slash-in-filename).

## F6 — Duplicate paths overwrite; overlapping/orphan/non-directory roots silently lose entries

- **Where:** hierarchy reconstruction `:427-479` (map insert `:469`, DFS stack
  `:442`), root assumption `:431-433`.
- **Evidence (probes):**
  - Duplicates: synthetic entries `A.bin`/`a.bin` → query returns the **second**
    entry's bytes; `dir/B.bin` vs `DIR/b.bin` → the second. `HashMap::insert`
    at `:469` silently overwrites; the victim is unreachable. Insertion order
    is DFS/stack order (LIFO, `:442`), not TOC order, so "last inserted" is
    traversal-dependent. The reverse-scan comment at `:526-529` ("matching the
    map's overwrite semantics") is misleading for duplicates: on a duplicate,
    the map hit passes `paths_eq` and the scan never runs.
  - Overlap: hand-built TOC with directories `a` and `b` both claiming file
    `f.bin` → `a=true, b=true, a/f.bin=true, b/f.bin=false`,
    `f.bin.virtual_path = "a/f.bin"`. `visited_directories` (`:438-449`) guards
    re-*expansion* but not re-insertion/overwrite (`:469-477`); the directory
    pushed with the first parent's path snapshot (`:473`) keeps children under
    the first parent while its own `virtual_path` is overwritten by the second.
  - Orphan: hand-built TOC, root range covering only entry 1, entry 2 a file →
    parses fine, `total_files` counts it, `virtual_path = ""`,
    `get_entry("orphan.bin") = None`, `get_entry("") = None`.
  - Non-directory root: entry 0 a binary file → archive parses with
    `total_files = 2` but **zero** addressable entries (stack pops index 0,
    `:450-454` `continue`s). Silently empty `path_map`.
  - Related (code evidence, `:351-358`): out-of-range name offsets yield `""`,
    and names are `from_utf8_lossy` — two distinct invalid-UTF-8 byte names
    (e.g. `0xFF.bin`, `0xFE.bin`) collapse to the same `�.bin` path and
    overwrite each other in the map.
- **Impact:** none for well-formed archives (the real `x64e.rpf`/`vehicles.rpf`
  trees are proper). Crafted or variant TOCs degrade silently instead of
  erroring or behaving deterministically.
- **Fix:** reject a non-directory entry 0 with `InvalidTOC`; make duplicate
  normalized paths deterministic and documented (first-wins + no overwrite, or
  reject); do not overwrite an entry's `virtual_path` once set; decide whether
  unreachable entries are an `InvalidTOC` or are indexed flat under the root —
  but do not count them in `total_files` while leaving them unaddressable.
  Consider validating name offsets / UTF-8 at load.

## F7 — Hash-collision handling: guarantee holds, test is synthetic, fallback is O(n) forever

- **Where:** `path_hash` `:251-260`, `lookup_index` `:521-539`, test `:1432-1442`.
- **What holds:** a map hit is returned only if `paths_eq(stored, query)`
  (`:523-525`); on mismatch the reverse scan returns only entries satisfying
  `paths_eq` (`:534-537`). Therefore no entry with a *different* normalized
  path can be returned — the remaining caveats are duplicates (F6) and the
  empty-path edge below. The map-miss early return (`:522` `?`) is sound
  because insert and query use the identical `path_hash` normalization.
- **Gaps:**
  - The test poisons the map (`path_map.insert(path_hash("other.bin"), real_index)`)
    rather than exhibiting a real FNV-1a collision pair, and never tests the
    victim-recovery direction (victim's own slot overwritten by the collided
    entry, victim found only via scan). The logic handles it; the test doesn't
    prove it.
  - One collided pair permanently costs an O(n) scan per lookup of the victim
    path (the map slot stays wrong). Natural 64-bit birthday collisions are
    negligible at archive scale, but an archive *author* controls the names,
    so a crafted archive can force linear scans on every `get_entry` — a
    self-inflicted DoS only for whoever loads that file; rate Low.
  - Empty query: `get_entry("")` returns `None` unless an empty-named child
    was inserted (root self-cycle shapes aside); the scan's root exclusion
    (`:535`) plus the early map-miss return make orphan entries with
    `virtual_path = ""` unreachable by any path, consistent with F6.
- **Fix:** store a small collision bucket (`HashMap<u64, SmallVec<usize>>` or
  verify-then-probe) instead of a single index; add a test for victim recovery
  by forcing the overwrite in the other direction.

## F8 — Payload offset/size not validated against stream length before allocating

- **Where:** `read_payload` `:584-589` (`vec![0u8; size]` then `read_exact`),
  `read_resource_payload` `:719`; `stream_len` is a local at `:301` and is not
  retained in the struct (`:263-272`).
- **Evidence:** binary `on_disk_size` (`:137-143`) is `uncompressed_size`
  (full u32) when the 24-bit `file_size` sentinel is 0. A crafted entry claiming
  e.g. 0xFFFFFFFF uncompressed bytes makes `read_payload` attempt a 4 GiB
  zero-fill **before** any EOF check (the subsequent `read_exact` would fail,
  but the allocation happens first). Offsets (24-bit sectors × 512 ≈ 8 GiB max,
  `:390-391`) are likewise unchecked; seeking beyond EOF succeeds on `File`.
  Resource sizes are 24-bit-bounded (≤ 16 MiB), so the exposure is specifically
  uncompressed binary entries — but the same validation would also turn resource
  EOF failures into typed `Truncated` errors instead of `Io(UnexpectedEof)`.
  (Not probed by actually allocating 4 GiB; follows directly from the code and
  `on_disk_size`.)
- **Fix:** retain `stream_len` in `RpfArchive` and validate
  `offset.checked_add(size) <= stream_len` before allocating in `read_payload`
  and `read_resource_payload`; for very large entries stream in chunks instead
  of one `vec!`.

## F9 — Synthesized RSC7 version from extension is wrong for unmapped and dot-less names

- **Where:** `resource_version_from_name` `:185-195`, used at `:171-178`,
  written into the rebuilt header at `:720-721`.
- **Evidence (probe over `RpfResourceFileEntry::rsc7_header`):**
  `a.ydr→165, a.ydd→165, a.yft→162, a.ytd→13, a.ybn→43` (intended), but also
  `a.ycd→0, a.yptfx→0, a.yed→0, a.ydr.bak→0`, and dot-less names misfire because
  `rsplit('.').next()` returns the whole string: **`ydr→165`, `yft→162`**;
  `.ytd→13`. Real-archive cross-check: first `.ycd` in `vehicles.rpf`
  (`va_carbonizzare.ycd`) decodes (8,192 B image) with synthesized version **0**;
  `.ytd` sample decodes with 13; `.yft` with 162.
- **Impact:** the *image* decode is unaffected (`RageHeader::parse` only checks
  magic; `RageImage::decode_with_limit` never validates version), and F10's
  loose-file oracle proves version equality for `.yft`. But `RageImage.header.version`
  for resident resources is fabricated for every unmapped extension: for `.ycd`
  this is a documented, accepted limitation (`ycd.rs:57-60` gates on magic/root
  word instead), yet other consumers propagate the 0 (e.g. `ptfx.rs:419` stores
  `image.header.version`), and the unit test at `:1085-1089` pins `clip.bin→0`
  without flagging the dot-less bug (`ydr→165`).
- **Fix:** require an actual `.ext` (`rsplit_once('.')` with non-empty stem, or
  `Path::extension`); map `.ycd` (and others) once established from loose files,
  or stop presenting a synthesized version as a container version (document
  `0 = unknown` at `rsc7_header`, and add per-extension loose-oracle tests).

## F10 — Real-archive test: meaningful on this machine, vacuous elsewhere, misses the new paths

- **Where:** `:1243-1324`.
- **Evidence:** on this machine the file exists and the test ran in full
  (`-- --nocapture`: "Local GTA 5 x64e.rpf verified: 23 files, 6 folders,
  encryption=Open", no skip messages, 0.67 s). It genuinely proves: outer TOC
  parse via `open()`, `vehicles.rpf` extraction, inner parse (exactly 1,118
  files), 3 `.ycd` resident decodes page-aligned with TOC flags, and one
  **byte-identical loose oracle** for `policeold1.yft` (image + flags + version,
  `:1319-1323`) — the strongest evidence that the shared payload path (skip
  16-byte prefix, rebuild header from TOC flags, bounded raw inflate) is correct
  for `.yft`.
- **Gaps:**
  - Three silent-pass gates: missing GTA file (`:1246-1249`), inner archive
    encrypted (`:1269-1272`), missing loose file (`:1301-1305`). In CI (no game
    install) the test greens while testing nothing; nothing marks it ignored/
    env-gated.
  - `assert_eq!(inner.total_files(), 1118)` (`:1267`) is pinned to one modded
    install under `mods\` — brittle across patches/mods.
  - It does **not** exercise the merged changes on real data: `vehicles.rpf` is
    stored **uncompressed** (probe: raw on-disk bytes begin with `RPF7` and
    `len == decompressed len == 771,935,744`), so the zlib sniffer and bounded
    binary inflate (F1/F4) get no real coverage (the one compressed binary in
    `vehicles.rpf`, a `.ymf`, is never read); inner entries are never read
    through the 1 MiB `BufReader` (inner archive uses `from_bytes`/Cursor), so
    F2's seek behaviour is untested on a real multi-entry archive;
    `stream_entry_raw` is never called on real data; `.ytd` (509 of 1,117 inner
    resources) gets no loose oracle; flag assertions for the 3 clips
    (`:1295-1296`) are tautological (header is built from the same TOC flags).
  - `test_open_reads_through_buffered_file` (`:1411-1430`) only asserts content
    of a tiny (`"buffered payload"`) entry — it passes identically with an
    unbuffered `File`, so it cannot catch regressions of the buffering itself.
- **Fix:** gate the real test with `#[ignore]`/env feature so CI reports it as
  skipped-not-passed; keep the byte-identical loose comparison and extend it to
  a `.ytd`; relax or comment-pin the 1,118 count; add a counting-reader test for
  the buffered path (F2) and a raw-DEFLATE binary-entry archive test (F4) so the
  new branches have synthetic coverage that does not depend on a game install.

---

## Verified good (no finding)

- **Shared resource decode is internally consistent.** All entry points funnel
  into `read_resource_payload` (`:696-733`): `read_resource_image` /
  `..._with_limit` (`:658-681`), `read_resource_image_at` (`:684-692`),
  `read_entry_decompressed` resource arm (`:606-610`),
  `read_entry_decompressed_at` (`:636`), `read_resource_image_by_path`
  (`:736-748`, encryption checked before lookup at `:739` and again inside the
  payload reader — harmless duplication). Zero-flag rejection and the
  < 16-byte typed truncation are shared too. Real `.ycd`/`.ytd`/`.yft` samples
  from `vehicles.rpf` decode page-aligned, and `.yft` matches its loose oracle
  byte-for-byte.
- **Hash lookup cannot alias distinct paths** (F7): verification by
  `paths_eq` on both the map-hit and scan paths; identical normalization on
  insert and query; backslash folding now applied to *both* sides (the
  pre-merge code normalized only the query — `:469` region of the diff).
- **Allocation-free success-path lookup** holds: `get_entry` hashes in place,
  `HashMap<u64, usize>` lookup allocates nothing, `paths_eq` is iterator-only.
  (Error path allocates via `EntryNotFound(path.to_string())` at `:543`, as
  before.)
- **Canonical raw DEFLATE cannot be mis-sniffed as zlib** (F4 probe: 0/802;
  bit-level argument), so the sniff does not regress the common GTA raw case.
- **Parse buffering works as claimed for TOCs < 1 MiB**: 2 seeks + 1 underlying
  read for header+TOC+names (vs 3 reads unbuffered), with claim-vs-stream-length
  validation at `:317-330` intact before allocation.
- **`stream_entry_raw` chunking works as claimed within one entry**: 4 MiB in
  4 underlying reads vs 64 unbuffered (the pre-seek at `:758` is the F2 caveat).

## Test run

`cargo test -p ow-asset rpf`: **20 passed, 0 failed** (including
`test_local_gta5_rpf_inspection_if_available`, which executed fully on this
machine — see F10 for the coverage caveats). All probes above were run against
the unmodified tree via throwaway harnesses outside the repo; no source files
were changed.
