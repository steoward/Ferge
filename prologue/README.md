# Prologue — Ludendorff 2004

لعبة مستقلة مبنية على محرك **Ferge**، تعيد بناء المهمة الأولى (Prologue) من GTA V:
سرقة بنك لودندورف في نورث يانكتون عام 2004 — من المشهد الافتتاحي، إلى الخزنة،
إلى تبادل إطلاق النار في العاصفة الثلجية، إلى الهروب بسيارة الـSUV واصطدام القطار.

اللعبة في مجلد منفصل تمامًا (`prologue/`) ولا تعتمد على كود العرض التجريبي المحذوف، وتُبنى
كعضو مستقل في الـworkspace باسم `ferge-prologue`. أصول GTA V المستخرجة تبقى في
`game/assets` للقراءة فقط.

![لقطة من المهمة](docs/gameplay.png)

---

## التشغيل السريع

```bash
cargo run --release -p ferge-prologue
```

أو بالنقر المزدوج على `prologue/Launch_Prologue.bat`.

### التحكم

| المفتاح | الوظيفة |
|---|---|
| `W A S D` | الحركة |
| الفأرة | النظر |
| `Shift` | عدو |
| `Space` | قفز / فرامل يد في السيارة |
| زر الفأرة الأيمن | تصويب |
| زر الفأرة الأيسر | إطلاق النار |
| `E` | تفاعل (زرع C4، جمع المال) / ركوب السيارة |
| `F` | دخول/خروج المركبة |
| `R` | تذخير — وعلى شاشة الفشل: إعادة من آخر checkpoint |
| `Esc` | قائمة الإيقاف/الإعدادات (استئناف، مستوى الصوت، كتم، حساسية الفأرة، إعادة checkpoint، خروج) |
| `↑/↓` و `←/→` و `Enter` | التنقل داخل القائمة وتعديل القيم وتأكيدها |

### سطور الأوامر المفيدة

```bash
cargo run --release -p ferge-prologue -- --smoke --frames 3600 --screenshot prologue\smoke.bmp
```

`--smoke` يشغّل المهمة كاملة بمدخلات مبرمجة ويتحقق من ترتيب المراحل، ثم يخرج بـ0
عند النجاح. الخيارات الأخرى: `--width`, `--height`, `--assets`, `--no-audio`,
`--splash`, `--help`.

---

## المهمة

| # | المرحلة | الهدف |
|---|---|---|
| 0 | ColdOpen | مشهد افتتاحي سينمائي (8 ثوانٍ، `Space` يتخطاه) |
| 1 | FollowTrevor | اتبع Trevor إلى الكاونتر |
| 2 | HostageControl | صوّب على الرهائن حتى يستسلموا |
| 3 | PlantC4 | اذهب إلى الخزنة واضغط `E` |
| 4 | BlowVault | ابتعد أكثر من 4.5 م وأطلق النار |
| 5 | CollectCash | اجمع 170٬000 دولار من ثلاثة أكوام |
| 6 | PoliceArrival | مشهد وصول الشرطة |
| 7 | StreetShootout | اقتل 6 شرطيين ثم اذهب إلى الـSUV |
| 8 | Getaway | قُد مسافة 300 م عبر البلدة |
| 9 | TrainCrossing | انجُ من القطار (slow-mo ثم اصطدام) |
| 10 | Passed | لوحة النتائج |

الفشل يحدث عند موت اللاعب أو تدمير السيارة، ويُستعاد من آخر checkpoint بالضغط على `R`.

---

## الأصول (خط الإنتاج)

اللعبة **لا تُرفق أي ملف من GTA V**. تقرأ ملفات المستخدم المحلية إن وُجدت، وتستخدم
مستوى إجرائيًا كاملًا إن لم توجد — والمنطق نفسه في الحالتين.

```bash
# 1) بناء كل الأصول (نماذج + أنسجة + أصوات + مستوى Blender)
python prologue\tools\build_assets.py

# 2) التحقق فقط
python prologue\tools\build_assets.py --check

# 3) وضع CI (بدون GTA V): ينجح ويعلن fallback
python prologue\tools\build_assets.py --check --allow-missing
```

