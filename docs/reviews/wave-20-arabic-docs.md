# Wave 20 — Arabic documentation honesty pass

Area: `lead-assets-services`. Scope: `docs/readme/README_ar.md`,
`docs/readme/BENCHMARKS_ar.md`, `docs/readme/COMPARISON_ar.md`, plus this record.
English documents (`README.md`, `BENCHMARKS.md`, `COMPARISON.md`) were read only;
they are out of scope for edits. No source file under `crates/`, `prologue/`,
`shaders/`, `src/` was touched, and no `cargo` gate other than the single
workspace test run recorded below was executed.

## 1. Why this exists

The Arabic document set carried numbers the English set no longer carries. The
English documents were audited first (dated the 2026-12-07 release run, retracted
the `< 1 ns/op` rows, and deleted the unlabelled benchmark figures from the top of
the README); the Arabic mirrors were not updated with them. A number in a document
is either true, labelled as historical, or gone. Nothing in this pass was fixed by
substituting a fresh number: where a figure could not be substantiated at HEAD it
was **deleted**, and where it is a historical run it is labelled with the run it
came from.

Method: every candidate claim was extracted per file, then checked against the
tree. Test counts were measured with the commands quoted below rather than copied
from any document (including the English ones). Benchmark figures were checked for
existence in `BENCHMARKS.md`; none were re-measured and none were invented.
Feature/citation claims were checked with `git grep`/`Select-String` against HEAD
and the current worktree.

## 2. Test-count evidence (the numbers quoted in `README_ar.md`)

Measured by me on the worktree as of **2026-12-15** (the tree as of this run; no
commit is named in the document, because the wave-20 commit does not exist yet):

```
git grep -o '#\[test\]' -- '*.rs' | wc -l    -> 3,079
  crates/   2,146
  prologue/   755
  root (src/ + tests/)  178
git grep -o '#\[ignore' -- '*.rs' | wc -l   -> 9
cargo test --workspace --no-fail-fast -j 2   -> 57 suites, 3,081 passed,
                                                0 failed, 8 ignored (exit 0)
```

The attribute count and the executed-test count are different measures and are not
expected to match: the local worktree also compiles the gitignored
`tests/gta_extract.rs` (`.gitignore:10`), so a clean clone runs one fewer test —
the same caveat the English README states. For reference, the previous commit's
tree at `547f6d4` counts 2,885 attributes; the wave-19
commit is `58eea00` and the wave-20 commit is `61d2420`, which counts 3,079.

## 3. Inventory: every falsifiable claim, with its verdict

Legend: **TRUE** = verified at HEAD, kept; **FIXED** = false, stale or
unsubstantiated, changed as described; **REMOVED** = deleted with no replacement.

### 3.1 `docs/readme/README_ar.md`

| Line | Claim (English) | Verdict | Evidence / action |
|---|---|---|---|
| 16 | Reference version of Subject A is `1.0.3411.0` | TRUE | same statement in `README.md`; a stated reference, not a measurement |
| 41 (mermaid) | VRAM manager holds a **512 MB** budget | FIXED | 512 MB is a benchmark fixture parameter (`src/bin/benchmark.rs:3487`), not an engine default and not in the English README diagram; parenthetical deleted |
| 48 (mermaid) | FrameBuffer is 640x480 | TRUE | `README.md:55` carries the same label |
| 79 | Headless/CI path generates synthetic containers when GTA 5 is absent | TRUE | mirrors `README.md:81`; carries no success-rate claim |
| 87, 89 | The workspace has **14** crates | FIXED | 15 crate directories under `crates/` (the shader crate landed in `58eea00`); the count was replaced by "one crate per subsystem, list in `Cargo.toml`" |
| 105 | `ow-net` ships RustCrypto AEAD/KEX, handshake v3, HELLO cookie enforced by default, v2 peers unchallenged | TRUE | verified in `crates/net/src/{rustcrypto,secure,session}.rs` |
| 113 | RPF TOC parse is **0.15 ms** (historical) | TRUE | `BENCHMARKS.md:38,148` |
| 113 | Archive stream is **1,303.9 MB/s** (claimed as recorded in `BENCHMARKS.md`) | REMOVED | no such figure exists in `BENCHMARKS.md`; the documented archive stream is 240.5 MB/s (§4) and 1556.8 MB/s (§7) |
| 114 | More than **1,000 textures** resident with a **512 MB** VRAM cap | FIXED | true only as the §4.5 benchmark configuration (`BENCHMARKS.md:150`); now labelled as that run's setting, and the capability sentence states a byte VRAM budget with no figure |
| 124 | 24-hour astronomical cycle | TRUE | `ow-world::environment`; matches English crate table |
| 134 | **191.9k drawables/sec** (labelled "2026-12-07 run") | FIXED | value exists exactly as 191,927 in §4.7 (`BENCHMARKS.md:168`), which is *not* the 2026-12-07 §7 run; number made exact and the label retargeted to "historical, §4.7" |
| 135 | **213 FPS** rasterizer (labelled "2026-12-07 run") | FIXED | `BENCHMARKS.md:170` (§4.7); same date-label defect as line 134 |
| 159 | Fixed simulation step of 60 Hz | TRUE | `prologue/src/app.rs:476` |
| 161-166 | F3 frame cap, F4 dead zone, F5 quick save, F9 quick load | TRUE | `prologue/src/app.rs:1246-1248,2161` |
| 163 | Settings live at `%APPDATA%\Ferge\settings.ini` | TRUE | `crates/platform/src/settings.rs:575-599`, app name passed at `prologue/src/app.rs:329` |
| 172 | **2,894** `#[test]` at `547f6d4` (crates 2,027 / prologue 680 / root 178), 7 `#[ignore]` | FIXED | the stated total contradicts its own components: 2,027+680+178 = 2,885, and a mechanical `git grep` at that commit gives 2,885. Replaced by the current worktree measurement of §2 |
| 172 | Successful-test count is machine-local; older figures superseded | TRUE | kept, mirrors the English Tests section |

