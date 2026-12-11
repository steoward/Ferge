# Grand-V gap-analysis sync — HEAD `e2d6e63` (2026-12-12)

Docs-only resync by the Ferge documenter. Exclusive ownership honoured:
only `docs/GRANDV_GAP_ANALYSIS.md` and this report
(`docs/reviews/gap-analysis-sync.md`) were written by this sync. No other
file was modified, no mutating git command was run, and nothing was
deleted. The untracked `docs/reviews/qa-wave14-merges.md` visible in
`git status` predates this sync (present at sync start) and was not
touched.

Method: read `AGENTS.md`, `docs/agent-dispatch.md`, `docs/ROADMAP.md`,
`README.md` and `docs/GRANDV_GAP_ANALYSIS.md`; checked every
"Ferge lacks X" claim in that file against code at HEAD `e2d6e63`
(file:line below, plus the real introducing/wiring commit where the
claim flipped); `git log`/`git show --stat` for the wiring commits.
One targeted test run was made (below); no full suite was run.

## Counting method and inventory

One inventory row = one distinct capability claim about Ferge, grouping
its restatements (§2 table, §3, §4.5, §5, §6). Restatements do not
double-count.

| ID | Claim (grouped restatements) | Status at `e2d6e63` | Evidence |
|---|---|---|---|
| G1 | Pacing: fixed 60 Hz step presented as always-60 FPS (§3.1, §4.5, §6) | **Done** (interactive loop) | `prologue/src/app.rs:283-287,374-391,1077-1082`; wiring `01d6d32`, pacer hardening `e2d6e63` (`crates/platform/src/pacing.rs:270-314,337-364`) |
| G2 | No save game (§3.2, §4.5, §6) | **Done** | `prologue/src/app.rs:1050-1076,1108-1158`; `crates/gameplay/src/save.rs:344-354`; wiring `01d6d32` |
| G3 | Settings unchangeable / hardcoded (§3.3) | **Partial** | Consumed: `prologue/src/app.rs:247,258,284,486-504,1084-1089`. Not consumed/exposed: `width/height` from CLI (`prologue/src/app.rs:194-197`), `fullscreen/render_scale` INI-only (`crates/platform/src/settings.rs:24-28,246-250`; VIDEO page TAA-only `prologue/src/menu.rs:842-856`) |
| G4 | Gamepad not connected: no XInput read, radial dead zone, rumble (§3.4, §4.5, §5.3, §6) | **Done** | `prologue/src/input.rs:63-116`; `prologue/src/app.rs:670-691,1184-1192,1084-1089`; `crates/platform/src/xinput.rs:135-145,253-276`; merge `e715d23`, app wiring `01d6d32` |
| G5 | Web launcher / hosting / Wasm target (§2, §6) | **Still missing** | No Wasm member/dependency in `Cargo.toml:9-25`; only `#[cfg(target_arch = "wasm32")]` stripe guard at `crates/render/src/rasterizer.rs:331-336` |
| G6 | Multiplayer in Prologue (§2, §6) | **Still missing** | `ow-net` is a workspace crate (`Cargo.toml:23`) but `prologue/Cargo.toml:17-29` has no `ow-net` dependency and `prologue/src` has no `ow_net` reference |
| G7 | Touch support (§6) | **Still missing** | Only `DeviceType::Touch` at `crates/input/src/device.rs:8` (enum `:4-10`); no `Touch` in `prologue/src` |
| G8 | YCD per-frame packed decoding (summary) | **Still missing** | Header-only parser `crates/asset/src/ycd.rs:1-8`; per-frame decoding explicitly not implemented `:50-56`; header parser `69cdfa0` |
| G9 | Real GTA/YSC code execution (summary: synthetic VM) | **Still missing** | Synthetic YSC-like VM `crates/gameplay/src/script.rs:373` onward; introduced `ca5e0b7` |
| G10 | In-game settings menu (already marked done in §2/§6) | **Done** (re-verified) | Pages `prologue/src/menu.rs:747,843,858,903` (multi-page UI `1053a4f`); persisted `crates/platform/src/settings.rs:234-294`, `prologue/src/app.rs:486-498` |
| G11 | Content/art maturity is the biggest gap (§6) | **Unverified** | Qualitative superlative; no comparable content/art metric exists in this repo |

**Counts: verified done 4 (G1, G2, G4, G10) / partial 1 (G3) /
still missing 5 (G5–G9) / unverified 1 (G11). Total inventory 11.**
G10 was already marked done before this sync; it is counted as
verified-done and was re-verified, not newly closed.

## Changed claims (old text → new text, with evidence)

1. **Header: date and scope note.**
   - Old: `آخر تحديث: 2026-12-09` (no sync scope).
   - New: `آخر تحديث: 2026-12-12 — مُزامَن مع HEAD e2d6e63` plus a note
     that every Ferge-lacks claim was re-checked at HEAD, that the
     Grand-V side was not re-verified (no Grand-V checkout in this
     workspace), and that Subject-A figures in README/BENCHMARKS remain
     illustrative estimates, not measurements — this file adds none.
   - Evidence: `README.md:99` (Subject-A illustrative-estimate
     disclaimer); workspace glob for `**/Grand-V/**` returned nothing.

