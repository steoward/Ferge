# QA wave 3 — render / asset review (3d6a0a0..eb95f91)

Read-only review of every commit in `3d6a0a0..HEAD` touching `crates/render/`
or `crates/asset/`, at HEAD `eb95f91`. `64e6dd0` (physics) excluded per task.
Each commit was read with `git show <hash>`.

| Commit | Subject | Files reviewed |
|---|---|---|
| `12a17d9` | only demote PTFX curves for scalar runs anchored before them | `crates/asset/src/ptfx.rs` |
| `70e8920` | report the YCD count mismatch when clips were recovered | `crates/asset/src/ycd.rs` |
| `eff3218` | resync RPF reader position after I/O errors, normalize backslash edges | `crates/asset/src/rpf.rs` |
| `55f559e` | reject overflowing projections, clip wireframe segments | `crates/render/src/rasterizer.rs` |
| `96558ca` | exact non-pow2 texel mapping, GPU-mirrored bloom, alpha-preserving post | `crates/render/src/deferred.rs` |
| `72f1b65` | restore GL state, guard depth blit, mirror multi-cascade fit | `crates/render/src/gpu_deferred.rs` |
| `eb95f91` | harden JSON, GLB, VFS, model, loader, texture parsing | `crates/asset/src/{glb,json,vfs,model,loader,texture}.rs` |

Tests run (targeted, per task; no workspace build):

- `cargo test -p ow-asset --lib` — **357 passed, 0 failed**.
- `cargo test -p ow-render` — **198 passed, 0 failed, 4 ignored**.

All findings below are in the reviewed commits' files except §External.

## Summary

| Severity | Count |
|---|---|
| High | 1 |
| Medium | 4 |
| Low | 8 |

Top finding: `eb95f91`'s new buffer-layout validation rejects all six real
Mixamo animation GLBs in the local asset tree (H1) — a regression that removes
the Prologue ped clips the loader previously read.

---

## High

### H1 — `eb95f91` rejects every Mixamo animation GLB in the tree (declared `byteLength` < BIN chunk)

- **Where:** `crates/asset/src/loader.rs:164` (call), `:456-488` (`validate_buffer_layout`, `end > buffer.byte_length` at `:479`).
- **Evidence:** Parsed all six `game/assets/animations/*.glb` (each 2,013,744 bytes): JSON declares one buffer with `byteLength = 1,892,964`, but the BIN chunk is 1,977,764 bytes and bufferViews 50–103 extend to exactly 1,977,764. Every file has **54 views** whose `byteOffset + byteLength > buffers[0].byteLength` (first: view 50, range `1,892,964..1,893,364`). The loader now returns `InvalidValue { member: "bufferViews", .. }` at parse time, so `load_glb` fails for the whole file. Before `eb95f91` there was no such check and `accessor_bytes` sliced the BIN chunk directly (`3d6a0a0:loader.rs` accessor_bytes used `self.binary`), so these files loaded and their animation samplers were readable.
- **Spec assessment:** The check is spec-literal — glTF 2.0 requires a bufferView's range to lie within its buffer's declared `byteLength`, and these files violate that (the exporter evidently emitted the mesh-sized `byteLength` and appended animation data after it). So the validation is not mathematically wrong; it is wrong *as a gate* for this loader: the backing bytes are actually present in the BIN chunk, chunk-resident data is what every other glTF loader uses (the declared length is ignored for GLB buffer 0), and the previous behaviour was correct for real-world files. The defect is validating against the *declared* length instead of the *actual backing store* the loader itself supplied to `parse_document` (`loader.rs:93` receives `binary` but never passes it to the validator).
- **Fix (in the loader, not the assets):** pass `binary` into `validate_buffer_layout`; for buffer 0 use `max(declared_byte_length, binary.len())` as the effective length (preserves every currently-accepted layout, admits the BIN-resident Mixamo views, still rejects ranges beyond both). Optionally rewrite `buffers[0].byte_length` to the effective length so downstream consumers of `GltfDocument` see a consistent document. Regenerating the six assets would also work but leaves every other file from the same exporter broken; the loader tolerance is the correct layer. Add a regression test: a GLB whose `buffers[0].byteLength` is short by the animation tail must load and expose its last accessor.

---

## Medium

### M1 — `12a17d9` PTFX demotion rule lets a false anchored curve swallow a genuine scalar run