### 3.2 `docs/readme/BENCHMARKS_ar.md`

| Line | Claim | Verdict | Evidence / action |
|---|---|---|---|
| 11, 13 | Archive stream is 240.5 MB/s in §4 and 1556.8 MB/s in §7 for the same 3.71 MB read; §7 is the reference on conflict | TRUE | `BENCHMARKS.md:14-15,149,229` |
| 13 | §7 is a *different, newer* run | TRUE | `BENCHMARKS.md:194-202` |
| 30, 37, 69, 74, 75 (mermaid) | `0.15 ms` parse, `83k FPS`, `512 MB`, `57.9 MB active`, `11.99 µs / 83,428 FPS headroom` | TRUE | identical labels in the English diagram (`BENCHMARKS.md:38,77,83`); the §1 caveat covers them, so they stay |
| 89, 90 | `Mat4` multiply and `Transform` composition run in **< 1 ns/op** | REMOVED | the benchmarks were optimized away; the English table deleted the rows and retracted them (`BENCHMARKS.md:98-102`). Both rows deleted, retraction note added that also records the historical §7 values (5.87 / 18.11 ns, `BENCHMARKS.md:207-208`) as historical |
| 87, 88, 99-101, 110-112, 121-123, 145-147, 154-158 | Per-subsystem throughput/latency tables (§4.1-§4.7) | TRUE | same figures as the English §4 tables |
| 155 | Geometry extraction is **100% verified** | TRUE | mirrors `BENCHMARKS.md:169`; this is a test-exactness claim, not a suite pass rate, so it stays |
| — | §4.7 lacked the provenance note for `docs/render_frame.bmp` | FIXED | added, mirroring `BENCHMARKS.md:174`; file is the synthetic showcase (`src/main.rs:416-417,423`), not GTA material |
| 169 | "The repository contains only original source code" | FIXED | false as written: 10 committed `.wav` files under `prologue/assets/audio/` and `docs/render_frame.bmp` are committed artifacts. Now says "only original source code *and artifacts generated from it*", naming `prologue/tools/gen_sfx.py` and `src/main.rs:417` |
| 171 | Headless suite tests every subsystem **at 100% success** | FIXED | unsubstantiable and removed. Now states the synthetic RPF generator and that results are not identical on every machine, with no pass rate |
| — | References to "the seventh section" with no §7 in an Arabic file of six sections | FIXED | the reference now says the section is in the English record and is not copied here |

### 3.3 `docs/readme/COMPARISON_ar.md`

