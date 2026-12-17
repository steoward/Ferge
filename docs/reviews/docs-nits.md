# docs-nits — README/COMPARISON corrections at HEAD `3117ac8`

Documenter sync by an OpenCode subagent, 2026-12-11. Exclusive ownership
honoured: only `README.md`, `COMPARISON.md` and this report
(`docs/reviews/docs-nits.md`) were written. No mutating git command and no
deletion were performed. `BENCHMARKS.md`, `docs/charts/`, `docs/ROADMAP.md`,
all source/Cargo files and the Arabic READMEs were not touched.

Method: read `AGENTS.md`, `docs/agent-dispatch.md`,
`docs/reviews/clean-room.md` (DOC-3, DOC-8, DOC-10),
`docs/reviews/doc-drift.md` and `docs/reviews/readme-sync.md` (the sync at
`2209574`), then verified every remaining claim in `README.md` /
`COMPARISON.md` against code at `3117ac8` (file:line reads/greps below).
Most DOC-8/DOC-10/doc-drift items for these two files were already fixed by
the `2209574` sync; this pass applied the residuals that the 45 commits
since then (`2209574..3117ac8`) had drifted or left over, plus the
unverified-number removals the tasking requires. No number was invented:
every retained figure is either labelled historical/machine-local in place,
or was re-verified here (see "Left untouched" and "Verification").

