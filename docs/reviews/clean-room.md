# Clean-room and documentation-drift audit

Auditor: Muse Ember subagent (read-only), 2026-12-09, snapshot `c6b4afc`/`243f812`.
Leader actions are marked **FIXED** where already applied.

## Clean-room

- PASS: no tracked GTA/Rockstar binaries, keys or extracted data in the working
  tree or in history (`git ls-files`, `git log --all --name-only`).
- PASS: tracked WAVs are synthesised by `prologue/tools/gen_sfx.py`; the RPF AES
  markers are TOC detection, not keys; LICENSE is Apache-2.0.
- RISK-1 (Medium-High): tracked screenshots rendered from local GTA assets -
  `docs/aaa_gameplay_frame.png/.bmp` (unreferenced) and
  `prologue/docs/gameplay.png` (referenced by the prologue README).
  **FIXED**: untracked (kept on disk, now ignored) and the README image replaced
  by a note. `docs/render_frame.bmp` stays (synthetic showcase scene), but has
  no provenance note yet.
- RISK-2 (Medium): `.gitignore` gaps for GTA extensions and extraction folders.
  **FIXED**: added `*.rpf *.ydr *.ydd *.ytd *.yft *.ybn *.ymt *.awc GTA5.exe`,
  `**/extracted/`, `mods/`, loose `.glb` under extraction dirs, `.claude/`,
  `.cloud-attachments/`, `prologue/docs/*.png`, `docs/aaa_gameplay_frame.*`.
- RISK-3 (Low-Med): extraction tools with hard-coded local GTA paths write into
  ignored folders; keep, but add "output must stay gitignored" headers and make
  the root env-configurable.

## Documentation drift

- DOC-1 (High): "502 tests" is machine-local. Tracked runnable = 501 (the +1 is
  the gitignored `tests/gta_extract.rs`); 8 of 9 `rage_real_assets` tests skip and
  pass without assets; `prologue_scan` has no asserts. Publish the tracked count
  or label it, and mark skip-pass tests.
- DOC-2 (Medium): ROADMAP asserted HEAD + clean tree, stale twice. Baseline line
  now records the commit and that the tree may be dirty during the wave.
- DOC-3 (Medium): stale "372 tests / 100% PASS" in `BENCHMARKS.md:235`,
  `COMPARISON.md:35,123`, `docs/readme/README_ar.md:167,177`,
  `docs/readme/COMPARISON_ar.md:30,103`. Pending docs sync.
- DOC-4 (Medium): the GPU/software parity claim is "asserted" only in the
  benchmark binary (`src/bin/benchmark.rs`), not in `cargo test`, and it returns
  silently without a GL context. Reword or add an ignored GPU parity test.
- DOC-5 (High): `docs/RAGE_FORMAT_NOTES.md` contradicts `crates/asset/src/rage.rs`
  and itself:
  (a) drawable shader group is `+0x08` and box-max `+0x38` in code, not `+0x10`/`+0x34`;
  (b) section 4 shader layout is superseded by section 7 (param ptr `+0x00`, name hash
  `+0x08`, param count `u8 +0x10`, bucket `+0x11`, file hash `+0x18`, tex count `+0x27`);
  (c) BC7 is fully decoded now, not "recognised but not decoded";
  (d) `split_segments()` is the legacy `rsc7.rs` parser - `rage.rs` uses a flat image;
  (e) the "fixed 0xF0 texture name pool" offset is not used anywhere;
  (f) the engine transform is `(x, z, -y)`, not `(x, z, y)` (sign error);
  (g) `.ydd` model-list probing is heuristic (`0x50/0x58/0x60/0x68/0x48`, first win)
  and skeleton/bounds are not read;
  (h) skeleton scale and sibling index are hardcoded by the parser;
  (i) the `gr::VertexDeclaration` encoding is asserted in code but still called
  unknown in the doc.
- DOC-6 (High-Med): the RAGE_FORMAT_NOTES preamble overclaims ("every statement
  checked ... regression breaks the build"). Add per-section
  verified/observed/inferred labels and soften it.
- DOC-7 (High, credibility): GTA/RAGE "measured" throughput numbers in
  BENCHMARKS/README have no possible in-repo methodology; relabel as
  illustrative estimates or drop the Subject-A column and ratios.
- DOC-8 (Medium): COMPARISON clean-room wording ("no strings, identifiers")
  is overbroad given the documented string/identifier observations; stale
  "13,366 lines / 79 files" (actual ~62k lines / 157 .rs files) and "14 crates".
- DOC-9 (Medium-Low): the Blender pipeline states unverified channel-mask and
  clip-layout inference as fact; tag as documented convention.
- DOC-10 (Low): README "100% test reproducibility" overstatement, duplicate
  list number, BC7 missing from the `.ytd` decode list.

## Priority for owners
1. RISK-1/RISK-2 (done) + provenance note for `render_frame.bmp`.
2. Test-count truth (DOC-1/2/3).
3. RAGE_FORMAT_NOTES reconciliation (DOC-5/6).
4. Subject-A estimates and COMPARISON claims (DOC-7/8/4).
5. Blender inference labels, README nits, extraction-tool headers (DOC-9/10, RISK-3).