| Line | Claim | Verdict | Evidence / action |
|---|---|---|---|
| 19 | Function count is an analyser estimate | TRUE | `RAGE_BINARY_NOTES.md:277` |
| 23 | `GTA5.exe` is 54,386,152 bytes | TRUE | `RAGE_BINARY_NOTES.md:14` |
| 25 | Subject B is **14** `ow-*` crates + `prologue` + root `ferge` | FIXED | 15 crates since `58eea00`; count removed, list points at `Cargo.toml` |
| 26 | 93,768 recovered procedures | TRUE | `RAGE_BINARY_NOTES.md:271` |
| 27 | 13 segments; `.data` is 19.8 MB | TRUE | `RAGE_BINARY_NOTES.md:270,260` |
| 28 | **33 DLLs, 445 imported symbols** | REMOVED | no supporting record: `RAGE_BINARY_NOTES.md:311` documents "Referenced DLL names — 54", and no symbol total exists. Count replaced by a pointer to the notes |
| 40 | Win32 layer pulls **33 libraries** (D3D9, DINPUT8, XINPUT, DSOUND) | REMOVED | same unsubstantiated count; the named libraries were kept |
| 52 | `crates/asset/src/model.rs:263-330` authors detail/wrinkle inputs | TRUE | `detail_scale`/`wrinkle_strength` at `model.rs:267-277` |
| 52 | `crates/render/src/deferred.rs:857-873` is the canonical cascade pair | TRUE | `cascade_shadow_parameters` at `deferred.rs:863` |
| 91 | ChaCha20-Poly1305/X25519 at `rustcrypto.rs:28,101`; `SecureSession(Table)` at `secure.rs:31-34`; opt-outs at `:359`/`:1462` | FIXED | HEAD has them at `rustcrypto.rs:31,110`, `secure.rs:98,101`, `session.rs:1472`; `:359` was already correct |
| 115 | `prologue/Cargo.toml:13-15` declares the Prologue binary | TRUE | verified |
| 121 | The sample "used the alternative level before the Blender export fix" | FIXED | unclear as written; rewritten from `RAGE_BINARY_NOTES.md:55-58`: the samples predate the exporter fix (18,202-triangle procedural fallback, later 19,106 triangles over eight Blender batches), so the sampled memory must not be attributed to the later run |
| 125, 126 | 11 samples; 594.7-598.7 / 794.1-798.1 / 12.625; 2358.3 / 8325.3 / 1.8125 | TRUE | `RAGE_BINARY_NOTES.md:44,52-53` |
| 128 | CPU time is the sum across threads and may exceed the interval; schedules were not equalized, so the sample decides nothing about speed or memory efficiency | TRUE | mirrors `RAGE_BINARY_NOTES.md` caveats; no comparative advantage is claimed |
| 103-111 | The eight integration test files listed in §4 | TRUE | all eight exist under `tests/` |
| 121 (§4) | No fixed test/pass counts are stated in this secondary document | TRUE | verified: this file states no suite totals |

## 4. Changes applied (old → new, verbatim)

### 4.1 `docs/readme/README_ar.md`

1. Crate count in the heading and the sentence under it.

   old:
   ```
   ## البنية المعمارية والحزم البرمجية الـ 14 (Workspace Crates)

   تم تقسيم وتصميم المحرك وفق نموذج طبقي صارم يضم **14 حزمة برمجية مستقلة**:
   ```
   new:
   ```
   ## البنية المعمارية والحزم البرمجية (Workspace Crates)

   تم تقسيم وتصميم المحرك وفق نموذج طبقي صارم يضم حزمة برمجية مستقلة لكل نظام (تُقرأ القائمة الحالية بأسمائها من `Cargo.toml`):
   ```

2. The invented archive-throughput figure and the two capability numbers.

   old:
   ```
   - قراءة وتحليل ترويسة الأرشيف وفهرس المجلدات، مع تدفق أرشيف بيانات محلي. (الأرقام التي كانت تُذكر هنا — **0.15 مللي ثانية** للترويسة و**1,303.9 ميجابايت/ثانية** للتدفق — هي قيم تشغيل 2026-12-07 المسجلة في `BENCHMARKS.md`، وليست قياسات حالية.)
   - إدارة هرم خامات متعدد المستويات (LOD Mipmaps) لأكثر من 1,000 خامة في الوقت الحقيقي، مع تفريغ ذكي للذاكرة (LRU Eviction) تحت سقف ذاكرة VRAM محدد (512 ميجابايت).
   ```
   new:
   ```
   - قراءة وتحليل ترويسة الأرشيف وفهرس المجلدات، مع تدفق أرشيف بيانات محلي. (الأرقام التي كانت تُذكر هنا — **0.15 مللي ثانية** لتحليل الترويسة، وتدفق الأرشيف **240.5 ميجابايت/ثانية** في القسم 4 و**1556.8 ميجابايت/ثانية** في القسم 7 لنفس قراءة 3.71 ميجابايت — هي قيم تشغيل تاريخية مسجّلة في `BENCHMARKS.md`، وليست قياسات حالية؛ والقسم 7 هو المرجع عند التعارض.)
   - إدارة هرم خامات متعدد المستويات (LOD Mipmaps)، مع تفريغ ذكي للذاكرة (LRU Eviction) تحت سقف ميزانية ذاكرة فيديو (VRAM) محدد بالبايت. (أما رقم الألف خامة وسقف 512 ميجابايت فهما إعداد تشغيل القياس المسجّل في القسم 4.5 من `BENCHMARKS.md`، وليسا قيمة افتراضية في المحرك ولا قياساً حالياً.)
   ```

3. Mermaid VRAM label.

   old → new: `VRAM["مدير ميزانية ذاكرة الفيديو LRU VRAM (512 MB)"]:::rust` →
   `VRAM["مدير ميزانية ذاكرة الفيديو LRU VRAM"]:::rust`

