# QA YCD-8..13 re-audit - RPF/RAGE/YCD findings at HEAD

Independent re-audit of `docs/reviews/qa-ycd.md` YCD-8..13 (the `.ycd`
remainder named in the ROADMAP YCD row, `docs/ROADMAP.md:1231-1232` at
`114df66`), against the current tree. Read-only: no source file was modified,
only this report was written.

- **HEAD at audit:** `114df66` when the trace was made, `3429932` when this was
  written. The five intervening commits are docs-only and touched
  `docs/ROADMAP.md`, `docs/design/hlsl-shader-path.md`,
  `docs/reviews/gpu-gate-policy.md`, `docs/reviews/qa-audio-v2.md`,
  `docs/reviews/qa-taa.md` and `docs/reviews/render-parity.md`; none of the
  source files or QA records cited here changed. Line numbers are for
  `114df66`. The ROADMAP YCD row moved to `:1241` at `3429932` and still names
  the converter lows.
- **Working tree:** other wave-26 packages had in-progress edits in
  `docs/ROADMAP.md`, `docs/design/hlsl-shader-path.md`,
  `docs/reviews/qa-audio-v2.md`, `docs/reviews/qa-taa.md`,
  `docs/reviews/render-parity.md` and `prologue/src/geom.rs`; `crates/asset`
  itself was clean, so every cite below is HEAD content.
- **Out of scope:** YCD-1..7 (the package names YCD-8..13) and the GPU smoke.

## Method and limits

Every verdict was re-derived from HEAD code, not from the old review text:
read the finding, read the cited code at HEAD, then `git blame -L` the fixing
line and/or the regression test to recover its commit. Pins are named as
`test_name` (`file:line`, commit) or `code` (`file:line`, commit). Every pin in
this report was verified by grep against `114df66`.

**No test was executed for this audit.** The pins below are static evidence
(test present in the shipped suite, blamed to the fixing commit), not observed
pass/fail. `cargo test -p ow-asset` also runs
`parses_local_vehicle_clip_dictionaries` (`crates/asset/src/ycd.rs:2113`) and
`test_local_gta5_rpf_inspection_if_available` (`crates/asset/src/rpf.rs:1724`),
which read the local GTA V install, and this package must not read GTA V
assets. A future run should execute `cargo test -p ow-asset --lib -j 2` with
those two skipped to turn the pins into observed passes.

Counts: **6 findings traced - 6 CLOSED, 0 OPEN** (a finding is CLOSED when the
defect no longer exists at HEAD, whether fixed outright or fixed with a
documented residual; the two findings with a by-design half are called out
per finding). No finding is OPEN, so W26-14 (`ycd-fixes`) has no work.

| Source | Finding | Verdict | Primary pin(s) |
|---|---|---|---|
| `qa-ycd.md:266` | YCD-8 RPF TOC allocation before EOF validation; directory cycles hang | CLOSED | `test_toc_claims_are_validated_before_allocation` (`rpf.rs:1807`, `2f924d1`); `test_directory_cycle_is_guarded` (`rpf.rs:1834`, `2f924d1`); `test_directory_child_visits_are_bounded` (`rpf.rs:3364`, `e803195`) |
| `qa-ycd.md:297` | YCD-9 pointer resolution ignores high bits; names accept graphics arena | CLOSED | `rejects_pointer_with_nonzero_high_bits` (`ycd.rs:1392`, `2f924d1`); `rejects_name_pointer_in_the_graphics_arena` (`ycd.rs:1430`, `2f924d1`); code `rage.rs:238` (`8d49bb7`) |
| `qa-ycd.md:321` | YCD-10 public-API traps (overflow, stale index, saturating cast) | CLOSED | `public_helpers_do_not_panic_on_mutated_values` (`ycd.rs:1829`, `2f924d1`); `clip_by_hash_tolerates_a_stale_private_index` (`ycd.rs:1726`, `daf1667`) |
| `qa-ycd.md:352` | YCD-11 clip names length-unbounded | CLOSED | `rejects_overlong_clip_name` (`ycd.rs:1370`, `2f924d1`); `clip_name_length_cap_is_exact` (`ycd.rs:1695`, `daf1667`); code `ycd.rs:113` (`2f924d1`) |
| `qa-ycd.md:369` | YCD-12 duration/frame-count edges | CLOSED | `expected_frame_count_pins_half_boundaries` (`ycd.rs:1681`, `2f924d1`); `zero_duration_is_a_one_frame_pose` (`ycd.rs:1671`, `2f924d1`); `rejects_huge_duration_with_a_typed_malformed_error` (`ycd.rs:1714`, `daf1667`) |
| `qa-ycd.md:395` | YCD-13 all-12 invariants ignored; `BadClipName` conflates faults | CLOSED | `clip_name_faults_map_to_distinct_error_variants` (`ycd.rs:1442`, `daf1667`); `record_vftable_high_half_is_part_of_the_signature` (`ycd.rs:1603`, `e24fe62`); `rejects_hierarchy_duration_that_differs_from_the_clip` (`ycd.rs:1632`, `2f924d1`) |

