# QA Wave 5 — core crates review (85babc0..HEAD @ 00d419b)

Read-only review of `git log --oneline 85babc0..HEAD` limited to
`crates/render`, `crates/asset`, `crates/world`, `crates/net`,
`crates/platform`, `crates/audio`, `crates/gameplay`. HEAD verified
`00d419b`. Each commit was read with `git show`; findings are at HEAD
line numbers. No source, test, or config files were modified.

## Scope

| Commit | In scope (reviewed) | Verdict |
|---|---|---|
| `00d419b` fix(asset): NG encryption for ciphertext archives | `crates/asset/src/rpf.rs`, `tests/prologue_scan.rs` | **Partial** — real NG archives now report encryption; see F2 |
| `8cc115c` fix(prologue-hud) | — only `prologue/src/hud.rs` | Excluded by crate filter |
| `52ac738` fix(world): sanitize time/weather/camera | `crates/world/src/camera.rs`, `environment.rs` | Mostly sound; L5 |
| `98b959d` fix(asset-tool): XML converter bounds/validation | `crates/asset/src/bin/convert_gta_xml.rs` | Strong improvement; L3, L4 |
| `b675a5c` fix(render): unprojection, w=0, tangent scratch | `crates/render/src/camera.rs`, `material.rs`, `mesh.rs`, `texture_streamer.rs` | Mostly sound; L1, L2 |
| `8fd3f5b` feat(net): shared TOFU pins, HELLO failures | `crates/net/src/auth.rs`, `session.rs`; `crates/platform/src/settings.rs` | Net layer fails closed for preserved pins; F1, F3, L6 |
| `82ff5f6` fix(audio): radio flag vs live voice table | `crates/audio/src/audio_system.rs` (`prologue/src/audio.rs` excluded) | Sound |

No commit in the range touches `crates/gameplay` (verified by
`git diff --name-only 85babc0..HEAD`).

## Counts by severity

- **Critical: 0**
- **High: 1** (F1)
- **Medium: 2** (F2, F3)
- **Low: 6** (L1–L6)
- **Total: 9 findings**

## Top 3 findings

1. **F1 (High)** — TOFU check and store are not atomic: two concurrent
   first-use sessions sharing the new `Arc` store can both be accepted
   with different server keys; the second `store()` silently no-ops.
   `crates/net/src/auth.rs:206-220`, `crates/net/src/session.rs:692-698,726-729`.
2. **F3 (Medium)** — The platform INI layer drops some corrupt pins
   instead of preserving them for the net layer, silently downgrading
   to first-use trust, contradicting its own fail-closed contract.
   `crates/platform/src/settings.rs:300,413-429,456-493`.
3. **F2 (Medium)** — An NG/AES archive is rejected as encryption only
   when its ciphertext root is not a directory. A crafted NG archive
   whose root word equals the directory ident (or with `entry_count=0`)
   still parses `Ok` and exposes fabricated entries as plaintext
   structure. `crates/asset/src/rpf.rs:367,421,476-487,563-592`.

## Deep-dive answers

### Can an NG archive be silently treated as plaintext? (00d419b)

- **Real NG archives: no (verified).** `tests/prologue_scan.rs` was run
  against the local install: outer `x64e.rpf` is OPEN (23 files), and
  all three expected children (`weapons.rpf`,
  `componentpeds_ig.rpf`, `streamedpeds_ig.rpf`) are skipped as
  `encrypted (Aes)`. Decompressed/resource reads also reject via
  `ensure_unencrypted` (`crates/asset/src/rpf.rs:827-847,900,944`).
- **In general: not never.** See F2. The new test
  (`rpf.rs:2068-2084`) only covers "ciphertext root is not a
  directory". The pre-existing test at `rpf.rs:1578-1601` proves the
  bypass shape is reachable today: `synthetic_resource_archive`
  leaves a plaintext TOC whose root *is* a directory, sets the NG
  word `0x0FEFFFFF`, and `RpfArchive::from_bytes(...).expect("TOC is
  plaintext in this synthetic archive")` succeeds. Listing APIs
  (`entries()`/`get_entry()`/`total_files()`, `rpf.rs:600-624`) then
  return those entries with no encryption guard; only the
  decompress/resource paths reject. Callers that check
  `encryption()` first (`src/main.rs:1081`, `gta.rs:3642`,
  `ycd.rs:1978`, the scan test) are safe, but that is a per-caller
  obligation the type does not enforce.

### Does a corrupt pin fail closed? (8fd3f5b)