4. The two historical figures and their wrong date label.

   old:
   ```
   - فك وتفسير ملفات نماذج GTA 5 ثلاثية الأبعاد (`.ydr`) عبر محلل RSC7 نظيف (الرقم الذي كان يُذكر هنا — **191.9 ألف نموذج/ثانية** — قيمة تشغيل 2026-12-07 في `BENCHMARKS.md`، وليس قياساً حالياً).
   - خط رندرة برمجية ثلاثية الأبعاد مستقل عن العتاد بدقة 640x480 مع مخزن عمق Z-Buffer وإضاءة Blinn-Phong وتصدير مباشر للصور النقطية BMP (الرقم الذي كان يُذكر هنا — **213 إطاراً بالثانية** — قيمة تشغيل 2026-12-07 في `BENCHMARKS.md`، وليس قياساً حالياً ولا مقارنة مع GTA V).
   ```
   new:
   ```
   - فك وتفسير ملفات نماذج GTA 5 ثلاثية الأبعاد (`.ydr`) عبر محلل RSC7 نظيف (الرقم الذي كان يُذكر هنا — **191,927 نموذجاً/ثانية** — قيمة تشغيل تاريخية مسجّلة في القسم 4.7 من `BENCHMARKS.md`، وليست قياساً حالياً).
   - خط رندرة برمجية ثلاثية الأبعاد مستقل عن العتاد بدقة 640x480 مع مخزن عمق Z-Buffer وإضاءة Blinn-Phong وتصدير مباشر للصور النقطية BMP (الرقم الذي كان يُذكر هنا — **213 إطاراً بالثانية** — قيمة تشغيل تاريخية مسجّلة في القسم 4.7 من `BENCHMARKS.md`، وليست قياساً حالياً ولا مقارنة مع GTA V).
   ```