---

## YCD-8 - Medium (inherited) - RPF open allocates by header claim before EOF validation; directory cycles hang - CLOSED

Old claim: a 16-byte file claiming 10,000,000 entries made
`RpfArchive::from_bytes` reserve 160 MiB before `read_exact` discovered EOF,
the `u32` fields admitted 64 GiB / 4 GiB claims, `entry_count * 16` overflowed
on 32-bit, and a directory range including itself looped forever.

At HEAD:

- The stream length is measured first (`rpf.rs:365`, `90fcf58`), the header's
  TOC claims are validated against it *before any allocation*
  (`rpf.rs:381-394`, `2f924d1`: `entry_count.checked_mul(16)` at `:383-385`
  covers the 32-bit overflow, and `claimed > available` at `:390-394` refuses
  an impossible TOC), and both tables plus the entry slots are reserved
  fallibly (`try_reserve_exact`, `rpf.rs:399,407,431`, `2f924d1`) so an
  allocation failure is a typed `InvalidTOC`, not an abort.
- Path reconstruction expands every directory once via a visited set
  (`rpf.rs:522-537`, `2f924d1`), keeping an expansion budget (`:538-541`) and
  a linear child-visit budget (`:531-534`, `e803195`).
- Pins: `test_toc_claims_are_validated_before_allocation` (`rpf.rs:1807`,
  `2f924d1`, which asserts the claim check - not a later read - fires),
  `test_directory_cycle_is_guarded` (`rpf.rs:1834`, `2f924d1`, a root whose
  range includes itself still terminates and reaches `file.bin`),
  `test_directory_child_visits_are_bounded` (`rpf.rs:3364`, `e803195`), the
  hostile-input sweep `rpf_survives_hostile_inputs_without_panics_hangs_or_unbounded_allocation`
  (`rpf.rs:3314`, `e803195`), and the YCD-side
  `rpf_open_validates_toc_claims_before_allocating` (`ycd.rs:1923`,
  `daf1667`).
- Ordering concern from the finding (allocation firing before
  `UnsupportedEncryption`): the claim check only refuses claims larger than
  the stream, so a real NG archive with a coherent TOC reaches the encryption
  classification at `rpf.rs:497-506` (`e1e86b4`), covered by
  `test_ciphertext_root_of_an_encrypted_archive_reports_encryption`
  (`rpf.rs:2219`).

## YCD-9 - Low - Pointer resolution ignores the high 32 bits; clip names accept the graphics arena - CLOSED

At HEAD:

- `RageImage::resolve` rejects `pointer >> 32 != 0` instead of masking
  (`rage.rs:234-241`, `8d49bb7`; the old `pointer & 0xFFFF_FFFF` is gone -
  `let address = pointer;` at `:241`).
- The hash-entry scan rejects high bits before resolving
  (`ycd.rs:644`, `2f924d1`).
- `resolve_system` rejects high bits and admits only the system arena
  (`ycd.rs:920-932`, `2f924d1`), and the clip-name read uses it
  (`ycd.rs:753-754`, `2f924d1`) rather than `cstr_at`/`resolve_any`.
- Pins: `rejects_pointer_with_nonzero_high_bits` (`ycd.rs:1392`),
  `rejects_name_pointer_with_nonzero_high_bits` (`:1405`),
  `hash_entry_pointer_with_nonzero_high_bits_is_not_accepted` (`:1414`) and
  `rejects_name_pointer_in_the_graphics_arena` (`:1430`), all `2f924d1`.
- `cstr_at`/`cstr_at_bounded` still accept either arena for non-YCD callers
  (`rage.rs:268-278`; used at `rage.rs:1210,2590`, `gta.rs:1450`), which is the
  documented two-views contract (`rage.rs:222-229`). The finding only asked
  for a decision on the YCD name read, and that is now system-only.