- **At the `ow-net` layer: yes, for pins that reach it.** `TofuStore::from_persisted`
  (`auth.rs:236-244,265-276`) accepts only empty (documented first
  use) or exactly 64 hex digits; 63/65-char, non-hex, and
  valid-prefix-plus-junk inputs return `InvalidPin`. Executed:
  `corrupt_persisted_pins_fail_closed_instead_of_downgrading_to_tofu`,
  `tofu_pin_round_trips_through_its_persisted_form` pass.
- **At the `ow-platform` INI layer: no, not for every corrupt shape.**
  See F3.

## Findings

### F1 — High — TOFU pin check/store race defeats pinning for concurrent first-use sessions

- **Where:** `crates/net/src/auth.rs:206-212` (`check`, separate lock),
  `auth.rs:214-220` (`store`, silently no-ops if occupied),
  `crates/net/src/session.rs:692-698` (decision), `session.rs:726-729`
  (store after signature verify + key install).
- **Evidence (code-traced interleaving):** the shared store is the
  advertised pattern (`auth.rs:144-152`, clone into each `Session`).
  Two clients on different threads sharing one clone both call
  `check(K) → Ok(true)` while empty (session.rs:692), both verify
  signatures (709), both derive/install keys (714-724). The first
  `store(K1)` pins; the second `store(K2)` at auth.rs:217-219 sees
  `Some(K1)` and silently does nothing — yet session 2 proceeds to
  send CONFIRM (733-736) already established with K2, a key that
  mismatches the pin that is now stored. The documented invariant
  "a mismatch always fails" (`auth.rs:154`) is violated in effect;
  `store()` returning `()` makes the mismatch undetectable at the
  call site.
- **Regression risk:** only reachable with concurrent/interleaved
  sessions sharing a store (now possible by design via
  `Arc<Mutex<…>>`), but that is exactly what this commit enables.
  Single-threaded synchronous use is unaffected (check→store happens
  inside one `receive()` call).
- **Minimal fix:** make pinning atomic at store time. Add e.g.
  `TofuStore::pin_if_absent(key) -> Result<bool, HandshakeError>`
  holding the lock once (Err on mismatch), and at
  `session.rs:726-729` fail with `PinnedKeyMismatch` (wiping the
  installed key) if it errors, instead of ignoring the store result.

### F2 — Medium — Encrypted archive parses as plaintext when ciphertext root looks like a directory (or entry count is 0)

- **Where:** `crates/asset/src/rpf.rs:364-367` (encryption read from
  the plaintext header, then TOC parsed regardless),
  `rpf.rs:421` (directory iff `w1 == 0x7FFFFF00`),
  `rpf.rs:476-487` (new encryption branch, inside
  `if !raw_entries.is_empty()` and inside the not-a-directory check),
  `rpf.rs:563-592` (`Ok(archive)`), listing APIs `rpf.rs:600-624`.