| المرحلة | الأداة | الناتج |
|---|---|---|
| حل المسارات | `tools/gta_paths.py` | `FERGE_GTA_ROOT` ← تثبيت GTA V ← `game/assets/extracted` |
| النماذج | `tools/convert_models.py` | `assets/local/models/*.bin` (FERGEMSH) |
| glTF | `tools/bin_to_glb.py` | `assets/local/glb/*.glb` |
| الأنسجة | `tools/convert_textures.py` + `tools/dds_decode.py` | `assets/local/textures/*.bmp` |
| الأصوات | `tools/gen_sfx.py` | `assets/audio/*.wav` (تركيب من stdlib، مرخّص لنا) |
| المستوى | `tools/blender/build_level.py` | `assets/generated/level*.glb` + `level.json` |

كل مرحلة تكتب `.stamp` في `assets/local/.stamps/`، فإعادة التشغيل بدون تغيير المدخلات
لا تفعل شيئًا.

### بناء المستوى في Blender

```bash
"C:\Program Files\Blender Foundation\Blender 5.2\blender.exe" --background --factory-startup ^
  --python prologue/tools/blender/build_level.py -- ^
  --assets prologue/assets/local --out prologue/assets/generated
```

السكربت يبني لودندورف من نفس جدول الإحداثيات الموجود في `src/level.rs`، ويُخبز لون كل
مادة في سمة `Col` (FLOAT_COLOR)، ثم يصدّر عبر `ferge_gta_pipeline.export_gta_glb`
بأساس `ferge`. مخطّط `level.json` موجود في `assets/schema/level.schema.json`.

### أين تُخزَّن الملفات

| المسار | في git؟ |
|---|---|
| `assets/audio/*.wav` | ✅ نعم (مُولَّدة إجرائيًا) |
| `assets/schema/level.schema.json` | ✅ نعم |
| `assets/local/` | ❌ مستثنى (بيانات المستخدم) |
| `assets/generated/` | ❌ مستثنى (ناتج البناء) |

---

## المعمارية

```
src/
  main.rs        نافذة + حلقة 60 هرتز ثابتة + سطر الأوامر
  app.rs         المالك: يجمع كل الأنظمة، update/render
  assets.rs      تحميل النماذج والأنسجة + بدائل إجرائية
  level.rs       التخطيط الإجرائي والثوابت (المصدر المرجعي)
  level_data.rs  قراءة level.json من Blender
  mission.rs     آلة حالات المهمة + checkpoints + أحداث
  actors.rs      اللاعب، الرفاق، الرهائن، الشرطة
  vehicles.rs    SUV، المطاردة، القطار
  weapons.rs     hitscan، ذخيرة، ارتداد
  collision.rs   كبسولة ضد AABB، ray tests
  camera.rs      شخص ثالث / تصويب / مركبة / سينمائي
  render.rs      VBO ثابت للمستوى + ديناميكي للفاعلين
  hud.rs         خط 5×7، هدف المهمة، النتائج
  fx.rs          ثلج، وميض، انفجارات، دم
  audio.rs       winmm PlaySoundW (no-op رشيق عند الغياب)
  smoke.rs       مدخلات مبرمجة للاختبار الآلي
```

الخطوة الزمنية ثابتة (`FIXED_DT = 1/60`) وكل الأنظمة تفترضها، فالسلوك حتمي
و`--smoke` يعطي النتيجة نفسها في كل تشغيل.

---

## الاختبارات

```bash
cargo test -p ferge-prologue
```

- `tests/level_tests.rs` — ثوابت التخطيط: الجدران، الكاونتر، فتحة المرور، باب الخزنة،
  الطريق، العالمات، مسارات الكاميرا، مسار الهروب. يعمل على النسختين (الإجرائية وBlender).
- `tests/mission_tests.rs` — لعب المهمة كاملة بلا واجهة رسومية: كل المراحل بالترتيب،
  179٬000 دولار، فتح الخزنة، قتل الشرطة المطلوبين، الموت ثم استعادة الـcheckpoint.
- `tests/smoke_render.rs` — يحتاج GPU (مُستثنى افتراضيًا):

```bash
cargo test -p ferge-prologue --test smoke_render -- --ignored --nocapture
```

---

## الأداء

في وضع release على Radeon RX 580 / OpenGL 4.6: تشغيل دخان كامل (3٬121 إطارًا) انتهى في
41 ثانية، أي ≈13 مللي ثانية/إطار عند 1280×720 بما فيها الإقلاع (الميزانية 16.6 مللي ثانية
لـ60 هرتز). المستوى يُبنى في VBO ثابت مرة واحدة، ويُعاد بناؤه فقط عند فتح الخزنة
(`MissionEvent::LevelDirty`).