## YCD-10 - Low - Public-API traps: panics and silent saturation outside the file path - CLOSED

At HEAD:

- `chunk_frame_sum` accumulates in `u64` (`ycd.rs:192-201`, `2f924d1`), so
  70,000 x 65,535-frame chunks cannot overflow.
- `clip_by_hash` uses `self.clips.get(index)` (`ycd.rs:382-387`, `2f924d1`),
  and `clips` documents that lookups degrade to `None` rather than panic
  (`ycd.rs:237-241`).
- `expected_frame_count` returns `Option<u32>` and refuses non-finite,
  negative and out-of-range durations instead of a saturating cast
  (`ycd.rs:180-185,213-232`, `2f924d1`).
- The inherited reader trap is gone too: `u16_at`/`u32_at`/`u64_at` slice with
  `get` (`rage.rs:285-308`; `:287,:293,:304` from `ab51560`), so
  `offset = usize::MAX` returns `None` rather than overflowing `offset + 2`.
- Pins: `public_helpers_do_not_panic_on_mutated_values` (`ycd.rs:1829`,
  `2f924d1`), `clip_by_hash_tolerates_a_stale_private_index` (`:1726`,
  `daf1667`) and `expected_frame_count_pins_half_boundaries` (`:1681`,
  `2f924d1`).

## YCD-11 - Low - Clip names are length-unbounded; repeated pointers amplify copies - CLOSED

`MAX_CLIP_NAME_LEN = 1024` (`ycd.rs:111-113`, `2f924d1`), and
`read_clip_name` scans only `min(rest, MAX_CLIP_NAME_LEN + 1)` bytes, returning
`BadClipName` when no NUL is inside the cap and `BadClipNameEncoding` for
invalid UTF-8 (`ycd.rs:744-764`). Pins:
`rejects_overlong_clip_name` (`ycd.rs:1370`, `2f924d1`),
`clip_name_length_cap_is_exact` (`:1695`, `daf1667`, exactly 1024 accepted,
1025 rejected) and `clip_name_faults_map_to_distinct_error_variants` (`:1442`,
`daf1667`).

## YCD-12 - Low - Duration/frame-count edges - CLOSED (zero-duration half resolved by a documented contract)

At HEAD:

- `expected_frame_count` widens the stored `f32` to `f64` before the multiply
  (`ycd.rs:227`, `2f924d1`), returns `None` above `u32::MAX` (`:228-230`), and
  `parse_clip` maps `None` to a typed `Malformed` (`:711-713`) before comparing
  to the `u16` frame count (`:714-720`). The saturating diagnostic is gone.
- The zero-duration decision is explicit and documented (by-design half):
  "[a] zero duration is accepted as a one-frame pose: it is the only reading
  of `round(0 * 30 + 1) = 1`, and no local clip is zero-length"
  (`ycd.rs:41-43`). `-0.0` is covered too.
- Pins: `expected_frame_count_pins_half_boundaries` (`ycd.rs:1681`,
  `2f924d1`; 0.35 -> 11, 1.05 -> 32, NaN/-1/inf/1e30 -> `None`),
  `zero_duration_is_a_one_frame_pose` (`:1671`, `2f924d1`; 0.0 and -0.0) and
  `rejects_huge_duration_with_a_typed_malformed_error` (`:1714`,
  `daf1667`).
- Residual: whether RAGE itself considers a zero-duration clip legal is still
  not established from format evidence; the parser's chosen contract is
  documented and tested rather than silent.

## YCD-13 - Info - Observed all-12 invariants beyond the checked identities are ignored; `BadClipName` conflates three faults - CLOSED (remaining invariants documented by design)

At HEAD:

- The name-fault conflation is gone: an unresolvable pointer is `BadPointer`,
  a missing NUL inside the cap is `BadClipName`, and invalid UTF-8 is
  `BadClipNameEncoding` (`ycd.rs:413-423,444-447`; `read_clip_name`
  `:753-764`; pin `clip_name_faults_map_to_distinct_error_variants`
  `ycd.rs:1442`, `daf1667`).
- The hierarchy's duplicate duration at `+0x18` is now checked against the
  clip duration (`ycd.rs:683-688`, `2f924d1`; pin `:1632`).