Concurrent activity: the tree was clean at sync start. During the sync a
concurrent owner modified `crates/net/src/secure.rs` (later also
`crates/net/src/crypto.rs`; uncommitted WIP adding
`AuthenticatedTrust` above the existing type aliases). That file is outside
this ownership, was not touched, and is not HEAD truth; the pre-existing
`secure.rs:31-34` references in both docs are correct at committed
`3117ac8` (the WIP locally shifts the aliases to `:92,95` — the secure.rs
owner's commit will need a follow-up doc sync for those two refs).

## Files changed

- `README.md` — 9 edits (R1–R9 below).
- `COMPARISON.md` — 3 edits (C1–C3 below).
- `docs/reviews/docs-nits.md` — this report (new file).

## Corrections, with evidence

### README.md

- **R1 — mermaid TOC parse time removed.**
  Old: `TOC["Table of Contents (0.15 ms parse)"]:::storage`
  New: `TOC["Table of Contents"]:::storage`
  Evidence: the 0.15 ms figure is a historical benchmark value
  (`BENCHMARKS.md:184`, another owner's file) presented in the diagram
  before the historical-figures disclaimer (`README.md:76-81`). Removed
  rather than re-measured; detailed figures stay in `BENCHMARKS.md`.
- **R2 — mermaid VRAM budget figure removed.**
  Old: `VRAM["LRU VRAM Budget Enforcer (512 MB)"]:::rust`
  New: `VRAM["LRU VRAM Budget Enforcer"]:::rust`
  Evidence: the budget is caller-specified
  (`crates/render/src/texture_streamer.rs:286-289`, `TextureStreamer::new(vram_budget_bytes)`);
  512 MB appears only as a benchmark/test example
  (`src/bin/benchmark.rs:3200`, `texture_streamer.rs:577`), not as an
  engine constant, and no production caller fixes it.
- **R3 — Tests bullet: same 512 MB removal.**
  Old: "LRU eviction under VRAM budget pressure (512 MB), parallel rasterizer …"
  New: "LRU eviction under VRAM budget pressure, parallel rasterizer …"
  Evidence: same as R2 (eviction tests in fact use several budgets, e.g.
  `texture_streamer.rs:615,690,714`).
- **R4 — Legal notice #4: format facts/identifiers acknowledged (DOC-8 parallel).**
  Old: "…was restricted strictly to observing publicly derivable architectural concepts (spatial streaming, … astronomical day/night cycles)."
  New: "…was restricted strictly to observing publicly derivable architectural concepts and publicly derivable resource-format facts and identifiers documented in `docs/RAGE_FORMAT_NOTES.md` (spatial streaming, … astronomical day/night cycles)."
  Evidence: `docs/RAGE_FORMAT_NOTES.md:407-410` (`scan_bone_names` finds
  names by scanning NUL-separated strings in the resource image) and
  `:463` (`SKEL_*` bone-naming families); README's own RAGE section
  (`README.md:241`) already documents these layouts/names, so the old
  parenthetical was narrower than the repo's documented observations.
- **R5 — Controls line refs drifted by post-`2209574` commits.**
  Old: "`prologue/src/app.rs:1009-1045`" and "`prologue/src/app.rs:383-386`"
  New: "`prologue/src/app.rs:1050-1106`" and "`prologue/src/app.rs:410-413`"
  Evidence: at `3117ac8` the `handle_hotkeys` doc is at `app.rs:1050-1055`,
  key reads `0x72/0x73/0x74/0x78` at `:1060-1063`, F5/F9/F3/F4 actions at
  `:1071-1090`, edge bookkeeping through `:1105`, function end `:1106`;
  the "persisted where they change, not on exit" comment is at
  `app.rs:410-413` (old `:383-386` is now the fixed-step loop). The claims
  themselves were re-verified: no `0x4D` binding anywhere in
  `prologue/src` (grep: no matches), `last_mode` preference at
  `app.rs:1114,1150,1556`, F5 → `quick_save` → `write_slot`
  (`app.rs:1109-1112`, `crates/gameplay/src/save.rs:345`).
- **R6 — Tests bullet: GL parity location corrected (DOC-4 leftover).**
  Old: "…the complete pass chain, GPU/software lighting parity asserts, and disabled-pass isolation."
  New: "…the complete pass chain, software post-processing parity tests against a CPU transcription of the GPU chain, and disabled-pass isolation (the GL-vs-software lighting MAE asserts live in the benchmark binary, not in `cargo test` — see item 16)."
  Evidence: the in-suite parity tests are a CPU transcription oracle
  (`crates/render/src/deferred.rs:3209-3214,3219` `gpu_post_reference`);
  every GL MAE assert lives in the benchmark binary
  (`src/bin/benchmark.rs:1193,1954` and the panic closure at
  `:755-757`, re-read at HEAD). Item 16 already stated this correctly.
- **R7 — Item 1: unverified "1,000 textures" removed.**
  Old: "…maintaining 1,000 textures across distance LOD pyramids with strict LRU budget eviction…"
  New: "…maintaining resident textures across distance LOD pyramids under a byte VRAM budget with strict LRU budget eviction…"
  Evidence: `TextureStreamer` is a byte-budgeted `HashMap` with no texture-count
  cap (`texture_streamer.rs:287-295,315` `register_texture`); a repo-wide
  grep for `1000`/`1_000` finds no streamer count constant (only a test
  horizon distance at `texture_streamer.rs:593`).
- **R8 — Item 16: point-shadow sampler line drifted.**
  Old: "`u_point_shadow_cube`, `crates/render/src/gpu_deferred.rs:334`"
  New: "`u_point_shadow_cube`, `crates/render/src/gpu_deferred.rs:356`"
  Evidence: `gpu_deferred.rs:356` is the `uniform samplerCube u_point_shadow_cube`
  declaration at HEAD (`:334` is now `u_background`).
- **R9 — Item 16: VAO wording updated for `32ecdb2`.**
  Old: "…the GPU path draws through the default VAO rather than binding its own (`dd211c2`)…"
  New: "…the GPU path draws from client arrays through the currently bound VAO without binding one of its own, snapshotting and restoring the caller's VAO state (`dd211c2`, `32ecdb2`)…"
  Evidence: module doc `gpu_deferred.rs:16-27`; capture/restore at
  `:2096-2102`; "deliberately never binds a VAO of its own" at
  `:5544-5546`. The old "default VAO" phrasing predates the caller-VAO
  snapshot/restore added by `32ecdb2`.

### COMPARISON.md

- **C1 — §1 memory-safety row: "zero unsafe API" was false.**
  Old: "safe Rust (generational handles, zero unsafe API)"
  New: "Rust (generational handles); unsafe FFI/GL bindings are marked `unsafe` (e.g. `crates/platform/src/library.rs:69`)"
  Evidence: `pub unsafe fn get_symbol` at
  `crates/platform/src/library.rs:69` (with its `# Safety` contract at
  `:55-63`), plus `pub unsafe fn` GL bindings in
  `crates/platform/src/window.rs` (from `:1891`). DOC-8/doc-drift did not
  list this row; corrected because it is directly contradicted at HEAD.
- **C2 — §3.7 radio line refs drifted.**
  Old: "`prologue/src/audio.rs:249,940-949`"
  New: "`prologue/src/audio.rs:281-307,988-1009`"
  Evidence: `radio_loop` synthesis doc/fn at `audio.rs:281-307`
  (registered at `:569`); `start_radio` plays the looping bed on the Music
  bus at `:988-1009` (play call `:999`). Old `:249` is now the occlusion
  ratio and `:940-949` is reverb-zone bank bookkeeping.
- **C3 — §5 clean-room wording (DOC-8, the row's main residue).**
  Old §5.2: "…or decompiled C++ tokens) exist in the codebase…"
  New §5.2: "…or decompiled code) exist in the codebase…"
  Old §5.3: "Binary inspection … was strictly confined to non-copyrightable physical and architectural facts (section sizes, DLL dependencies, entry point structure, and observable real-time simulation paradigms)."
  New §5.3: "Binary inspection … was strictly confined to non-copyrightable physical and architectural facts (section sizes, DLL dependencies, entry point structure, and observable real-time simulation paradigms) and publicly derivable format facts and identifiers documented in `docs/RAGE_FORMAT_NOTES.md` (for example resource layouts and bone-name families); no proprietary code or asset data were copied."
  Evidence: the header already states identifiers are documented
  (`COMPARISON.md:15-16`) and §5.2 pointed at the same notes, while §5.3's
  list omitted them — the overbroad "no strings/identifiers"-style wording
  DOC-8 flags. The notes document string scanning
  (`docs/RAGE_FORMAT_NOTES.md:407-410`) and identifier families (`:463`).

## Already fixed — verified at HEAD, no edit needed

- **DOC-8 counts:** no "13,366 lines / 79 files" anywhere; §1 now gives
  commands instead of fixed figures (`COMPARISON.md:28-31`, e.g.
  `git ls-files '*.rs'`, `git grep -h "pub fn "`). For the record only
  (not written into the docs): 166 tracked `.rs` files at HEAD.
  "14 crates" is correct: 14 `ow-*` members at `Cargo.toml:10-23`, plus
  `prologue` (`:24`) and the root `ferge` package. *(True when this review was
  written; wave 19 added `crates/shader` as `ow-shader` in `58eea00`, so the
  workspace now has 15 members and both documents point at `Cargo.toml` instead
  of stating a count — see the wave-21 archaeology record.)* "Thousands of public
  functions" is accurate (2,967 `pub fn` grep hits at HEAD).
- **DOC-10 (all three nits):** no "100%" anywhere in `README.md`;
  RAGE-Equivalent list numbers 1–20 sequentially (script-checked);
  BC7 is in both `.ytd` decode lists (`README.md:162,247`,
  `COMPARISON.md:58`) and really decodes (`crates/asset/src/rage.rs:1000`
  `decode_bc7`).
- **DOC-3 in the owned files:** no "372 tests" in either doc. `README.md`
  carries the measured 1856-at-`556d0ed` count with machine-local caveats
  (`README.md:177,208-210`); `COMPARISON.md` states no fixed count
  (`COMPARISON.md:34,112`). (The Arabic files and `BENCHMARKS.md` DOC-3
  locations are outside this ownership.)
- **doc-drift rows for these files, confirmed fixed by the `2209574` sync:**
  point-cube shadows + loud `benchmark gpu` panic (`README.md:278`;
  panic re-read at `src/bin/benchmark.rs:755-757`); production
  ChaCha20-Poly1305/X25519 + auth v2 in both docs' net rows
  (`COMPARISON.md:61,106`, `README.md:165,277`; refs re-verified:
  `rustcrypto.rs:28,101`, `secure.rs:31,34` at HEAD,
  `transport.rs:10`); deps row exhaustive against all `Cargo.toml`s
  (`COMPARISON.md:33`); F3/F4 controls, no-M, `ferge-prologue` build line
  (`README.md:168-170,180,196-201`); historical/Subject-A labelling of
  benchmark sections (`README.md:76-81,99`); `rage_real_assets` 11-test
  skip-pass note (`README.md:210`). Remaining COMPARISON refs re-verified
  unchanged: `crates/audio/src/lib.rs:15-19`,
  `crates/world/src/navigation.rs:17,292`, `prologue/Cargo.toml:13-15`.
- **"0 warnings" claims — measured, kept:** `cargo clippy --workspace
  --locked -- -D warnings` exit 0, `cargo build --workspace --locked`
  exit 0, `cargo build --workspace --release --locked` exit 0, no warning
  output, at `3117ac8` before the concurrent `secure.rs` WIP appeared.
  This verifies `README.md:175,178` and `COMPARISON.md:126-127` as written.

## Left untouched, and why

- **All benchmark figures/charts and `BENCHMARKS.md`:** another owner's.
  The README sections already carry the historical + Subject-A-estimate
  disclaimers (`README.md:76-81,99,112`); the only README-side
  unlabelled figure outside them (mermaid 0.15 ms, R1) was removed. Item
  1's parenthetical already labels its former figures as historical
  2026-12-07 values pointing at `BENCHMARKS.md`.
- **Test-count number:** kept at the labelled 1856-at-`556d0ed`
  (`README.md:208-210` already says it is not a HEAD count and that no
  newer passing count is claimed). No full suite was run by this sync, so
  no newer passing figure was invented.
- **353-bone figure (item 17):** kept. It is asset-specific documented
  evidence, not a code constant: `docs/RAGE_FORMAT_NOTES.md:410-413`
  (353 records probed in `player_zero.yft`) and tests asserting ≥300
  (`tests/rage_real_assets.rs:319`, `crates/asset/src/rage.rs:4185`,
  `prologue/src/gta_rig.rs:325`).
- **640×480 framebuffer (mermaid):** kept; verified constants at
  `src/main.rs:317-318` (showcase export, `:360`).
- **Population annulus 35–110 m (`COMPARISON.md:90`):** kept; verified at
  `crates/world/src/population.rs:929-930`.
- **Subject-A figures in `COMPARISON.md` §1 / §3.2 (~40 handling
  parameters):** left. These are measurements of the external binary per
  the doc's own header (`COMPARISON.md:22-24`), not Ferge-side claims
  verifiable from this repo's code; doc-drift already verified the
  Subject-A labelling. Per tasking, unverifiable claims are left and
  flagged here rather than rewritten.
- **`secure.rs:31-34` refs in both docs:** left at their HEAD values
  (correct at committed `3117ac8`). A concurrent owner's uncommitted WIP
  shifts the aliases to `:92,95`; that file is outside this ownership and
  the WIP is not HEAD truth. Flagged in the header note above for whoever
  lands that commit.
- **`COMPARISON.md` §4 test-suite table:** left. Every listed path exists
  (`git ls-files tests/`); the table is not claimed exhaustive and the
  "Total Workspace" row covers the rest. Adding rows would be refresh
  churn beyond the mandated corrections.
- **Post-`2209574` feature commits with no false README/COMPARISON claim**
  (e.g. `63f11c9` VM-wait residuals, `a25cffd` forward detail maps,
  `32ecdb2` beyond R9): left byte-identical. The docs' headline wording
  remains true; a full feature refresh at HEAD is the next readme-sync's
  job, not a nits pass.
- **Arabic docs (`docs/readme/README_ar.md`, `COMPARISON_ar.md`):** DOC-3
  locations there are real but outside this task's ownership; not touched.

## Verification performed

- Every edited line ref re-read at HEAD (evidence quoted per edit above);
  unedited refs in both files re-checked the same way (`secure.rs:31,34`
  via `git show HEAD:` — HEAD is unaffected by the concurrent WIP).
- Grep audits: no `372`, `100%`, `13,366`, `0.15 ms`, or `1,000 textures`
  remain in the edited files; feature list still 1–20 sequential;
  `0x4D` absent from `prologue/src`.
- Builds: clippy `-D warnings` + debug + release builds all exit 0 with
  no warnings (see "0 warnings" above). No test suite or benchmark run.
- `git diff --stat` for this sync touches only `README.md`,
  `COMPARISON.md` and this new report; the `crates/net/src/secure.rs`
  modification in `git status` belongs to a concurrent owner (see header)
  and was not touched by this sync.