5. The test-count paragraph (see §2 for the commands behind it).

   old:
   ```
   الأرقام القابلة للعدّ آليًا في الشجرة عند `547f6d4`: **2,894** سمة `#[test]` (`crates/` 2,027، `prologue/` 680، الجذر 178) و**7** سمات `#[ignore]`. أما عدد الاختبارات الناجحة فهو خاص بالجهاز والنسخة: آخر تشغيل موثّق (2026-12-14) يظهر في قسم Tests في README الإنجليزي، وأي رقم أقدم منه (مثل 1,856 عند `556d0ed`) استُبدل به.
   ```
   new:
   ```
   الأرقام القابلة للعدّ آليًا في شجرة العمل كما كانت في 2026-12-15: **3,079** سمة `#[test]` (`crates/` 2,146، `prologue/` 755، الجذر 178) و**9** سمات `#[ignore]`؛ تُعدّ بـ`git grep -o "#[test]" -- '*.rs'`. أما عدد الاختبارات الناجحة فهو خاص بالجهاز والنسخة: شغّلنا في 2026-12-15 على جهاز تطوير Windows الأمر `cargo test --workspace --no-fail-fast -j 2` فأنتج 57 حزمة بـ**3,081** اختباراً ناجحاً و**0** فاشل و**8** متجاهل. (عدد السمات وعدد الاختبارات المنفَّذة مقياسان مختلفان: الشجرة المحلية تشمل أيضاً `tests/gta_extract.rs` غير المتعقَّب في git، فتشغيل نسخة نظيفة يقلّ اختباراً واحداً.) أما آخر تشغيل موثّق في الوثائق الإنجليزية (2026-12-14) فيظهر في قسم Tests في README الإنجليزي، وأي رقم أقدم منه (مثل 1,856 عند `556d0ed`) استُبدل به.
   ```

### 4.2 `docs/readme/BENCHMARKS_ar.md`

1. The §1 conflict warning, so no reader hunts for a §7 that this file does not have.

   old (tail of the sentence):
   ```
   ... و**1556.8 ميجابايت/ثانية** في القسم السابع لنفس القراءة البالغة 3.71 ميجابايت، لأن القسم السابع تشغيل أحدث وبإعدادات مختلفة؛ القسم السابع هو المرجع عند التعارض.
   ```
   new:
   ```
   ... و**1556.8 ميجابايت/ثانية** في القسم السابع من [السجل الإنجليزي](../../BENCHMARKS.md) لنفس القراءة البالغة 3.71 ميجابايت، لأن ذلك القسم تشغيل أحدث وبإعدادات مختلفة؛ وهو المرجع عند التعارض. (النسخة العربية هذه تحمل الأقسام 1–6 فقط، والقسم السابع — تشغيل الإصدار المؤرَّخ 2026-12-07 — مذكور في السجل الإنجليزي ولا يُعاد نسخه هنا.)
   ```

2. The two retracted `< 1 ns/op` rows, replaced by the retraction note.

   old (rows deleted):
   ```
   | **ضرب مصفوفات التحويل `Mat4`** | مدمج فورياً (Inlined) | **أقل من 1 نانوثانية** | 1,000,000 عملية |
   | **التركيب الهرمي للتحويلات `Transform`** | مدمج فورياً (Inlined) | **أقل من 1 نانوثانية** | 1,000,000 عملية |
   ```
   new:
   ```
   > **صفوف مسحوبة:** أدرجت نسخ سابقة من هذا الجدول ضرب مصفوفات التحويل `Mat4` والتركيب الهرمي للتحويلات `Transform` بزمن **أقل من 1 نانوثانية** لكل عملية. هذان الصفان غير صالحين — فقد أزالهما المحسّن البرمجي لأن ناتجهما لا يُقرأ (انظر القسم 7.1) — وقد حُذفا بدلاً من تصحيحهما برقم مُختلَق. القياس التاريخي في القسم السابع من [السجل الإنجليزي](../../BENCHMARKS.md) سجّل **5.87 نانوثانية** و**18.11 نانوثانية** لكل عملية على الترتيب، وهما أيضاً قيمتان تاريخيتان.
   ```

3. Provenance note added after the §4.7 table.

   new (added):
   ```
   > المصدر: الملف `docs/render_frame.bmp` هو المشهد الاصطناعي الذي ينتجه `src/main.rs` (`demonstrate_3d_pipeline` / `create_synthetic_rsc7_drawable`)، وليس مادة من GTA.
   ```

4. §6.1 repository-contents claim.

   old:
   ```
   1. **صفر أصول تجارية في المستودع**: يحتوي المستودع فقط على الأكواد المصدرية الأصلية. لا توجد أي ملفات أرشيف `.rpf`، أو خامات احتكارية، أو أصوات، أو مجسمات، أو أكواد C++ مفككة من Rockstar.
   ```
   new:
   ```
   1. **صفر أصول تجارية في المستودع**: لا يحتوي المستودع إلا على الأكواد المصدرية الأصلية والمخرجات المولَّدة منها — الملفات الصوتية `.wav` الملتزمة تأتي من `prologue/tools/gen_sfx.py`، و`docs/render_frame.bmp` من تشغيل العرض في `src/main.rs` (`demonstrate_3d_pipeline_to`، `:417`). لا توجد أي ملفات أرشيف `.rpf`، ولا خامات أو أصوات أو مجسمات احتكارية، ولا أكواد C++ مفككة من Rockstar.
   ```

5. §6.3 "100% success" claim.

   old:
   ```
   3. **التوافق التام مع الخوادم المستقلة (CI)**: عند تشغيل الاختبارات على أجهزة لا تحوي لعبة GTA 5، يولد المحرك تلقائياً حاويات اصطناعية في الذاكرة لاختبار كافة الأنظمة بنجاح تام بنسبة 100%.
   ```
   new:
   ```
   3. **التوافق مع بيئات البناء الآلي المستقلة (CI)**: عند تشغيل الاختبارات على أجهزة لا تحوي لعبة GTA 5، يستخدم المحرك مولّد حاويات RPF اصطناعية مدمجاً (Synthetic RPF Container Generator) ليعمل على تلك الأجهزة دون اللعبة. لا تُدَّعى نسبة نجاح كلية: النتائج ليست متطابقة على كل جهاز (انظر ملاحظة عدد الاختبارات الخاصة بالجهاز في قسم Tests في README).
   ```

### 4.3 `docs/readme/COMPARISON_ar.md`

1. Crate count in the top-level table.

   old → new: `| **الوحدات الرئيسية في المشروع** | ملف تنفيذي متجانس واحد (PE Binary) | 14 حزمة `ow-*` تحت `crates/`، بالإضافة إلى `prologue` وحزمة الجذر `ferge` |` →
   `| **الوحدات الرئيسية في المشروع** | ملف تنفيذي متجانس واحد (PE Binary) | حزمة `ow-*` لكل نظام تحت `crates/` (القائمة الحالية بأسمائها تُقرأ من `Cargo.toml`، ولا يُثبَّت عددها هنا)، بالإضافة إلى `prologue` وحزمة الجذر `ferge` |`

2. DLL and symbol counts.

   old → new: `| **الاعتماديات الخارجية (DLL Dependencies)** | **33 مكتبة DLL، تضم 445 رمزاً مستورداً** | ... |` →
   `| **الاعتماديات الخارجية (DLL Dependencies)** | مكتبات DLL المستوردة وأعداد رموزها موثّقة في [سجل الملف التنفيذي](../RAGE_BINARY_NOTES.md)؛ لا يُثبَّت عدد إجمالي هنا | ... |`

3. The same count in the layer table.

   old → new: `استدعاءات Win32 مباشرة (33 مكتبة: D3D9, DINPUT8, XINPUT, DSOUND)` →
   `استدعاءات Win32 مباشرة (منها D3D9, DINPUT8, XINPUT, DSOUND)`

4. Network code citations moved to the lines they describe at HEAD.

   old → new inside the `ow-net` paragraph: `crates/net/src/rustcrypto.rs:28,101` → `crates/net/src/rustcrypto.rs:31,110`;
   `crates/net/src/secure.rs:31-34` → `crates/net/src/secure.rs:98,101`;
   `عند :359/:1462` → `عند :359/:1472`.

5. The Blender-exporter sentence in the measurement section.

   old:
   ```
   أخذنا 11 عيّنة لكل عملية على الجهاز نفسه خلال نحو عشر ثوانٍ. شغّلنا اختبار Ferge الآلي بنسخة التطوير من دون صوت بينما كانت GTA V في الخلفية. استخدم هذا القياس المستوى البديل قبل إصلاح تصدير Blender.
   ```
   new:
   ```
   أخذنا 11 عيّنة لكل عملية على الجهاز نفسه خلال نحو عشر ثوانٍ. شغّلنا اختبار Ferge الآلي بنسخة التطوير من دون صوت بينما كانت GTA V في الخلفية. سبقت هذه العيّنات إصلاح مُصدِّر Blender: سجّل البرولوج مستوى احتياطياً إجرائياً بـ18,202 مثلث، وبعد إصلاح ترويسات GLB حمّل اختبار رندرة منفصل ثماني دفعات من Blender بـ19,106 مثلث، فلا تُنسب الذاكرة المرصودة هنا إلى ذلك التشغيل اللاحق. هذا هو السجل الأول للعمليتين، ويُحفظ كما رُصد.
   ```

## 5. Claims removed outright (no replacement number)

- `README_ar.md`: **1,303.9 MB/s** archive throughput — absent from `BENCHMARKS.md`,
  which documents 240.5 MB/s (§4) and 1556.8 MB/s (§7) for that 3.71 MB read.
- `BENCHMARKS_ar.md`: **`< 1 ns/op`** for `Mat4` multiply and `Transform`
  composition — invalid measurements (optimized away), deleted rather than
  corrected, exactly as the English table did.
- `BENCHMARKS_ar.md`: **100% success** of every subsystem on headless machines.
- `COMPARISON_ar.md`: **33 DLLs / 445 imported symbols** (twice) — no supporting
  record; `docs/RAGE_BINARY_NOTES.md:311` documents 54 *referenced DLL names* and
  no symbol total.
- `README_ar.md` / `COMPARISON_ar.md`: **14 crates** — stale since `58eea00`;
  replaced by a pointer to `Cargo.toml` rather than a new hard count, because the
  English documents state 14 as well and that table is out of my scope.
- `README_ar.md`: **2,894 `#[test]`** at `547f6d4` — replaced with a measured
  current-worktree count (2,885 is the true count at that commit).