- **Evidence:**
  1. *Crafted root:* encryption word `0x0FEFFFFF` + root `w1 =
     0x7FFFFF00` → root branch passes, archive is `Ok`, entries and
     virtual paths are built from the (ciphertext) TOC/names tables
     via lossy UTF-8 (`rpf.rs:403-410,514-558`). Existing executed
     proof of the shape: `test_resource_read_rejects_encrypted_archive`
     (`rpf.rs:1578-1601`) relies on this `Ok` for all three words
     `0x0FEFFFFF`, `0x0FFFFFFF`, `0xDEADBEEF`.
  2. *Zero entries:* header `entry_count=0, names_length=0`,
     encryption `0x0FEFFFFF`, 16-byte stream → `claimed (0) <=
     available (0)` passes (378-382), root block skipped (476),
     returns `Ok` empty archive. A caller that does not check
     `encryption()` sees "0 files" with no error.
  For genuine NG ciphertext the root word colliding with
  `0x7FFFFF00` is ~2⁻³², so real-world exposure is negligible; the
  defect is that Ok-vs-Err for the same archive class depends on a
  garbage word, and the library contract ("never silently
  plaintext") rests on every caller remembering to check
  `encryption()`. Note the raw APIs (`read_entry_raw`
  `rpf.rs:675-681`, `stream_entry_raw` `rpf.rs:959-964`) are
  documented to return stored bytes unchecked, so they are not
  counted here.
- **Minimal fix:** after reading the header (`rpf.rs:367`), return
  `Err(RpfError::UnsupportedEncryption(encryption))` immediately
  when `!encryption.is_unencrypted()`, before any TOC allocation or
  parse. Update the synthetic tests that expect `Ok` +
  `encryption()` (`rpf.rs:1578-1601`, `1862-1871`) and delete the
  now-dead second scan branch in `tests/prologue_scan.rs:61-67`;
  callers that check `encryption()` after open become harmless dead
  checks. If keeping `Ok` for diagnostics is preferred, instead
  suppress all entries/path-map when encrypted so listing APIs can
  never fabricate structure — but the early `Err` is smaller and
  matches the direction of `00d419b`.

### F3 — Medium — Platform INI layer silently drops corrupt pins, downgrading to first-use trust

- **Where:** `crates/platform/src/settings.rs:300` (comment split),
  `settings.rs:413-424` (net arm, skips empty values),
  `settings.rs:429` (`from_ini` ends in `sanitized()`),
  `settings.rs:207` + `456-460` + `482-493` (`clean_known_hosts`
  via `valid_ini_value`, cap `MAX_KNOWN_HOST_LEN = 255` at :441),
  stated contract at `settings.rs:96-101,478-481`.
- **Evidence (code-traced through `from_ini → sanitized →
  clean_known_hosts`; deterministic, shapes chosen so the net layer
  never sees the entry):**
  - Pin longer than 255 chars (e.g. 256+ hex/junk) is inserted by
    the parser (:419-422) then dropped by `clean_known_hosts`
    (:488-490) in `sanitized()` (:207), which `from_ini` always
    calls (:429). `known_host()` then returns `None` — callers
    treat absent as "no pin" → empty `TofuStore` → first-use.
  - Pin beginning with `;` or `#` (e.g. `known_host.h=;<64hex>`):
    line 300 splits at the marker, value becomes empty, net arm
    (:415) requires `!value.is_empty()`, entry never inserted.
  - Pin containing control characters: dropped by
    `valid_ini_value` (:456-460); the existing test even enshrines
    dropping for `"bb\n[evil]"` (`settings.rs:939-956`).
  - Related miss in the same invariant: `known_hosts` is a pub map
    (:106) but `known_host()` (:114-118) normalizes only the query,
    not stored keys, so a direct `insert("Example.Test", pin)`
    (the pattern used in the test at :878) is invisible to
    `known_host("example.test")` until a `sanitized()`/`to_ini()`
    round-trip lowercases it — again presenting as "no pin".
  Short junk pins (`ab`, `not-a-valid-pin`, `action=x`) *are*
  preserved and correctly rejected downstream (executed tests pass);
  only the shapes above escape. (An attacker who can rewrite the
  settings file can delete the line outright; the stated purpose of
  this layer, per its own comments, is accidental corruption and
  hand-edit truncation failing closed — these shapes defeat that.)
- **Minimal fix:** preserve *presence* when pin text cannot be
  represented: in `clean_known_hosts`, replace any pin failing
  `valid_ini_value`/length with a fixed sentinel that
  `TofuStore::from_persisted` rejects (e.g. `"invalid-pin"`), and in
  the `from_ini` net arm insert that sentinel when a
  `known_host.*` key is present but its parsed value is empty due
  to comment truncation. Normalize stored keys on lookup too
  (compare against `normalize_host(k)`) or make the map private
  behind `set_known_host`.

### L1 — Low — Zero-width viewport still poisons the projection matrix

- **Where:** `crates/render/src/camera.rs:27-33` (guards only
  `height == 0`), used at `camera.rs:116-121`;
  `crates/math/src/mat.rs:57` (`1.0 / (aspect * tan_half_fov)`).
- **Evidence:** `Viewport::new(0, 0, 0, 1080).aspect_ratio()` is
  `0.0`, so `m[0] = 1.0 / (0.0 * tan) = inf`. Plausible failing
  input: window resized/minimized to width 0 with height > 0, then
  `update()`. `world_to_screen` then yields non-finite x (only `w`
  is checked, `camera.rs:166`). The new test covers only height 0
  (`camera.rs:191-206`); zero-width and 0×0 *projection* finiteness
  are untested (0×0 is tested only for `screen_to_world` fallback).
- **Fix:** return `1.0` when `width == 0 || height == 0`.

### L2 — Low — Projection/unprojection edge contract still incomplete

- **Where:** `crates/render/src/camera.rs:146-173`.
- **Evidence:** (a) `screen_to_world` with NaN/inf `screen_pos` or
  `depth` and a valid viewport/matrix returns NaN points
  (150-154: no finiteness check on inputs, `transform_point`
  propagates), despite the fallback framing at 143-145.
  (b) `world_to_screen` guards `w ≈ 0` but not `w < 0`: a point
  behind the camera mirrors to an on-screen position instead of
  the `(0,0)` sentinel. (c) The `w≈0` sentinel `Vec2::ZERO`
  collides with the legitimate top-left screen point, and the
  `Vec2`-returning signature cannot distinguish the cases.
  No production callers exist yet (only tests), hence Low.
- **Fix:** reject non-finite inputs in `screen_to_world` →
  `self.position`; guard `clip.w <= EPSILON` (not `abs`) in
  `world_to_screen`; longer term return `Option<Vec2>`.

### L3 — Low — XML converter still silently accepts some malformed geometry

- **Where:** `crates/asset/src/bin/convert_gta_xml.rs:166-168`
  (lines with <3 tokens silently skipped, while ≥3-token bad
  positions reject at :170-185), `:219-256` (an `<IndexBuffer>`
  present without `<Data>` is ignored — only an unterminated
  `<Data>` errors), `:190-205` + `:77-86` (explicit `0 0 0` normal
  is finite, so it is serialized as a zero-length normal rather
  than falling back to `Vec3::UP`), and no check that the index
  count is a multiple of 3 (`triangle_count()` truncates,
  `crates/asset/src/gta.rs:76-78`).
- **Evidence:** vertex line `5 5` inside `<Data>` drops that vertex
  with no error, after which indices are validated against the
  *shortened* buffer (:230,239), so the output model silently loses
  geometry instead of failing loudly — inconsistent with the
  commit's strict position/index handling.
- **Fix:** error on non-empty <3-token vertex lines and on
  `<IndexBuffer>` without `<Data>`; fall back or error on
  zero-length normals; reject `indices.len() % 3 != 0`.

### L4 — Low — Converter staging paths are predictable and `fs::write` follows pre-planted symlinks

- **Where:** `crates/asset/src/bin/convert_gta_xml.rs:352-369`
  (`unique_sibling` = `<name>.<tag>-<pid>-<counter>`, counter
  starts at 0; `stage_file` uses `fs::write`).
- **Evidence:** output targets themselves are guarded
  (`symlink_metadata` check, :383-395), but the staged sibling is
  not: a symlink pre-planted at the predictable staged path in a
  shared output/temp directory would be followed by `fs::write`,
  writing converted bytes outside the output directory. Requires
  local write access to the output dir (where an attacker could
  also replace outputs directly), hence Low for this local tool.
- **Fix:** create staging files with `OpenOptions::create_new(true)`
  (and/or random suffix) and retry on `AlreadyExists`.

### L5 — Low — `TimeOfDay::total_seconds` still overflows while `normalized()` was fixed

- **Where:** `crates/world/src/environment.rs:68-70` (unchanged by
  `52ac738`), vs the f64 accumulation at `environment.rs:74-91`.
- **Evidence:** `hours = f32::MAX` → `total_seconds()` returns
  `inf`, `hours = NaN` → NaN, for fields the same commit otherwise
  sanitizes. No in-tree callers of `ow-world`'s `total_seconds`
  were found (the one grep hit is `crates/gameplay`'s own type),
  hence Low.
- **Fix:** compute in f64 like `normalized()` and cast, or document
  the overflow contract.

### L6 — Low — Reportable HELLO failures have a blind spot at derived session id 0 and at table admission

- **Where:** `crates/net/src/session.rs:1175-1208`
  (`handle_message`), `session.rs:348-350` (`session_id()` treats 0
  as none).
- **Evidence:** in `handle_with_failures` mode, a HELLO that reaches
  `WelcomeSent` but derives session id 0 hits `session_id() == None`
  at :1184-1186 and returns empty — no `(0, Failed)` diagnostic and
  no WELCOME is sent — and likewise id-collision (:1188-1190) and
  table-full (:1192-1202) drops are silent even in report mode.
  Probability of id 0 is negligible unless ground by a crafted
  transcript; diagnostic-only impact, hence Low. The core contract
  (rejected HELLOs produce no wire output) holds — executed test
  `session_table_can_report_rejected_hello_failures` passes.
- **Fix:** in report mode, emit `(0, Failed(...))` (or a dedicated
  diagnostic) on these three rejection paths too.

## Verified sound (no finding)

- **00d419b scan skip:** executed `prologue_scan` against the local
  install (see above) — NG children skipped, test passes. Root-cause
  diagnosis (encryption vs corrupt root) is correct for real NG
  archives.
- **8fd3f5b net layer:** corrupt preserved pins fail closed
  (executed auth tests); cloned stores share one pin (executed
  `cloned_tofu_stores_share_one_pin`,
  `tofu_pin_is_readable_from_the_session_and_reloads_as_a_rejection`);
  zero-nonce `start()` releases the generated secret via
  `reset_handshake` (`session.rs:366-372,470-480`, executed
  `zero_nonce_start_releases_the_generated_secret`);
  `handle_with_failures` never emits `Send` for rejected HELLOs
  (executed). `TofuStoreError` is reachable as
  `ow_net::auth::TofuStoreError` (`pub mod auth`), though not
  re-exported at the crate root (`crates/net/src/lib.rs:26`) —
  ergonomic only, not counted.
- **52ac738 world:** `TimeOfDay::advance` is O(1) and wraps both
  directions; weather transition/wetness sanitization, orbit-rig
  NaN/reversed-limit handling, vehicle distance/FOV restore, and
  ray-AABB slab fix all behave as tested (executed
  `ow-world --lib environment::tests` 8/8, `camera::tests` 10/10).
  Real sample `test_carbine.xml` confirms alternating
  VertexBuffer/IndexBuffer pairs, matching the converter's new
  region rule (`98b959d`).
- **98b959d asset-tool:** bounded read, finite validation, per-block
  index range checks, output-name validation, and transactional
  publish (including directory-target rollback) all executed
  green (21/21 bin tests). No infinite-loop path was found in the
  buffer scan (`pos` strictly advances in all branches,
  `convert_gta_xml.rs:134-147,218,257`).
- **b675a5c render:** `screen_to_world` round-trip, singular/empty
  fallbacks, saturating `size_in_bytes`, checked texel indexing,
  tangent-scratch reuse semantics, total-order `StreamingRequest`
  (`total_cmp` + texture-id tie-break, `PartialEq` consistent with
  `Ord`), and in-place heap compaction all executed green
  (camera 4/4; targeted material/texture-streamer tests pass).
- **82ff5f6 audio (crates/audio only):** `is_sound_playing` reads
  live voice state, so a zero voice cap flips it false before any
  mix (executed 2/2). The `prologue/src/audio.rs` half of the
  commit was excluded by the crate filter.

## Tests executed (targeted only, no workspace build)

| Command | Result |
|---|---|
| `cargo test -p ow-net --lib tofu` | 7 passed |
| `cargo test -p ow-net --lib zero_nonce` / `session_table_can_report` | 1 + 1 passed |
| `cargo test -p ow-platform --lib known_host` (+ `malformed_pin`, `net_settings_load`) | 2 + 1 + 1 passed |
| `cargo test -p ow-world --lib environment::tests` / `camera::tests` | 8 + 10 passed |
| `cargo test -p ow-render --lib camera::tests` | 4 passed |
| `cargo test -p ow-render --lib test_compact` / `test_huge_public` | 1 + 1 passed |
| `cargo test -p ow-audio --lib is_sound_playing` | 2 passed |
| `cargo test -p ow-asset --lib test_ciphertext_root` | 1 passed |
| `cargo test -p ow-asset --lib test_resource_read_rejects_encrypted_archive` | 1 passed (also evidences F2) |
| `cargo test -p ow-asset --bin convert_gta_xml` | 21 passed |
| `cargo test -p ferge --test prologue_scan scan_prologue_assets -- --nocapture` | 1 passed against local GTA install (external-environment dependent; see below) |

## External failures / limitations

- **No targeted test failures.** Nothing above is an external test
  breakage; all findings are code-level defects in passing tests'
  blind spots (F1/F2/F3 shapes have no tests).
- **External-environment dependent (passed, not counted as a
  failure):** `prologue_scan` and the GTA-gated asset tests
  (`rpf.rs:1603ff`, `ycd.rs` local tests) require the local install
  at `D:\Games\Grand Theft Auto V\mods\x64e.rpf`, which exists on
  this machine. Results will differ (skip) elsewhere.
- **No full-workspace suite was run**, per instructions; counts
  above are the targeted filters only.
- **Dirty worktree (external, not attributed to these commits):**
  at the end of review `git status` showed uncommitted edits by
  others in `crates/net/src/serialize.rs` and
  `prologue/src/app.rs` (HEAD still `00d419b`), plus untracked
  `docs/reviews/*` reports. In-scope files were read at HEAD
  content; the `ow-net` test binaries may have compiled the
  worktree `serialize.rs` in later runs. None of the findings
  depend on those two files.
- F1 and F3 evidence is code-traced deterministic interleaving /
  parse flow (stated per finding); a threaded reproducer for F1 and
  a settings round-trip probe for F3 were not executed because
  adding tests was out of bounds for this review. F2's crafted-root
  shape is evidenced by the already-executed synthetic test cited
  in the finding.