- The vftable high half is now part of the signature: `VFTABLE_HIGH`
  (`ycd.rs:94-106`), `has_record_tag` compares the full word (`:612-618`),
  root (`:272`) and hierarchy (`:676`); pin
  `record_vftable_high_half_is_part_of_the_signature` (`:1603`, `e24fe62`).
- The remaining all-12 invariants are deliberately not enforced, and the
  contract is stated: "The vftable words are checked in full (tag and high
  half); the remaining all-12 invariants on those undecoded fields are not
  enforced because their meaning is unknown and a multi-clip specimen cannot
  confirm them" (`ycd.rs:56-59`, `e24fe62`; see also `:60-64`).
- **Could not verify:** whether those undecoded words (`chunk +0x00` hash,
  `+0x08` zero word, hierarchy `+0x10`, `+0x16`, `+0x1C`) are semantic
  invariants. Confirming them needs a multi-clip specimen, and ped clip-sets
  live in AES-encrypted archives on this machine (`ycd.rs:63-64`). The
  documented decision is the honest outcome until such a specimen exists.

---

## Converter lows named by the ROADMAP YCD row (`docs/ROADMAP.md:1232` at `114df66`, `:1241` at `3429932`) - STALE, no remaining item

The phrase traces from `next-reaudit.md:398` and `roadmap-sync-3.md:219` to the
converter findings `qa-wave5-core.md` L3 (`:231-249`) and L4 (`:251-264`),
against `crates/asset/src/bin/convert_gta_xml.rs`. At HEAD every sub-item is
fixed, blamed to `e24fe62` (wave 23 batch 1):

- vertex lines with fewer than 3 tokens now error (`convert_gta_xml.rs:178-184`);
- `<IndexBuffer>` without `<Data>` errors (`:242-247`);
- a missing/non-finite/zero-length normal falls back to `Vec3::UP`
  (`:89-97`);
- an index count that is not a multiple of 3 is rejected (`:289-297`);
- staging creates files exclusively with `create_new(true)` and retries on
  `AlreadyExists` (`:397-418`).

`wave-23-merges.md:161-162` and `:429-430` record the converter crate as clean
after wave 23. Verdict: the ROADMAP phrase is stale - no remaining converter
low was found. No code change; W26-07's sweep (`3429932`) updated the
neighbouring wave7 F6/F7 text but left this phrase, so correcting it is still a
cross-scope note for the ROADMAP owner, not this package's edit.

## Explicit limits of this audit

- No cargo test/clippy run: the pins are named tests verified present and
  blamed at HEAD, not observed results (reason above: the local-population
  tests read GTA V assets).
- No claim about YCD-1..7, the GPU smoke, or any multi-clip dictionary: the
  parser's own doc records that multi-clip dictionaries cannot be verified on
  this machine because ped clip-sets live in AES-encrypted archives
  (`crates/asset/src/ycd.rs:63-64`).
- HEAD can move again; every finding names its symbol or test name next to the
  line range so it can be re-located.

---

## Observed library run (wave 27, W27-15) - the static pins turned into observed passes

The Method section promised a future `cargo test -p ow-asset --lib` run with the two
local-population tests skipped. That run is now recorded:

- **Command:** `cargo test -p ow-asset --lib -j 2 -- --skip parses_local_vehicle_clip_dictionaries --skip test_local_gta5_rpf_inspection_if_available`
- **HEAD at run:** `2bac2e798a57da4f86ff8c6bf8efb25bdb5aa2df` (verified before the runs;
  `crates/asset` was clean). HEAD was `6d41206` when this was written; that commit
  touches only `crates/platform/src/window.rs`, and
  `crates/asset/src/async_streamer.rs` is blob `f395ad4` at both, so the result
  applies to both.
- **Date:** 2026-12-20, Windows, rustc/cargo 1.100.1.
- **Summary (verbatim):** `test result: ok. 483 passed; 0 failed; 0 ignored; 0 measured; 2 filtered out; finished in 22.56s`
  (a first run before it: `test result: ok. 483 passed; 0 failed; 0 ignored; 0 measured; 2 filtered out; finished in 21.92s`).
- The two filtered tests are exactly the ones that read the local GTA V install
  (`parses_local_vehicle_clip_dictionaries`, `test_local_gta5_rpf_inspection_if_available`);
  **no GTA V asset was read**.
- **Caveat:** shared host - the rest of the wave-27 swarm was building at `-j 2` at the
  same time, so the durations are one sample, not a baseline.

This makes the pins observed passes for what the library suite covers; the by-design
and "could not verify" limits above still stand.