## 6. Verified as already true (left untouched)

Dated-history labelling already present in `README_ar.md` (the 2026-12-07 values
for parse/streaming/drawables/rasterizer were already marked as recorded run
values, not current measurements); the `BENCHMARKS_ar.md` §4 tables other than
§4.1; the "100% verified" geometry-extraction row; the `Subject A` observability
caveat and the "no like-for-like benchmark platform" statement in both
`BENCHMARKS_ar.md` §1/§5 and `COMPARISON_ar.md` §5; the eight integration-suite
file names; every code citation not listed in §4 above. No Arabic sentence in the
set claimed an FPS, parity or performance advantage over GTA V; the two places
where a figure could have been read that way (`BENCHMARKS_ar.md` §1 and
`COMPARISON_ar.md` §5) already carried explicit disclaimers, and the rewritten
lines keep them.

## 7. Contradictions inside the English set (surfaced here, fixed in §9)

1. `README.md:174` states **2,894** `#[test]` attributes at `547f6d4` while the
   same sentence's components (2,027 + 680 + 178) sum to **2,885**, which is also
   what `git grep -o '#\[test\]' 547f6d4 -- '*.rs'` returns. The figure is wrong by 9
   and is now stale besides (current worktree: 3,079).
2. `COMPARISON.md:37` states **14 `ow-*` crates**, and the crate table in `README.md` (14 rows, ~`README.md:113-126`)
   carries the same claim implicitly as 14 rows; `crates/` holds **15** since
   `58eea00` added the shader crate, and neither table listed it.
3. `COMPARISON.md:40` states **33 DLLs, 445 symbols**, which no document in the
   repository supports (`RAGE_BINARY_NOTES.md:311`: 54 referenced DLL names).
4. `COMPARISON.md:113` cites `crates/net/src/rustcrypto.rs:28,101` and
   `crates/net/src/secure.rs:31-34`, which now point at the wrong lines
   (HEAD: `:31,:110` and `:98,:101`). Its `:359`/`:1472` citations are correct.
5. `docs/reviews/doc-drift.md:12` records 1,303.9 MB/s as a figure that used to be
   in the English README. It is now in neither English file — the Arabic removal
   is consistent with that, and nothing else needs to change.

## 8. Out of scope but claim-checked

