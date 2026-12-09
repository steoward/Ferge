# QA Report — Merged `.ycd` Parser (`crates/asset/src/ycd.rs` + `lib.rs` export)

Scope: `crates/asset/src/ycd.rs` (1259 lines incl. tests), the
`pub use ycd::{…}` re-export at `crates/asset/src/lib.rs:84-87`, and the
`RageImage` / `RpfArchive` paths that `YcdDictionary::parse` and
`YcdDictionary::from_rpf_path` delegate to (`rage.rs`, `rpf.rs`) where those
paths are reachable from the `.ycd` entry points. Reviewer was read-only for
source; the only repo file written is this report. Working tree HEAD at
review time: `ad95c09` (pre-existing unrelated modifications by other
sessions were left untouched).

## Method / evidence base

- Full read of `ycd.rs`, `lib.rs:84-87`, the pointer/string helpers in
  `rage.rs:206-313`, the resource path in `rpf.rs:247-589`, and
  `docs/re/format-gaps.md` §1 (the layout source the parser cites).
- Upstream suite: `cargo test -p ow-asset ycd` → **20 passed** (PowerShell
  surfaces cargo's stderr as exit 1; the test summary is 20/20). The
  local population test genuinely ran on this machine
  (`--nocapture` shows all 12 `va_*.ycd` dictionaries parsed), it did not
  skip.
- Adversarial harness in `%TEMP%\opencode\ycd-qa\` (outside the repo,
  built against `ow-asset` by path, debug with overflow-checks on),
  replicating the test-module synthetic image builder and probing ~35
  targeted cases. Findings below quote its output.
- Fuzz sweep through `YcdDictionary::parse` (panics caught per-case):
  2,000 pure-random buffers (sizes 0…0x1000) and 20,000 mutations of a
  valid image (1–16 byte edits, biased toward tag words, system pointers,
  count bytes, NaN/Inf duration bit patterns, occasional truncation).
  **No panic in either sweep.** Random: 1 Ok (empty dictionary, see
  YCD-5), errors Truncated 989 / ClipCountMismatch 488 / BadClipCount 522.
  Mutated-valid: 17,187 Ok (most mutated bytes are in fields this
  header-level parser does not read), 2,813 typed errors, 0 panics.
- Timing harness for the scan (YCD-6) and a subprocess-isolated probe for
  the RPF TOC allocation (YCD-8). The directory-cycle hazard in YCD-8 is
  analytical only (not executed: it would hang by construction).

Severity scale: **Medium** = wrong output, silent mis-acceptance, or
rejection/hang reachable with plausible malformed input. **Low** =
edge-case wrong output or API trap requiring a programmatically invalid
struct / exotic input. **Info** = diagnostic or hygiene issue. No
Critical/High (crash-from-file-bytes inside `ycd.rs` itself) was
confirmed; the file path is panic-free under fuzz. The serious problems
are semantic: what the shape-scan accepts, and what it never verifies.

**Verdict:** safe against panics on crafted images, and the 12 readable
single-clip vehicle dictionaries parse correctly. Not safe to trust on
untrusted or multi-clip input yet: the recovered hash index can be
silently wrong (YCD-1), one stray pattern aborts a valid file (YCD-2),
duplicate keys are accepted (YCD-3), the root count width is an
unvalidated guess that may reject every multi-clip dictionary (YCD-4),
and no type/version gate stops a non-`.ycd` resource from being
accepted as an empty dictionary (YCD-5).

---

## Confirmed bugs

### YCD-1 — Entry hash is never verified against the clip name; a bogus early entry silently shadows the genuine one

- **Where:** `ycd.rs:214-228` (scan loop), `501-506` (`parse_clip` never
  receives the entry hash), `262-273` (lookups trust `hash_index`)
- **Severity:** Medium · **Status:** Confirmed
- **Evidence:** dedup is by target only (`seen_targets`, line 215), and
  `hash_index.push((entry.hash, …))` (line 225) records whatever hash the
  first scanned entry for that target carried. `parse_clip` then reads
  the name but nothing compares `entry.hash` to
  `jenkins_one_at_a_time(basename(name))`. Harness (a fake
  `{hash=0xDEADBEEF, ptr→clip}` entry planted at image offset 0x50,
  *before* the genuine entry at 0x600):
  ```
  CASE bogus_hash_entry@0x50_before_genuine: Ok len=1 …
      by_name(roof)=None  by_hash(0xDEADBEEF)=Some("pack:/roof.clip")  by_hash(roof)=None
  ```
  With the genuine entry erased the same wrong index is produced
  (`only_bogus_hash_entry`). The symmetric defect also passes: a clip
  named `pack:/drophatch.clip` filed under the `roof` hash parses and is
  returned by `clip_by_name("roof")`. Empty names and names without the
  `.clip` suffix are likewise accepted (see YCD-12/13). Net effect: on a
  crafted or corrupted image the parser returns **Ok with a wrong hash
  index** — lookups by real name miss, lookups by a bogus hash hit.
- **Fix:** in the scan loop (or `parse_clip`), require
  `entry.hash == jenkins_one_at_a_time(clip.basename().as_bytes())`
  before pushing to `hash_index`. A mismatch on a *candidate* should be
  treated as a false positive (skip, see YCD-2) rather than recorded.
  Add regression tests mirroring both harness cases above.

### YCD-2 — One phantom scan pattern anywhere in the image aborts the whole dictionary

- **Where:** `ycd.rs:465-498` (`scan_hash_entries`), `224`
  (`let clip = parse_clip(image, entry.target)?;`)
- **Severity:** Medium · **Status:** Confirmed
- **Evidence:** the scan accepts any 4-byte-aligned
  `{hash≠0, reserved=0, ptr→system}` whose target starts with one of two
  tag words — every 4 bytes of the *entire* image, including chunk
  payloads (packed per-frame data), strings, and padding. Acceptance as
  a clip then propagates any `parse_clip` error with `?`, so a single
  incidental pattern kills an otherwise valid file. Harness: a
  tag-only dummy record at 0x700 plus one extra entry pointing at it,
  genuine clip intact, declared=1:
  ```
  CASE phantom_tag-only_record_extra_entry:
      Err YCD clip name pointer 0x0000000000000000 is not a UTF-8 string
  ```
  A fully-valid phantom instead yields `ClipCountMismatch {declared:1,
  recovered:2}` (harness `dup_hash_2_valid_clips_declared1`). Only the
  low `u32` of the vftable word is checked — the refcount word the
  format docs record as part of the signature (`+0x04 = 1` in all 12
  files) is ignored, and entries at offsets ≡4 (mod 16) are accepted
  (harness `genuine_entry_only_at_offset+4…: Ok`). For *random* data the
  joint probability per window is ~2⁻⁸¹ (reserved=0: 2⁻³² × pointer in a
  16 KiB system window: ~2⁻¹⁸ × tag match: 2⁻³¹), so natural collisions
  are negligible; the risk is structured data — copied records, pointer
  fields in other structures, future-version payloads — and trivially
  crafted mods. Note genuine hierarchy-pointer fields elsewhere in
  records already produce harmless hierarchy entries today; only a
  clip-tagged phantom is fatal, and nothing distinguishes it.
- **Fix:** make scan recovery fault-tolerant: verify the hash (YCD-1)
  and parse each candidate, *skipping* failures instead of `?`; the
  final `clips.len() == declared` check (line 230) remains the gate, so
  a genuinely corrupt clip still fails with `ClipCountMismatch` (less
  specific, but correct). If strictness is preferred, at minimum skip
  candidates whose hash does not match the recovered basename, and
  consider requiring the refcount word `== 1` as documented. Add a
  regression test with a phantom entry inside a chunk payload.

### YCD-3 — Duplicate clip hashes (distinct targets) are accepted; the second clip is unreachable

- **Where:** `ycd.rs:225-227` (pushes with no uniqueness check)
- **Severity:** Medium · **Status:** Confirmed
- **Evidence:** two fully valid clip records (durations 1.7 s/52 f and
  2.0 s/61 f, same name) filed under the same Jenkins hash, declared=2:
  ```
  CASE dup_hash_2_valid_clips_declared2_u8layout: Ok len=2 …
      by_hash(roof)=Some("pack:/roof.clip")   // the 1.7 s clip; 2.0 s clip unreachable
  ```
  `clip_by_hash`/`clip_by_name` return the first match (lines 263-273),
  so one clip is silently shadowed. (Hierarchy entries legitimately
  share the clip's hash in real files — `format-gaps.md` §1.2 — but
  those are skipped at lines 221-223 and never reach `hash_index`; the
  check belongs on clip entries only.)
- **Fix:** reject a second clip whose hash is already in `hash_index`
  with a typed error (new `DuplicateClipHash(u32)` variant or
  `Malformed`), before pushing. Regression test = harness case above.

### YCD-4 — Root clip count/capacity are read as `u8, u8` — an unvalidated width guess that breaks under the plausible `u16, u16` layout

- **Where:** `ycd.rs:12-14` (admits "the field width is not established"),
  `201-208`; contrast `524-526` (hierarchy chunk array read as
  `u16 count, u16 capacity`, the same `atArray` shape used everywhere
  else, e.g. `rage.rs` drawable dictionaries at `+0x38`)
- **Severity:** Medium · **Status:** behaviour Confirmed; correct layout
  **Unresolved** — all 12 readable files are `01 01`, which both layouts
  explain
- **Evidence:** for a two-clip image the harness wrote the root fields
  as `u16`s (`02 00 02 00`):
  ```
  CASE two_clips_u16_count_cap_layout(02 00 02 00):
      Err YCD dictionary declares 2 clips with capacity 0
  ```
  and a `u16` count of 256 (`00 01 …`) truncates to declared=0
  (`Err … declares 0 clips but 1 were recovered`). So: if the real
  layout is `u16/u16`, this parser rejects essentially every multi-clip
  dictionary (including all ped clip-sets, its stated general case,
  lines 40-43); if it is `u8/u8`, dictionaries are capped at 255 clips
  and counts 256–65535 are inexpressible — suspicious for clip-sets.
  Either way the parser bakes in the `u8` reading today.
- **Fix:** establish the width from a multi-clip specimen (even an NG
  archive's TOC-adjacent structure or a CodeWalker dump) before
  trusting either reading; until then, validate the neighbouring bytes
  (0x22–0x27) are zero and document the assumption at the error site.
  Do not blindly switch to `u16` — that would break the `01 01`
  population if `u8` is correct. This needs format evidence, not a
  guess in either direction.

### YCD-5 — No header/type/version gate: any resource (or zeroed image) with declared=0 parses as an empty `.ycd`

- **Where:** `ycd.rs:192-208` (`parse` reads only the count bytes; never
  touches `image.header`, root vftable word, or flags),
  `244-250` (`from_rpf_path` checks no extension), `rpf.rs:179-188`
  (`resource_version_from_name` has no `"ycd"` arm → version 0)
- **Severity:** Medium · **Status:** Confirmed
- **Evidence:**
  ```
  CASE header_magic=0,version=999999: Ok len=1 …
  CASE header_version=165(drawable):  Ok len=1 …
  CASE root_first_0x20_bytes=0xAB:    Ok len=1 …   (root vft 0x40570818 unchecked)
  CASE all-zero_0x1000_declared0:     Ok len=0 …
  CASE wrong_vfts_declared0:          Ok len=0 …
  RPF non_ycd_extension_name evil.ytd: Ok(1)
  ```
  Consequences by version scenario: a *different* resource version
  whose vftable tags moved gives `ClipCountMismatch` — a typed error,
  good (harness `wrong_vfts_declared1`) — **unless** declared happens
  to be 0, in which case the result is a silent `Ok(empty)`. A mixed
  image (clip tag matches, hierarchy tag differs) correctly yields
  `Malformed` (`ycd.rs:517-521`). A `.ytd`/`.ydr` entry fed to
  `from_rpf_path` is parsed as a dictionary with no complaint. There
  is currently no `.ycd` version constant anywhere in the crate to gate
  on, and the RPF path synthesises version 0 for `.ycd` entries, so a
  gate must land together with the `rpf.rs` mapping.
- **Fix:** establish the `.ycd` RSC7 version from a loose specimen, add
  the `"ycd"` arm in `rpf.rs:179-188`, then in `parse` require
  `header.is_rsc7()` and the expected version (surfacing
  `RageError::UnsupportedVersion` wrapped in `YcdError::Rage`). As an
  interim version-independent gate, check the root vftable word
  (`0x40570818`, observed in all 12 files) — an empty dictionary is
  only trustworthy if the root is really a dictionary root. Consider
  rejecting non-`.ycd` names in `from_rpf_path`.

### YCD-6 — Shape scan is O(n²) in accepted entries and never stops early

- **Where:** `ycd.rs:493` (`entries.contains(&entry)` per candidate),
  `215` (`seen_targets.contains` per entry), `214-235` (all clips are
  collected before the count check at line 230; nothing bails when
  `clips.len()` exceeds `declared`), `465-498` (whole image scanned
  regardless of `declared`)
- **Severity:** Medium · **Status:** Confirmed (debug timing below)
- **Evidence:** crafted image with *n* distinct-hash entries pointing
  at one hierarchy record, declared=0 (all candidates skipped, result
  `Ok(0)` — the time is pure scan overhead):
  ```
  n=2000   image=34304    9 ms
  n=4000   image=66304    34 ms
  n=8000   image=130304   138 ms
  n=16000  image=258304   564 ms
  ```
  Clean ~4× per doubling (quadratic). Extrapolation: ~260 k entries
  (4 MiB of entry bytes) ≈ minutes, and the 256 MiB inflate cap
  (`rage.rs:78`) admits ~16 M entries. Release builds shrink the
  constant, not the exponent. Legitimate files (8–16 KiB) are
  unaffected; this needs a crafted large resource.
- **Fix:** replace the `Vec::contains` dedups with `HashSet`s
  (`RawHashEntry` is already `Eq+Hash`-able), and bail out of the parse
  loop with `ClipCountMismatch` as soon as `clips.len() > declared`
  (count can never come back down). Optionally cap total scanned
  entries at a generous multiple of capacity. Regression test: the
  timing image at n=16000 should complete in milliseconds.

### YCD-7 — Chunk sizes are never checked against the image extent

- **Where:** `ycd.rs:577-601` (`parse_chunk` bounds only the 40-byte
  header, line 578-588; `sizeB == sizeA+32` via `checked_add`, line 594;
  `sizeC ≤ sizeA`, line 597)
- **Severity:** Medium · **Status:** Confirmed
- **Evidence:**
  ```
  CASE chunk_sizeA=1_000_000_in_0x1000_image: Ok len=1 … size_a: 1000000, size_b: 1000032 …
  CASE chunk_sizeC_unaligned(0x21):           Ok … size_c: 33 …
  CASE chunk_sizeA=0_sizeB=32:                Ok … size_a: 0 …
  ```
  A chunk at 0x400 in a 0x1000 image claiming a 1 MB payload is
  accepted. Today the parser is header-only, so no panic results; but
  it hands consumers (`YcdChunkHeader.size_a/size_b`) sizes that lie
  about the blob, and the future per-frame decoder the docs anticipate
  will slice on them. (The wrap case is handled correctly:
  `sizeA=0xFFFFFFF0, sizeB=0x10` → typed `ChunkSizeMismatch`.)
- **Fix:** validate the blob extent with checked arithmetic:
  `offset + YCD_CHUNK_HEADER_SIZE + size_a ≤ image.len()` (payload is
  `sizeC` + `sizeA−sizeC` after the 0x28 header per lines 92-94; if the
  exact footprint is `sizeB`-based, confirm it — any variant rejects
  the harness case). Add `sizeC % 4 == 0` if the f32-section alignment
  is confirmed, and reject `sizeA == 0` chunks. Regression test =
  harness case 1.

### YCD-8 — (Inherited, reachable before `from_rpf_path`) RPF open allocates by header claim before EOF validation; directory cycles hang

- **Where:** `rpf.rs:260-271` (`vec![0u8; entry_count * 16]` and
  `vec![0u8; names_length]` allocated, *then* `read_exact`),
  `357-392` (path reconstruction stack with no visited set)
- **Severity:** Medium (inherited) · **Status:** allocation Confirmed
  at moderate claim; extreme-claim abort and cycle hang Analytical
- **Evidence:** a 16-byte file whose header claims 10,000,000 entries
  makes `RpfArchive::from_bytes` request a 160 MiB TOC allocation
  before discovering EOF (`Err(Io(UnexpectedEof))` after the alloc —
  harness subprocess `huge_toc`). The `u32` header fields admit
  claims of 64 GiB (entries) / 4 GiB (names) from a 16-byte file:
  allocation failure in Rust aborts the process rather than returning
  `Err`, and on 32-bit `entry_count * 16` overflows (debug panic /
  release wrap followed by slice-index panic in the entry loop,
  `rpf.rs:286-287`). This fires *before* `from_rpf_path` can report
  `UnsupportedEncryption` for NG archives, whose 16-byte headers are
  plaintext while the TOC is ciphertext. Separately (analytical): a
  directory entry whose `start_index` range includes itself is pushed
  onto the reconstruction stack forever (`rpf.rs:377-380`) — unbounded
  loop/stack growth from a crafted TOC. Mitigating bound already
  present: per-resource stored size is a 24-bit field
  (`rpf.rs:331`), so the container allocation in
  `read_resource_image_with_limit` (`rpf.rs:561`) is capped at ~16 MiB
  of claim.
- **Fix:** in `from_reader`, cap `entry_count`/`names_length` against
  the actually-available stream length (seek-to-end where the reader
  allows, or sane absolute caps) before allocating; add a visited set
  to path reconstruction. These are `rpf.rs` fixes; `ycd.rs` inherits
  them through `from_rpf_path`'s precondition that the archive opened.

### YCD-9 — Pointer resolution ignores the high 32 bits; clip names accept the graphics arena

- **Where:** `rage.rs:227-241` (`let address = pointer & 0xFFFF_FFFF`,
  line 232), `251-253` (`cstr_at` → `resolve_any`); consumed at
  `ycd.rs:483, 503-505, 661-666`
- **Severity:** Low · **Status:** Confirmed
- **Evidence:**
  ```
  CASE hierarchy_ptr_highbits_DEADBEEF50000200: Ok …
  CASE hash_entry_ptr_highbits_allF:            Ok …
  CASE name_ptr_graphics_base_0x60000080:       Ok …
  CASE hierarchy_ptr_graphics_base(should fail): Err BadPointer …
  ```
  Any `u64` whose low half looks like a system pointer is accepted,
  whatever garbage is in the high half — this widens YCD-2's scan
  acceptance for packed fields that merely contain a pointer-shaped
  low word. Names additionally resolve through *either* arena while
  every structural pointer is system-only, an unexplained asymmetry.
- **Fix:** in `rage.rs::resolve`, reject `pointer >> 32 != 0` (real
  stored pointers have a zero high half, per the comment at line 231);
  decide and document the name arena (system-only is the consistent
  choice) and enforce it in the `ycd.rs` name read. Note the fix
  belongs in `rage.rs`; `ycd.rs` can pre-check in `resolve_system`.

### YCD-10 — Public-API traps: panics and silent saturation outside the file path

- **Where:** `ycd.rs:149-163` (`chunk_frame_sum`/`has_consistent_chunk_frames`
  u32 arithmetic on pub fields), `178-182` + `267` (pub `clips` vs
  private `hash_index`, direct indexing), `172-174`
  (`expected_frame_count` float→`u32` cast), `lib.rs:84-87` (all exported)
- **Severity:** Low · **Status:** Confirmed (harness, debug)
- **Evidence:**
  ```
  PUBLIC_OVERFLOW chunk_frame_sum 70000x65535: PANIC
      // YcdClip{chunks: vec![65535-frame chunk; 70000]} — fields are pub,
      // so this is constructible by any caller; .sum::<u32>() overflows
      // (debug panic / release wrap). Parser-built clips are safe:
      // ≤256 chunks × 65535 ≪ u32::MAX (ycd.rs:527-530).
  PUBLIC_MUTATION clips.clear() then clip_by_hash: PANIC (index out of bounds, ycd.rs:267)
      // `clips` is a pub field; clearing it breaks the private
      // hash_index invariant and clip_by_hash indexes directly.
  EXPECTED_FRAME_COUNT neg1=0 nan=0 +inf=4294967295 1e30=4294967295
      // saturating cast; the file path guards non-finite/negative first
      // (ycd.rs:509-513) so this is API-only misleadingness.
  ```
  Related inherited trap (analytical): `RageImage::u16_at` etc.
  (`rage.rs:262,268,279`) compute `offset + 2/4/8` unchecked — a
  direct call with `offset = usize::MAX` panics in debug. Unreachable
  from `ycd.rs` (offsets are `system_ptr`-bounded, see “Cleared”).
- **Fix:** make `chunk_frame_sum` accumulate in `u64` (or saturating);
  use `self.clips.get(index)` in `clip_by_hash`; document (or type-wise
  prevent) the pub-field invariant — e.g. a `clips()` accessor instead
  of the field is a breaking change, so at minimum document it; make
  `expected_frame_count` return `Option<u32>`/document saturation.

### YCD-11 — Clip names are length-unbounded; repeated pointers amplify copies

- **Where:** `ycd.rs:502-506` (whole remainder scanned for NUL via
  `rage.rs:244-248`, then `to_string()` copies it all)
- **Severity:** Low · **Status:** Confirmed at small scale; amplification
  Analytical
- **Evidence:** an 8,000-byte name parses fine (`name_len_8000: Ok`).
  Real names are ≤ ~20 bytes (`pack:/drophatch.clip`). The copy is
  bounded by image size for one clip (≤256 MiB via the RPF inflate
  cap), but up to 255 distinct crafted clip records (YCD-6: no early
  count bail) could each point at the same multi-MB string, retaining
  255 copies in `clips` — memory amplification well beyond the input.
- **Fix:** read names with an explicit cap (e.g. 256–1024 bytes, still
  ≫ observed): search for NUL only within the cap and report
  `BadClipName` otherwise. Needs a bounded local reader rather than
  `cstr_at` over the whole remainder.

### YCD-12 — Duration/frame-count edges: zero accepted, huge saturates the diagnostic, f32 `.5` rounding diverges from f64

- **Where:** `ycd.rs:508-513` (finite & `≥ 0` gate), `166-174`
  (`expected_frame_count` in f32), `545-552`
- **Severity:** Low · **Status:** Confirmed; real-world impact limited
  (see evidence)
- **Evidence:** NaN / +∞ / −∞ / −1.0 are correctly rejected with typed
  `Malformed` (harness, four cases). But: `-0.0` passes the gate
  (`-0.0 < 0.0` is false) and a 0.0 s / 1-frame clip parses Ok — a
  zero-duration clip may or may not be legal RAGE; the parser does not
  decide, it just accepts. A huge finite duration (1e30) passes the
  first gate, saturates `expected` to `u32::MAX`, and surfaces as a
  misleading `FrameCountMismatch {expected: 4294967295}`. Rounding:
  f32 intermediates vs widened-f64 disagree at exact halves —
  `expected_frame_count(1.05) = 33` but `((1.05f32 as f64)*30+1).round()
  = 32`; a millisecond sweep found diffs at 0.35, 0.45, 0.65, 0.95, … —
  however, exhaustively for every frame count 1…=65535 with
  duration=(n−1)/30 (the way real writers derive duration), **both**
  f32 and f64 arithmetic reproduce n exactly, so frame-derived clips
  are unaffected.
- **Fix:** compute in f64 from the widened f32 and cast through a range
  check before comparing to the `u16` frame count (also fixes the
  saturating diagnostic); explicitly decide on `duration == 0.0`
  (reject or document as a 1-frame pose); add `.5`-boundary unit tests
  (0.35, 1.05) pinning whichever semantics is chosen.

### YCD-13 — Observed all-12 invariants beyond the checked identities are ignored; `BadClipName` conflates three faults

- **Where:** `ycd.rs:315-316, 501-506` (name read), and passim (fields
  never read: root/clip/hierarchy refcount `+0x04`, hierarchy duplicate
  duration at `+0x18` — exact duplicate of clip duration in all 12
  files per `format-gaps.md` §1.4 — hierarchy `+0x10` word, chunk
  `+0x00` hash and `+0x08` zero word)
- **Severity:** Info · **Status:** Confirmed (acceptance), impact Low
- **Evidence:** `refcount=0xDEADBEEF` on both clip and hierarchy
  records parses Ok (harness). `BadClipName(ptr)` is returned
  identically for unresolvable pointer, missing NUL, and invalid
  UTF-8 (`ycd.rs:503-505`), which makes corrupted-image triage harder
  than the otherwise granular error enum suggests.
- **Fix:** selectively promote all-12 invariants to checks where they
  are semantically certain (duplicate duration, zero words) after
  confirming they hold for multi-clip files; split `BadClipName` into
  pointer vs encoding causes (or document the conflation).

---

## Checked and cleared (no finding)

- **Panic-safety on file input.** 22,000 fuzz cases (above) produced
  zero panics, every outcome `Ok` or a typed `YcdError`. Truncation at
  every level is typed: root < 0x30 (`Truncated`), individual
  clip/hierarchy/chunk-array fields (`Truncated` via `read_*`
  helpers, `ycd.rs:611-659`), chunk pointer array overruns
  (`Truncated` per element, line 540), chunk header via checked
  `checked_add` (lines 578-588).
- **Pointer arithmetic overflow (parser-reachable).** All record
  offsets fed to `read_*` are `system_ptr`-bounded (`offset <
  image.len()`, `rage.rs:237-240`) plus a small constant (≤ 0x5C):
  unreachable overflow for any allocatable image on 64- or 32-bit
  (a `Vec<u8>` length is itself ≪ `usize::MAX`). `array + i*8` has
  `i ≤ 255` (cap checked *before* `Vec::with_capacity`, lines
  529-538). Scan loop guard `offset + 16 ≤ len` (line 469) bounds its
  reads. The only overflow wedges are the direct-call pub helpers in
  YCD-10 and the `rpf.rs` TOC multiplication in YCD-8.
- **32-bit truncation in `ycd.rs`.** Counts widen via `usize::from`
  (lines 230, 525-529, 539); `chunks.len() as u32` (lines 162, 558) is
  parser-capped at 256. `rage.rs:236` `(address − base) as usize`
  cannot truncate wrongly: the difference fits in 32 bits, so the
  `≥ len` comparison stays correct on 32-bit targets.
- **Huge-count pre-allocation in `ycd.rs`.** None from declared
  counts: root count is a byte, chunk allocation is capped at 256
  before `with_capacity`. (YCD-4/YCD-6/YCD-11 cover the indirect
  variants.) Chunk-frame sums cannot overflow in the parser:
  256 × 65535 ≈ 1.7×10⁷ ≪ `u32::MAX`; `sizeB` wrap is caught by
  `checked_add` (line 594, harness-confirmed).
- **Chunk array bounds.** `count == 0`, `count > capacity`, and
  `count > 256` all rejected as `BadChunkArray` before any allocation
  or dereference (harness: 65535/65535 and 0/0 both typed errors).
  `sizeC > sizeA` rejected (`Malformed`, line 597).
- **`from_rpf_path` error hygiene.** Encrypted archive → typed
  `Rpf(UnsupportedEncryption(Aes))`, checked *before* path lookup so a
  miss cannot mask it (`rpf.rs:578-582`, harness-confirmed both
  orders). Missing path → `EntryNotFound`. Truncated resource →
  typed `Io(UnexpectedEof)` when the deflate payload is cut
  (harness cut=532/600) and typed `Resource(Truncated)` for a declared
  stored size < 16 (harness stored_size=8). Non-resource entry →
  `InvalidTOC`. The 256 MiB decompressed-image cap is enforced during
  inflation, not after (`rage.rs:356-370`).
- **Bounded reader (test-only) verdict.** `BoundedFile`
  (`ycd.rs:1068-1123`) is *not* library API — production
  `RpfArchive<File>` seeks absolutely by design. Within its test role
  it is correctly bounded on 64-bit: `Seek` validates against
  `[start, start+len]` in `i128` (lines 1107-1121), `Read` caps at the
  remaining region (lines 1094-1101, `saturating_sub`). The local
  population test really takes this branch on this machine:
  `levels/gta5/vehicles.rpf` inside `x64e.rpf` is an *uncompressed*
  771,935,744-byte binary entry, so the `BoundedFile` arm
  (`ycd.rs:1237-1243`) runs and 12 tiny payloads are read without
  materialising 772 MiB. Caveats: (a) the compressed fallback arm
  (`ycd.rs:1244-1251`) reads the whole inner archive into memory and
  `rpf.rs:488-493` decompresses binary entries with no size limit —
  the bound does not hold there (not taken on this machine); (b)
  `remaining as usize` (line 1098) truncates on 32-bit for >4 GiB
  regions — safe direction (short read → EOF error), test-only;
  (c) `position` is mutated before the underlying seek succeeds
  (lines 1118-1120), desyncing on seek error — test-only.

## Recommended fix order

1. YCD-1 + YCD-3 (verify hash, reject duplicates) — small, closes the
   silent-wrong-index class.
2. YCD-2 (skip failed scan candidates; count equality as the gate).
3. YCD-6 (`HashSet` dedup + early excess bail) — mechanical.
4. YCD-4 + YCD-5 (needs format evidence: root field width and `.ycd`
   RSC7 version; land the `rpf.rs` version mapping and root-tag gate
   together).
5. YCD-7 (chunk extent validation), YCD-9 (high-bits rejection in
   `rage.rs::resolve`), YCD-8 (`rpf.rs` TOC caps + visited set).
6. YCD-10/11/12/13 (API hardening, name cap, f64 rounding, diagnostics).

Suggested regression tests to add alongside: bogus-hash shadowing,
phantom-entry-in-chunk-payload, duplicate-hash rejection, oversized
chunk claim, non-`.ycd`/wrong-version header rejection, zero-count
non-dictionary rejection, 16k-entry scan timing bound, name-length
cap, and the `expected_frame_count` half-boundary cases.