- **Where:** `crates/asset/src/ptfx.rs:846-859` (`scalar_run_demotes`, condition `*scalar_start <= start` at `:858`), used at `:942`, phase break at `:951-953`; scalar filtering at `:423-428`.
- **Evidence:** The new rule only demotes a vector candidate when a scalar range *starts at or before* it. The mirror-image layout misdecodes: shift the existing clean-run test (`ptfx.rs:2002`) by one float — name `velocity`, one zero float of padding, then genuine scalar pairs `(0,1),(0.1,1),(0.2,1)`, then the genuine Vec3 curve. A false Vec3 candidate at the padding float reads records `(0,[0,1,0.1]), (1,[0.2,1,0]), (2,[1,0,…])` — 3 records, times strictly increasing, so `vector_run_at` accepts it. The scalar range starts 4 bytes *inside* this candidate (`scalar_start = start + 4`), so `scalar_run_demotes` returns false, the phase loop breaks accepting the false curve (`:951`), the genuine curve at +28 bytes in the same phase is never tried, and `from_image` then filters the genuine scalar run out as overlapping the accepted curve (`:425-427`). Result: wrong curve emitted, real scalar curve dropped. The rule trades the false-positive it fixed (scalar hit inside a genuine vector, its new test at `:2032`) for this false-negative; start-order alone cannot distinguish the two layouts.
- **Fix:** don't make `scalar_start <= start` a veto and don't break the phase on an inside-scalar candidate. Score candidates by scalar coverage (e.g. demote when the scalar range covers ≥1 vector record *and* starts within the candidate's first record) and keep searching the phase for a clean candidate, preferring the anchored candidate only when no clean candidate exists in the window. Add the shifted-layout fixture above as a regression test next to `curve_anchoring_prefers_a_clean_run_over_a_colliding_one`.

### M2 — `72f1b65` GL state restore covers cull + VAO only; the rest of the frame (and the pre-guard cascade setup) still clobbers caller state

- **Where:** `crates/render/src/gpu_deferred.rs:2081-2094` (guard saves only `GL_CULL_FACE` and the VAO binding); mutations it does not restore include FBO bindings/views/depth state at `:2100-2473` (leaves `GL_FRAMEBUFFER = 0` at `:2450`, own viewport at `:2451`, FXAA/copy program bound, blend disabled at `:2471`, depth test enabled with `GL_LEQUAL` at `:2472-2473`, changed clear color/depth, active texture unit left at the last `bind_unit`). Worse, `ensure_cascade_targets` runs *before* the guard is created (`:2057-2059`, called at `:2713`): it binds `GL_TEXTURE_2D_ARRAY` on the caller's active unit (`:2736`) and binds/leaves framebuffers (`:2761`, `:2776` leaves 0), so on the first multi-cascade frame the caller's FBO and texture-array binding are clobbered before anything is captured.
- **Evidence / impact:** The commit message and module doc claim caller state is "put back on every exit path". A caller that renders the deferred frame inside its own FBO pass, or with a non-default viewport/program/blend/depth-func active, silently loses that state with no error. The in-tree caller (`prologue/src/render.rs:1188`) is unaffected today only because it rebinds its PBR program afterwards (`:1196`) and *relies* on the leaked default-FBO/viewport/`GL_LEQUAL` state for its overlays — i.e. the current contract is implicit and load-bearing, which is exactly the fragility the restore work was meant to remove. The new `restore_guard_…` tests are `Cell` mocks and do not exercise any GL query/bind.
- **Fix:** move `ensure_cascade_program`/`ensure_cascade_targets` inside the guarded region, and extend the guard to capture/restore the draw+read FBO bindings, viewport, current program and active texture unit (per-unit texture bindings are conventionally the caller's responsibility). If the overlay-ready final state (default FBO, viewport, `GL_LEQUAL`) is intentional, document it as the contract on `render`/`render_with_bounds` and restore everything else; either way the pre-guard clobber in `ensure_cascade_targets` should be inside the guard.

### M3 — `eb95f91` texture checked arithmetic is incomplete: `fill_rect`/`blend_rect` (and BMP export index) still overflow `u32`

- **Where:** `crates/asset/src/texture.rs:127-146` (`(x0 + w)`, `(y0 + h)` in both rect fills), `:263` (`((y * self.width + x) * 4) as usize` in `save_to_bmp`), reached via `draw_text` at `:184-190`.
- **Evidence:** `eb95f91` hardened `new`/`set_pixel`/`get_pixel`/`blend_pixel` and BMP load/save sizing, but `TextureRgba::new(2,2)` + `fill_rect(u32::MAX - 1, 0, 10, 1, c)` panics on `x0 + w` overflow in debug builds (wraps to an empty range in release). `draw_text` feeds `fill_rect` from unchecked `cur_x + col*scale` / `cur_x += 6*scale`, so a large `start_x`/`scale` reaches the same overflow. In `save_to_bmp` the index at `:263` overflows `u32` for any texture with >1,073,741,823 pixels even though the surrounding validation (`rgba_len` at `:200`) is checked in `usize`. These are public APIs on a type whose whole point of the commit was hostile-dimension safety; `pixel_index` (`:74`) already shows the intended pattern.
- **Fix:** compute rect ends with `saturating_add` (clamped by `.min(self.width)` afterwards, preserving semantics), use `checked`/`usize` arithmetic for the BMP row index (`(y as usize * self.width as usize + x as usize) * 4`), and apply the same to `draw_text` accumulation. Add boundary tests (`fill_rect(u32::MAX, …)`, `draw_text` at `u32::MAX - 8`).

### M4 — `eb95f91` glTF validation and `accessor_bytes` ignore `bufferView.byteStride` (interleaved accessors misread, validator under-checks)

- **Where:** `crates/asset/src/loader.rs:491-526` (uses `accessor.checked_byte_length()` = `count × components × component_size`, never `view.byte_stride`), `:581-594` (`accessor_bytes` returns one contiguous slice).
- **Evidence:** For a spec-valid interleaved vertex buffer (e.g. one view, `byteStride = 32`, POSITION accessor `count = N` of `VEC3` f32), the true footprint is `(N-1)*32 + 12`, but the validator checks `N*12 <= view.byte_length` (too lax — passes layouts that overrun the view) and `accessor_bytes` returns the first `N*12` bytes, i.e. interleaved other-attribute data; `accessor_f32` then reads the wrong floats or returns `None` mid-list under the new strict loops (`:606+`). Any exporter that interleaves attributes into one view (common for vertex data) is silently misdecoded; separate-view files (Mixamo, engine exports) are unaffected, which is why no in-tree test catches it. The stride blindness is pre-existing in `accessor_bytes`, but `eb95f91` touched both functions and the new validator's doc comment ("declared buffer layout cannot be indexed safely") now overstates the guarantee.
- **Fix:** in the validator compute the strided footprint `byte_offset + (count-1)*stride + element_size` (checked) when `byte_stride` is present and `count > 0`; in `accessor_bytes`/typed readers either deinterleave using the stride or return `None` for strided accessors instead of contiguous bytes. Add an interleaved-position fixture.

---

## Low

### L1 — `eb95f91` JSON numeric hardening leaks through `get_usize` defaults in the loader

- **Where:** `crates/asset/src/json.rs:99-105` (`as_usize`), `:60-62` (`get_usize`); consumers at `crates/asset/src/loader.rs:102,116,150`.
- **Evidence:** Two edges remain. (a) Values above 2^53 are stored as `f64`, so `as_usize` returns the *rounded* value (document `9007199254740993` → `Some(9007199254740992)`) — harmless here only because such counts are then rejected against real buffer lengths, but the API silently changes the integer. (b) Optional offset fields go through `get_usize(key, 0)`: a present-but-invalid `byteOffset` (`-1`, `1.5`, `1e300`) now returns `None` from the stricter `as_usize` and silently becomes `0` instead of a typed load error — the accessor then reads from the wrong offset with no signal. (Fields parsed with `ok_or(MissingMember)` — `byteLength`, `count` — do fail, just mislabelled as "missing".)
- **Fix:** for loader offset/length members, treat present-but-invalid as `InvalidValue` (distinguish absent from unparseable); document the 2^53 exactness bound on `as_usize`.

### L2 — `eb95f91` BMP loader rejects files lacking final-row padding

- **Where:** `crates/asset/src/texture.rs:324-349` (`required = row_stride * height`, `:343` truncation check).
- **Evidence:** A 1×1 24-bit BMP carrying only its 3 pixel bytes (57-byte file, final row's 1 pad byte omitted — produced by minimal encoders; the pre-commit loop only required `width*bpp` bytes per row and tolerated this) now fails with "Truncated BMP pixel data". The required-size check should be over pixel bytes in the last row, or `row_stride*(height-1) + width*bytes_per_pixel`.
- **Fix:** compute `required` as above (still bounds the allocation by file size); keep rejecting genuinely truncated rows.

### L3 — `96558ca` `nearest_texel` u64-overflow comment is arithmetically wrong

- **Where:** `crates/render/src/deferred.rs:2560-2570`.
- **Evidence:** The comment claims "`u64` cannot overflow … the product is at most `(2 * 2^32) * 2^32 = 2^65`" — 2^65 exceeds `u64::MAX`, so the stated bound overflows. Inputs are `usize` derived from `u32` target sizes, so `nearest_texel(u32::MAX-1, u32::MAX, u32::MAX)` panics in debug / wraps in release; unreachable through allocated targets (the buffers would need exabytes), but the invariant as written is false and the function signature invites the call.
- **Fix:** compute the numerator in `u128` (one-line change) and correct the comment.

### L4 — `96558ca` quarter-mip taps still use f32 floor; parity oracle mirrors the same formula

- **Where:** `crates/render/src/deferred.rs:2653-2664` (tap selection), oracle at `:3168ff`/`:3361ff`.
- **Evidence:** The bright pass/composite were moved to exact integer `nearest_texel`, but the downsample taps still evaluate `((centre + dy*texel) * src).floor()` in `f32`, which can land just below an integer boundary and pick the neighbouring texel at odd sizes — the exact failure mode the commit fixed elsewhere. The regression test recomputes its expectation with the identical f32 expression, so it cannot detect divergence from the GPU path (whose `texture()` NEAREST evaluation in `gpu_deferred.rs:714-724` goes through hardware uv interpolation, a third rounding path). Impact is bounded to bloom taps within the parity MAE tolerance.
- **Fix:** evaluate tap indices in exact rational integer arithmetic (tap coordinate is a ratio of small integers: derive `(2y+1)/(2·dst_h) ± 1/full_h`, times `src_h`), or compute the oracle from an independent exact formulation.

### L5 — `eb95f91` VFS still allows NTFS alternate-data-stream components on Windows

- **Where:** `crates/asset/src/vfs.rs:214-222` (`is_plain_component`).
- **Evidence:** The drive check only fires when byte 1 is `:` (`"C:…"`, `"a:…"`), so `"ab:stream"` / `"x.txt:hidden"` pass as a single `Normal` component; `PathBuf::push` then treats it as ADS syntax and `resolve` (`:136`) opens `<mount>/x.txt:hidden` — an alternate stream of a mounted file, bypassing the plain-name intent (the commit's own rationale at `:210-213`). Contained within the mount, hence Low.
- **Fix:** reject any `:` inside a relative component (the root separator is already consumed by `split_once(':')` at `:94`); optionally reject trailing dots/spaces which Windows strips.

### L6 — `eff3218` RPF slow lookup returns the *last* duplicate, fast lookup returns the first

- **Where:** `crates/asset/src/rpf.rs:629-646` (slow path `(0..len).rev().find(…)` at `:643`), construction first-wins rule at `:546-553`.
- **Evidence:** `path_map` keeps only the first entry for a duplicated normalized path, and `lookup_index`'s fast path returns it. Queries that newly route to the slow path after `eff3218` (leading/trailing/mixed separators, `.`/`..`) scan in reverse and return the *later* duplicate — an entry the constructor deliberately left unaddressable (`is_addressable` uses the fast path). Same logical path, different entry depending on separator spelling.
- **Fix:** scan forward in the slow path, or restrict candidates to entries present in `path_map` buckets.

### L7 — `70e8920` YCD error precedence drops the actionable cause when ≥1 clip recovered; early-bail count understates recovery

- **Where:** `crates/asset/src/ycd.rs:320-335`.
- **Evidence:** Both branches now always return `ClipCountMismatch` once `clips` is non-empty, discarding `first_clip_error` even when that error came from a *genuine* declared clip (e.g. its name fails UTF-8 decoding) rather than a phantom — the count mismatch then reports numbers with no hint of the cause, which was the pre-commit behaviour's strength. Separately, the early bail at `:322-324` reports `recovered = max_declared + 1` even if 100 clips would have been accepted; the field reads as a total.
- **Fix:** carry both (`ClipCountMismatch` with an optional boxed first error), or keep the specific error when it is not from a phantom-tagged target; document that the early-bail `recovered` is a lower bound ("at least N").

### L8 — `72f1b65` `with_depth_readback` restores bindings only on the happy path; face argument unchecked

- **Where:** `crates/render/src/gpu_deferred.rs:5288-5319` (manual restore at `:5314-5317`, no `RestoreGuard`), `:2960` (`read_point_shadow_face(face: u32, …)` → `GL_TEXTURE_CUBE_MAP_POSITIVE_X + face`).
- **Evidence:** Unlike `with_read_framebuffer` (`:5272`, guard-based), the depth readback deletes its scratch FBO and restores bindings inline after `read()`; a panic inside the closure (e.g. a missing GL entry point in the `gl` binding) leaks the scratch framebuffer and leaves the scratch FBO bound as both targets. The public `face` parameter is unchecked: `face > 5` yields an invalid attachment (incomplete → returns 1.0, fail-safe), and `face` near `u32::MAX` overflows the addition (debug panic). Internal callers pass `0..6`.
- **Fix:** wrap the scratch FBO in a small RAII delete + reuse `RestoreGuard` for the binding restore; assert/clamp `face < 6` (return 1.0 otherwise).

---

## External (outside the reviewed commits; not counted above)

- **Prologue BMP mirror still on the old code.** `prologue/src/assets.rs:1258-1326` (`decode_bmp`, from `7cc4797`, outside this review's commit set) mirrors `TextureRgba::load_from_bmp` but was not updated by `eb95f91`: it sizes the texture from the header alone (`:1286-1303`, up to a ~4 GiB zeroed allocation from a tiny file — the header check caps pixels at `u32::MAX` bytes but never checks the file actually contains them), silently `break`s on truncated rows leaving a partial texture (`:1309-1311`), and lacks the planes/compression/dimension checks. Fed by prefetched local files, so exposure is a corrupt-file hang/OOM rather than a crash. Fix by deleting the mirror and calling a bytes-based loader in `ow-asset`, or porting the `eb95f91` checks. (Also note its comment at `:1281-1285` claiming `load_from_bmp` "shares the unchecked multiplication" is now stale.)

## Checked, no defect found

- **`55f559e` rasterizer:** finite-area / `inv_area` / edge-delta guards and per-fragment `inv_w`/depth finiteness checks are correctly placed (NaN edge weights are caught downstream by the `inv_w` guard); Liang–Barsky clipping in `clip_line_to_rect` (`rasterizer.rs:1758`) is formula-correct, rounded endpoints stay inside the rect, in-bounds segments are bit-exact for finite depths, and zero-size targets are handled (the `fb.width as i32 - 1 = -1` bbox path is rescued by the tile intersection at `:1019`). The test-helper reference rasterizer received identical guards.
- **`96558ca` alpha/SDR stage:** `sanitize_hdr` policy (NaN→0, ±inf→clamp to half-max/0) is consistent across bloom/tonemap/FXAA-on/off; alpha preservation through tonemap/FXAA/vignette/grain to `to_ldr` matches the GPU `POST_FRAGMENT` behaviour; the residual "opaque presentation" divergence is documented at `deferred.rs:1655`.
- **`72f1b65` depth blit + readbacks:** binding the default framebuffer before querying `GL_DEPTH_BITS` is correct, blit-only error attribution via `take_gl_error` drains the queue properly, and `with_read_framebuffer` (read FB + read buffer, guard-restored, draw FB untouched) is correct including on panic. `can_blit_depth`, warning latching and the VAO ownership/disarm path in `GlResources` check out; no GL context was available here, so GL-exercising tests remain the ignored suite.
- **`eb95f91` GLB chunks/JSON/model:** declared-length-as-bound, checked chunk arithmetic and termination on zero-length chunks are sound; `pad4` saturation is only reachable via the checked variant in the parser; JSON depth cap, surrogate handling, non-finite number rejection and bounded error previews are correct; `GltfAccessor` saturating accessors have no unsafe internal consumers (checked variants are used in the loader); `accessor_bytes` rejecting non-zero buffers fixes a real wrong-buffer read.
- **`eff3218` RPF core:** required slow-path routing (leading/trailing/mixed separators, empty segments) and `pos = None` resync on every post-construction read/write error path (the only `self.reader` uses are the covered ones) are correct; a failed seek also clears `pos`.
- **`70e8920` count gate:** `resolve_clip_count`/`max_plausible_clip_count` logic unchanged and correct; only the error *choice* is affected (L7).
- **`eb95f91` VFS core:** drive/rooted component rejection, empty-root rejection and Unicode case-insensitive listing all behave as intended (L5 is the remaining ADS edge).