`docs/BLENDER_MCP_ASSET_PIPELINE_ar.md` is an Arabic document outside
`docs/readme/`, so it was read only. It carries no test-count, pass-rate,
throughput or FPS figure for the engine: the `fps: 30` values are Blender scene
frame rates, the `100%` at line 280 is a rigging instruction, and its two numeric
citations hold — "353 bone records in `player_zero.yft`" matches
`docs/RAGE_FORMAT_NOTES.md:410,437`, and the "at least 300" recovery threshold
matches `tests/rage_real_assets.rs:319` and `crates/asset/src/rage.rs:4312`. No
change is proposed for it.

## 9. The English set was also wrong, in five places

The wave-20 brief treated the English documents as the corrected reference. Eight
of the claims in §7 show that is only partly true: the English set was audited for
benchmark attribution and legal framing (both correct — see below) but not for
counts and line citations. Ownership of `README.md`, `COMPARISON.md` and
`docs/reviews/doc-drift.md` was extended for exactly those five items. Same
standard as the Arabic pass: reduce claims rather than invent replacements, label
historical figures with the run they came from, and cite a commit only if it
resolves.

Deliberately **not** reopened, because the earlier audit settled them with
evidence: the `BENCHMARKS.md` §4/§7 attribution and its caveats, the GTA V legal
boundary in `README.md` §Legal Clean-Room Notice and `BENCHMARKS.md` §6, and the
dated-run framing of the README **Tests** section (the 2026-12-14 run, the 1,856
figure at `556d0ed`, and the gitignored-`gta_extract.rs` caveat all stay).
`docs/reviews/wave-19-hlsl.md`, `docs/reviews/hlsl-shadow-parity.md`,
`qa-prologue-render.md` and `docs/design/**` were not touched.

Numstat for this pass:

```
26  11  README.md
 4   4  COMPARISON.md
 1   1  docs/reviews/doc-drift.md
```

### 9.1 (a) `README.md` — the test count that contradicted itself

The paragraph printed 2,894 `#[test]` attributes at `547f6d4` while the numbers in
the same sentence (2,027 + 680 + 178) sum to 2,885, which is also what
`git grep -o '#\[test\]' 547f6d4 -- '*.rs'` returns. The figure was corrected to
what the commit actually holds and the paragraph was then brought to the current
tree the way the Arabic README was.

old:
```
The tree at `547f6d4` carries 2,894 `#[test]` attributes
(`crates/` 2,027, `prologue/` 680, root `src/`+`tests/` 178) and 7 `#[ignore]`
attributes (`git grep -o '#\[test\]' 547f6d4`, `git grep -n '^\s*#\[ignore'
547f6d4 -- '*.rs'`; an unescaped `#[ignore` is a character class in ripgrep and is
rejected outright, so count the attribute form). The
attribute count is mechanically countable; the pass count is
whatever your machine reports, so only labelled runs are quoted. An earlier
1,856 figure measured at `556d0ed` (2026-12-10) is superseded by the 2026-12-14
run and is no longer presented as the current count.
```
new:
```
The tree that run was measured against (`547f6d4`) carries 2,885 `#[test]`
attributes (`crates/` 2,027, `prologue/` 680, root `src/`+`tests/` 178 — the parts
sum to 2,885; this paragraph printed 2,894 until wave 20, which no count of that
commit supports) and 7 `#[ignore]` attributes (`git grep -o '#\[test\]' 547f6d4 --
'*.rs'`, `git grep -n '^\s*#\[ignore' 547f6d4 -- '*.rs'`; an unescaped `#[ignore`
is a character class rather than a literal, so
count the attribute form). An earlier 1,856 figure measured at `556d0ed`
(2026-12-10) is superseded by the 2026-12-14 run and is no longer presented as the
current count.

On the worktree as of **2026-12-15** the same commands return 3,079 `#[test]`
attributes (`crates/` 2,146, `prologue/` 755, root `src/`+`tests/` 178) and 9
`#[ignore]` attributes (`git grep -o '#\[test\]' -- '*.rs'`, `git grep -n
'^\s*#\[ignore' -- '*.rs'`), while `cargo test --workspace --no-fail-fast -j 2` on
that worktree reported 57 suites, 3,081 passed, 0 failed and 8 ignored. No commit is
named for that pair: it describes a tree that was not committed when the numbers
were taken, and naming a hash that does not resolve would repeat the defect this
paragraph is repairing. The two counts are different measures and need not agree —
the attribute count covers tracked files only, while the run also compiles the
gitignored `tests/gta_extract.rs` (`.gitignore:10`), so a clean clone runs one fewer
test. The attribute count is mechanically countable; the pass count is whatever your
machine reports, so only labelled runs are quoted.
```

The sentence that followed repeated the `gta_extract.rs` caveat, so the duplicate
was removed: `... The count depends on local tests and assets. It includes the
local, gitignored \`tests/gta_extract.rs\` extraction test, so a clean clone runs one
fewer test. \`tests/rage_real_assets.rs\` has 11 tests; ...` became `... The count
depends on local tests and assets. \`tests/rage_real_assets.rs\` has 11 tests; ...`.
Every other caveat in that paragraph is unchanged.