---

## القيود

- **Windows فقط** حاليًا (Win32 + WGL).
- الصوت: مزج برمجي متعدد الأصوات مع تموضع ثلاثي الأبعاد وتلاشٍ حسب المسافة، يُشغَّل عبر `waveOut` من `winmm`.
- الحركة إجرائية (لا هيكل عظمي متحرك) — الأجزاء تتحرك ككتل.
- لا توجد حيوانات أو مرور عام؛ البلدة خلفية ساكنة.

---

# Prologue — Ludendorff 2004 (English)

A standalone game built on the **Ferge** engine that re-creates the first
mission of GTA V: the Ludendorff bank robbery in North Yankton, 2004 — cold
open, vault, blizzard shootout, SUV getaway and the train crash.

It lives in its own crate (`prologue/`, package `ferge-prologue`) and does not
depend on the removed showcase; it only reuses the extracted GTA V asset pool in
`game/assets` read-only.

## Run

```bash
cargo run --release -p ferge-prologue
```

Or double-click `prologue/Launch_Prologue.bat`.

**Controls:** `WASD` move · mouse look · `Shift` sprint · `Space` jump/handbrake ·
RMB aim · LMB fire · `E` interact/enter · `F` enter/exit vehicle · `R` reload
(and retry on the fail screen) · `Esc` pause/settings menu (resume, volume, mute,
mouse sensitivity, restart checkpoint, quit) · arrows + `Enter` navigate it.

## Mission stages

`ColdOpen → FollowTrevor → HostageControl → PlantC4 → BlowVault → CollectCash →
PoliceArrival → StreetShootout → Getaway → TrainCrossing → Passed`

Death or a destroyed SUV fails the mission; `R` restores the last checkpoint.

## Assets

No GTA V data is shipped or committed. The game reads user-owned local files at
runtime when they exist and falls back to a complete procedural level otherwise —
the mission script never branches on the source.

```bash
python prologue\tools\build_assets.py               # build everything
python prologue\tools\build_assets.py --check       # verify only
python prologue\tools\build_assets.py --check --allow-missing   # CI fallback mode
```

| Stage | Tool | Output |
|---|---|---|
| path resolution | `tools/gta_paths.py` | `FERGE_GTA_ROOT` → install → `game/assets/extracted` |
| meshes | `tools/convert_models.py` | `assets/local/models/*.bin` (FERGEMSH) |
| glTF | `tools/bin_to_glb.py` | `assets/local/glb/*.glb` |
| textures | `tools/convert_textures.py`, `tools/dds_decode.py` | `assets/local/textures/*.bmp` |
| audio | `tools/gen_sfx.py` | `assets/audio/*.wav` (stdlib synthesis, ours) |
| level | `tools/blender/build_level.py` | `assets/generated/*.glb` + `level.json` |

Each stage writes a `.stamp`, so re-running with unchanged inputs is a no-op.
`assets/local/` and `assets/generated/` are gitignored; only the procedural WAVs
and the JSON schema are committed.

### Blender level build

```bash
"C:\Program Files\Blender Foundation\Blender 5.2\blender.exe" --background --factory-startup ^
  --python prologue/tools/blender/build_level.py -- ^
  --assets prologue/assets/local --out prologue/assets/generated
```

The script builds Ludendorff from the same coordinate table as `src/level.rs`,
bakes each material colour into a `Col` FLOAT_COLOR attribute, and exports
through `ferge_gta_pipeline.export_gta_glb(basis="ferge")`. The manifest is
validated by `assets/schema/level.schema.json`.

## Tests

```bash
cargo test -p ferge-prologue
cargo test -p ferge-prologue --test smoke_render -- --ignored --nocapture   # needs a GPU
```

## Performance

Release build on a Radeon RX 580 / OpenGL 4.6: the full smoke run (3,121 frames)
finishes in 41 s, ≈13 ms/frame at 1280×720 including start-up, inside the
16.6 ms budget for 60 Hz. Static geometry is uploaded to one VBO once and
rebuilt only when the vault opens.

## Limitations

Windows only (Win32 + WGL) · software-mixed positional audio through `winmm`
`waveOut` · procedural (rather than skeletal) character animation · static
background town.