2. **§2 note after the table: Prologue linking.**
   - Old: `ربطها بحلقة Prologue لم يتم بعد (انظر 4.5 و6)` ("linking save,
     pacing and XInput to the Prologue loop has not been done yet").
   - New: linking **is** done in the app (`01d6d32` for quick save/pacing/
     XInput wiring, `e715d23` for the XInput→`PlayerInput` merge); only
     the breadth of exposed/consumed video settings remains partial.
   - Evidence: `prologue/src/app.rs:283-287,670-691,1052-1090,1108-1158`;
     `prologue/src/input.rs:63-116`; `git show --stat 01d6d32`
     (subject: "fixed-step pacing, quick save/load and XInput wiring in
     the app"), `e715d23` ("native XInput polling … merged into
     PlayerInput").

3. **§3.1 status (old text kept as history, status line added).**
   - Old: fixed `dt = 1.0/60.0` loop presented as 60 FPS, with the
     144 Hz / wrong-cap / hitch consequences, stated in present terms.
   - New: same history, plus `✅ مغلقة في حلقة Prologue التفاعلية` with
     the pacer wiring, `F3` cap cycling, commits `01d6d32`/`e2d6e63`,
     and the precise caveat that the `smoke`/`--frames` path is
     deliberately unpaced (`prologue/src/app.rs:355,392-398`).
   - Evidence: `prologue/src/app.rs:374-391`;
     `crates/platform/src/pacing.rs:270-314,337-364,391-396`.

4. **§3.2 status (old text kept as history, status line added).**
   - Old: `كل التقدم … كان يضيع عند إغلاق النافذة` with no current state.
   - New: `✅ مغلقة` — `F5`/`F9` quick save/load into the active
     per-mode slot, with the menu-open/`smoke` exclusions stated.
   - Evidence: `prologue/src/app.rs:1050-1076,1108-1158`;
     `crates/gameplay/src/save.rs:344-354`; commit `01d6d32`.

5. **§3.3 status (old absolute claim → partial).**
   - Old: `الدقة 1280×720، وvSync معطّل، والحد 60، وحساسية اليد ثابتة —
     كلها مكتوبة في الكود` presented as the current state.
   - New: `⚠️ جزئية` — volume/mute/sensitivity/invert-Y/bindings/TAA,
     persisted `vsync`, frame cap (`F3`) and gamepad dead zone (`F4`)
     are changeable and consumed, but window `width/height` still come
     from CLI and `fullscreen`/`render_scale` are INI fields with no
     menu row and no consumption in `prologue/src`.
   - Evidence: `prologue/src/app.rs:194-197,247,284,486-504,1077-1089`;
     `crates/platform/src/settings.rs:24-28,246-250`;
     `prologue/src/menu.rs:842-856`; `settings.video.` search in
     `prologue/src` returns only `vsync`/`taa`/`frame_cap` lines.

6. **§3.4 status (old text kept as history, status line added).**
   - Old: `لا شيء يقرأ XInput، ولا توجد منطقة ميتة نصف قطرية، ولا اهتزاز`.
   - New: `✅ مغلقة` — poll+merge every frame, decaying rumble applied,
     `F4` dead-zone cycling; merge `e715d23`, app wiring `01d6d32`.
   - Evidence: `prologue/src/input.rs:63-116`;
     `prologue/src/app.rs:670-691,1084-1089,1184-1192`;
     `crates/platform/src/xinput.rs:135-145,253-276`.

7. **§4.2 consumption note (example unchanged, note added).**
   - Old: INI example (`width/height/vsync/frame_cap/render_scale`)
     with atomic-write and clamping bullets, implying crate-level
     support only.
   - New: added bullet stating consumption scope — Prologue currently
     consumes only `vsync`/`frame_cap`/`taa` from `[video]`, not
     `width/height` (CLI) or `fullscreen/render_scale` (see §3.3/§6).
   - Evidence: `crates/platform/src/settings.rs:222-231,234-294`;
     `prologue/src/app.rs:194-197,247,258,284`.

8. **§4.5 settings persistence and the "not linked yet" list.**
   - Old: `وعند الإغلاق تُكتَب من جديد` ("rewritten on exit") and the
     three bullets `غير المربوط بعد بحلقة Prologue`: no `F5`/`F9`, loop
     "ما تزال بخطوة ثابتة 60 Hz وإيقاع pace_frame بلا حد قابل للتبديل",
     "لا استطلاع XInput بعد", input "لوحة مفاتيح وفأرة فقط"; table row
     `تعديل أي خيار` ("editing any option").
   - New: settings are written **where they change**, not on exit;
     the three bullets are replaced by a linked-now table (save
     `F5`/`F9`, pacing + `F3`, XInput poll/rumble + `F4`) with the
     `smoke`/menu-open caveats; the edit row is narrowed to options
     actually shown in the menu, with the VIDEO-page-TAA-only caveat.
   - Evidence: `prologue/src/app.rs:240-266,276-278,283-287,374-391,
     410-413,486-504,670-691,962-966,1052-1158`;
     `prologue/src/menu.rs:590,747,843,858,903,1013`;
     commits `01d6d32`, `e715d23`.

9. **§5 item 3 parenthetical.**
   - Old: `(ربطها بـPrologue لم يتم بعد)` ("its Prologue link not done yet").
   - New: linked, with poll/merge and rumble references.
   - Evidence: `prologue/src/app.rs:670-691,1184-1192`.

10. **§6 table (every row rewritten with status at HEAD).**
    - Menu row: was `✅ مغلقة` without references → kept done, now with
      page/persistence references (`prologue/src/menu.rs:747,843,858,903`;
      `crates/platform/src/settings.rs:234-294`;
      `prologue/src/app.rs:410-413,486-498`).
    - Linking row: old `الحزم جاهزة ومختبَرة …؛ الربط بحلقة اللعبة لم يتم`
      → `✅ مغلقة` with `01d6d32`/`e715d23` and app/input references
      (G1+G2+G4).
    - New partial row `اتساع إعدادات الفيديو` (G3) — see item 5 above.
    - Web launcher row: old `غير منفّذ — لا هدف WebAssembly في المشروع`
      → `❌ ما تزال مفقودة`, now noting the sole `cfg(wasm32)` guard is
      not a web target/launcher (`Cargo.toml:9-25`,
      `crates/render/src/rasterizer.rs:331-336`).
    - Multiplayer row: old `غير منفّذ في Prologue — حزمة ow-net … موجودة
      بلا واجهة لعب` → kept still-missing, now evidenced by the missing
      `ow-net` dependency (`prologue/Cargo.toml:17-29`) and absence of
      `ow_net` in `prologue/src`.
    - Touch row: old `غير منفّذ — متغيّر Touch … فقط` → kept
      still-missing, pinned to `crates/input/src/device.rs:4-10` (`:8`).
    - New rows: YCD per-frame decoding still missing
      (`crates/asset/src/ycd.rs:50-56`, header parser `69cdfa0`) and
      real GTA/YSC code still missing (`crates/gameplay/src/script.rs:373`
      onward, synthetic VM from `ca5e0b7`) — both already stated in the
      summary, now also explicit in §6.
    - Content/art row: old `يبقى الفارق الأكبر مقابل مشروع قائم على
      بيانات GTA V` (asserted) → `⚠️ غير مُتحقق منه`, kept only as an
      editorial qualitative note, neither asserted nor refuted by code.

11. **§7 verification note.**
    - Old: commands and test-coverage prose only.
    - New: added that at this sync (HEAD `e2d6e63`)
      `cargo test --test native_runtime_tests` alone was run —
      14 passed, 0 failed — and that no new full-suite count is claimed.
    - Evidence: test run in this sync (14 tests listed in
      `tests/native_runtime_tests.rs:31,50,70,88,107,120,140,165,187,227,
      257,286,303,338`); menu coverage by test names at
      `prologue/src/menu.rs:1793,1826,1990,2024,2083` (read, not run).

Re-verified unchanged (no text change): §4.1 pacing details
(`crates/platform/src/pacing.rs:27-36,124-150,171-182,337-364`),
§4.3 save format (`crates/gameplay/src/save.rs:14-16,184-225,344-397,
417-471`), §4.4 XInput crate details
(`crates/platform/src/xinput.rs:32-33,120-145,253-276,326-333`), and
the summary workspace count (`Cargo.toml:9-25`: 14 `ow-*` members plus
`prologue`, root package `ferge` at `Cargo.toml:1-6`).

## Could not verify

- **All Grand-V-side statements** (§1, the Grand-V column of §2, §3
  comparisons, §5 browser claims): no Grand-V checkout exists in this
  workspace, so they were not re-verified and are now labelled as such
  in the document header. Only the Ferge side was checked, per task.
- **G11 content/art superlative**: no comparable metric in-repo;
  marked unverified in the document, not asserted.
- **Clean-room summary claim** ("no protected assets in the repo"):
  not a lacks-claim and not audited repo-wide in this sync; left
  unchanged and excluded from the inventory counts.
- **Full test suite**: not run. Only `cargo test --test
  native_runtime_tests` (14 passed). Menu tests in
  `prologue/src/menu.rs` were read by name/line, not executed.
- **Absence claims G5/G6/G7** rest on HEAD searches: workspace
  `Cargo.toml` membership/dependencies, `wasm|wasm-bindgen|web-sys`
  (only the rasterizer `cfg` guard), `ow_net` in `prologue/src` (none),
  and `Touch` in `crates/input/src` (enum only) / `prologue/src`
  (none). A feature added outside those searched surfaces would not
  have been seen; within the searched surfaces the absence is exact.

## Files changed

- `docs/GRANDV_GAP_ANALYSIS.md` — header/scope note, §2 note, §3.1–§3.4
  status lines, §4.2 note, §4.5 rewrite, §5.3 parenthetical, §6 table,
  §7 run note.
- `docs/reviews/gap-analysis-sync.md` — this report (new).