### 9.2 (b) `COMPARISON.md` — the crate count, and the missing shader crate

`COMPARISON.md:37` carried the "14" figure. Cut rather than corrected, because the
count moves every wave and the English documents are not the place to enumerate it.

old → new:
```
| Top-level units | 1 monolithic executable | 14 `ow-*` crates under `crates/`, plus `prologue` and the root `ferge` package |
```
→
```
| Top-level units | 1 monolithic executable | one `ow-*` crate per subsystem under `crates/` (the current list is `Cargo.toml`, not a count restated here), plus `prologue` and the root `ferge` package |
```

`README.md` had no "14" sentence; the claim was implicit in a 14-row table that
omitted the shader crate. The table's other rows were checked and hold (each names
a subsystem and, where given, a commit that resolves), so the fix is a **row**, not
a smaller table:

new row (after `ow-platform`) and a reworded closing line:
```
| `ow-shader` | HLSL → SPIR-V → GLSL authoring path beside the Rust-embedded GLSL: shells out to the Vulkan SDK tools (`dxc`, `spirv-val`, `spirv-cross`, `glslangValidator`), links no crates, returns a typed `ToolchainAbsent` state instead of panicking when they are missing, and verifies translated output against a sha256 golden set (`58eea00`) |
```
```
The workspace builds one `ow-*` crate per subsystem under `crates/` — the current
list is `Cargo.toml`, not a count restated here. It also builds `ferge-prologue`
...
```
Evidence for the row: `crates/shader/src/lib.rs:1-23` (translation path, shell-out
tool list, `ToolchainAbsent`, `golden`/`sha256` modules, no dependencies in
`crates/shader/Cargo.toml`), crate landed in `58eea00`.

### 9.3 (c) `COMPARISON.md` — the DLL and symbol counts

Restated as what the notes actually record, with the citation, and the invented
pair named as retracted rather than silently swapped. Both places that carried it
were fixed.

old → new (`:40`):
```
| External library deps | **33 DLLs, 445 symbols** | ... |
```
→
```
| External library deps | **54 referenced DLL names** (`docs/RAGE_BINARY_NOTES.md:311`; the notes record no imported-symbol total, and earlier versions of this table stated 33 libraries / 445 symbols, which nothing in the repository supports) | ... |
```
old → new (`:52`):
```
| Platform / OS | direct Win32 (33 DLLs: D3D9, DINPUT8, XINPUT, DSOUND) | ... |
```
→
```
| Platform / OS | direct Win32 (including D3D9, DINPUT8, XINPUT, DSOUND) | ... |
```

No reconciled figure was invented: 54 is the number of *referenced DLL names* the
notes count, not an import count, and the row says so.

### 9.4 (d) `COMPARISON.md` — the stale network citations

old → new:
```
(`crates/net/src/rustcrypto.rs:28,101`, type aliases `SecureSession`/`SecureSessionTable` in `crates/net/src/secure.rs:31-34`)
```
→
```
(`crates/net/src/rustcrypto.rs:31,110`, type aliases `SecureSession`/`SecureSessionTable` in `crates/net/src/secure.rs:98,101`)
```

The rest of that paragraph was re-checked against the current worktree and holds:
`crates/net/src/session.rs:393` is the line that sets
`hello_cookie: role == SessionRole::Server`, `Session::without_hello_cookie` is at
`:359` and `SessionTable::without_hello_cookie` at `:1472`, and
`crates/net/src/transport.rs:10` is the AIMD doc comment. `prologue/src/netplay.rs:1-37`
still carries the "not a playable two-peer mode" limits inside those 37 lines.

### 9.5 (e) `docs/reviews/doc-drift.md` — consistency only

The row describing the pre-audit state said the README carried "240.5 MB/s (but
also 1,303.9 MB/s in the same README)". That second figure no longer exists in
either language, so the row now records the removal instead of presenting it as a
live claim.

old → new: `RPF 240.5 MB/s (but also 1,303.9 MB/s in the same README)` →
`RPF 240.5 MB/s (a 1,303.9 MB/s figure also appeared in that README; wave 20 removed
it from both the English and Arabic sets, so it is history here and no longer a live
claim)`.

### 9.6 Claims that are now simply gone from the English set

- **`2,894` `#[test]` attributes** — replaced by the true 2,885 for `547f6d4` plus
  measured current-worktree counts. The 2,894 figure is not restated anywhere.
- **`14` crates** — no count anywhere in the English set; both documents now point
  at `Cargo.toml`.
- **`33 DLLs, 445 symbols`** — both occurrences gone. The count was not replaced
  with a reconciled import figure, because none exists: the only number the
  repository supports is the notes' 54 *referenced DLL names*, and that is what the
  row now says.
- **`1,303.9 MB/s`** — not reintroduced; `doc-drift.md` mentions it only as a
  removed historical figure.
