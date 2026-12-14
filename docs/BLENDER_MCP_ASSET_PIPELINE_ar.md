# خط إنتاج الأصول والأنميشن عبر Blender MCP — دليل الإنتاج بمستوى Rockstar

دليل كامل قائم على الأدلة لإنشاء نماذج ثلاثية الأبعاد وشخصيات ومركبات وأسلحة
وخصائص وخامات وأنميشنات متوافقة مع GTA 5 / RAGE باستخدام Blender عبر بروتوكول
Model Context Protocol.

البيانات أدناه موسومة حيث تختلف أدلتها: `[verified]` تعني مستخرجة من مورد
GTA 5 حقيقي مسمّى وموثّقة في
[`RAGE_FORMAT_NOTES.md`](RAGE_FORMAT_NOTES.md) (الذي يميّز بدقة أكبر بين
test-verified / observed-once)؛ و`[inference]` تعني اصطلاحاً لخط الإنتاج أو
تفسيراً في الإضافة أو هذا الدليل، غير مثبت مباشرة. وعلى وجه الخصوص، موقع
قناع القنوات لكل عظم، وادعاء أن هذا القناع هو كيفية إبقاء RAGE حجم المقاطع
صغيراً، واكتمال قائمة الهيكل الأساسي المختصرة في §2.2، وقراءة مسافة LOD
`9998` بمعنى "لا تتبدّل أبداً" كلها **[inference]** ما لم يذكر قسمٌ خلاف ذلك.
القارئ على جانب المحرك موجود في `crates/asset/src/rage.rs` (قارئ الهيكل
العظمي فيه يترك قناع القنوات عند صفر — §2.3)، وجانب Blender في
`tools/blender_mcp/`.

---

## 0. ما معنى "بمستوى Rockstar" فعلياً

محتوى بمستوى Rockstar ليس تقنية واحدة، بل **عقد** بين خمس طبقات يجب أن تصمد
في الوقت نفسه:

| الطبقة | قاعدة Rockstar | أين تنكسر أولاً |
| --- | --- | --- |
| **الظل الخارجي (Silhouette)** | يجب أن تُقرأ الشخصية كشكل أسود عند 200 بكسل | ملابس مفرطة التفاصيل، نسب خاطئة |
| **انضباط LOD** | أربع مستويات خطأ *مكاني* محدود | نفس الشبكة تُستخدم لكل المسافات |
| **ميزانية الخامات** | عدد قليل من الأطلس، محشو بإحكام، مع mip | خامات 2K لكل مادة، بلا أطلس |
| **الوزن (Skinning)** | أربعة تأثيرات لكل رأس، وزن يدوي، بدون تشويه | وزن تلقائي، خياطة غير متناظرة |
| **الحركة** | مقاطع مؤلَّفة بأقنعة قنوات لكل مفصل **[inference]** (§2.3)، 30 هرتز | فيزياء مخبوزة بدل الكيفريمات

جانب المحرك في هذا المستودع ينفّذ بالفعل طبقات **الوزن** و**سلسلة LOD**
و**مزج الأنميشن** (`ow-animation`). كان ينقصه طبقة الأصول: تخطيط حاوية RAGE،
صيغة الرؤوس الحقيقية، والهيكل العظمي الحقيقي. هذا خط الإنتاج يوفّرها.

---

## 1. التثبيت

### 1.1 Blender

Blender **5.2 LTS** مثبّت في:
`C:\Program Files\Blender Foundation\Blender 5.2\blender.exe`

إضافة خط الإنتاج في:
`tools/blender_mcp/blender_addon/ferge_gta_pipeline.py`

طريقتان للتحميل:

* **دائم** — `Edit > Preferences > Add-ons > Install…` واختر الملف، ثم فعّل
  *Ferge GTA Pipeline*.
* **لكل جلسة** — شغّل:
  `blender.exe --python tools/blender_mcp/blender_addon/ferge_gta_pipeline.py -- --serve`

الخيار `--serve` يفتح مقبس أوامر JSON على `127.0.0.1:9876`
(يمكن تجاوزه بـ `FERGE_BLENDER_PORT`).

### 1.2 خادم MCP

`tools/blender_mcp/server.py` خادم MCP يعمل عبر stdio ويحوّل كل استدعاء أداة
إلى مقبس Blender.

```powershell
python -m pip install mcp
python tools/blender_mcp/server.py
```

تسجيله في عميل MCP (مثل `opencode`):

```json
{
  "mcp": {
    "ferge-blender": {
      "type": "local",
      "command": ["python", "D:/Projects/OpenWorldEngine/tools/blender_mcp/server.py"],
      "environment": {
        "FERGE_BLENDER_EXE": "C:/Program Files/Blender Foundation/Blender 5.2/blender.exe",
        "FERGE_BLENDER_AUTOSTART": "1"
      }
    }
  }
}
```

مع `FERGE_BLENDER_AUTOSTART=1` يشغّل الخادم Blender بنفسه إن لم يكن المقبس
مفتوحاً.

### 1.3 التحقق من التثبيت

```powershell
python tools/blender_mcp/smoke_test.py
```

 يقوم الاختبار بتشغيل Blender حقيقي وتجاوز كامل سطح الأوامر:

```
ok  conventions: 40 bones, 41 face morphs
ok  rig.humanoid: 40 bones
ok  rig.face: 42 morph targets
ok  rig.vehicle: 7 bones
ok  scene.info: 3 objects
ok  mesh.bounds: radius 0.2078
ok  anim.build_clip: a_jog_idle
ok  export.rage_descriptor: …\face.rage.json
ok  export.glb: 10532 bytes
ok  mesh.prepare
all checks passed
```

---

## 2. ورقة مرجعية سريعة لقواعد RAGE

اقرأ هذا مرة واحدة؛ القواعد أدناه اصطلاحات أدوات ما لم تكن موسومة
`[verified]`.

### 2.1 تخطيط الرؤوس — "GTAV1" بخطوة 60 بايت

| # | القناة | النوع | البايت | الإزاحة |
| --- | --- | --- | --- | --- |
| 0 | الموضع Position | 3 × `f32` | 12 | 0 |
| 1 | أوزان الدمج BlendWeights | 4 × `u8` مُطبَّعة | 4 | 12 |
| 2 | فهارس الدمج BlendIndices | 4 × `u8` | 4 | 16 |
| 3 | العمادي Normal | 3 × `f32` | 12 | 20 |
| 4 | اللون Colour0 | 4 × `u8` مُطبَّعة | 4 | 32 |
| 5 | الإحداثيات TexCoord0 | 2 × `f32` | 8 | 36 |
| 6 | المماس Tangent | 4 × `f32` | 16 | 44 |

**أقصى أربعة تأثيرات عظمية لكل رأس.** الأوزان مخزَّنة كبايتات مُطبَّعة، أي أن
الدقة 1/255 — وزن أصغر من ~0.004 يساوي صفراً عملياً. لا تعتمد أبداً على تأثر
خامس.

### 2.2 تسمية العظام

| البادئة | العائلة | تُحرَّك بالمقاطع |
| --- | --- | --- |
| `SKEL_` | الهيكل الأساسي | نعم |
| `IK_` | أهداف Kinematics العكسي | لا |
| `PH_` | العظام الفيزيائية | لا (محاكاة) |
| `MH_` / `SM_` / `SPR_` / `RB_` | الملابس | نعم، بواسطة المقطع |
| `FACIAL_` | أهداف Morph لشكل الوجه (Shape Keys) | عبر أوزان Morph |
| `Trap_` / `FX_` / `Bag*` / `Harness_*` | الإكسسوارات | غالباً لا |

الشجرة أدناه هي **المجموعة الأساسية المختصرة التي يسلّمها خط الإنتاج هذا**
(`GTA_HUMANOID_BONES` في الإضافة): الأسماء ملاحَظة في `player_zero.yft`
**[verified]**، لكن تقديم هذه المجموعة المختصرة كهيكل شخصية حقيقية كامل هو
**[inference]** — فهي ليست تماماً كما يظهر ملف شخصية حقيقي.
`RAGE_FORMAT_NOTES.md` §6 يسجّل 353 سجل عظم في `player_zero.yft` (اختبار
الاسترداد يؤكّد 300 على الأقل عند وجود الأصول)، وسلاسل أصابع اليد فيه تمتد
`00–02, 10–12, 20–22, 30–32, 40–42` لكل يد، بينما القائمة المختصرة أدناه
تُبقي فقط `Finger00 → 01 → 02` لكل يد:

```
SKEL_ROOT
└── SKEL_Pelvis
    ├── SKEL_Spine0 → SKEL_Spine1 → SKEL_Spine2 → SKEL_Spine3
    │   ├── SKEL_Neck_1 → SKEL_Head
    │   ├── SKEL_L_Clavicle → SKEL_L_UpperArm → SKEL_L_Forearm → SKEL_L_Hand
    │   │   └── SKEL_L_Finger00 → 01 → 02
    │   └── SKEL_R_Clavicle → SKEL_R_UpperArm → SKEL_R_Forearm → SKEL_R_Hand
    │       └── SKEL_R_Finger00 → 01 → 02
    ├── SKEL_L_Thigh → SKEL_L_Calf → SKEL_L_Foot → SKEL_L_Toe0
    └── SKEL_R_Thigh → SKEL_R_Calf → SKEL_R_Foot → SKEL_R_Toe0
```

بالإضافة إلى `IK_Root` و`IK_Head` و`IK_L_Hand` و`IK_R_Hand` و`IK_L_Foot`
و`IK_R_Foot` و`PH_L_Hand` و`PH_R_Hand` و`PH_L_Foot` و`PH_R_Foot`.

### 2.3 قناع قنوات الحركة لكل مفصل **[inference]**

جدول البتات هذا اصطلاح خط إنتاج Blender نفسه (`BoneChannelMask` في
`crates/asset/src/rage.rs` و`BONE_CHANNEL_BITS` في الإضافة):

```
RotX=1  RotY=2  RotZ=4  TransX=8  TransY=16  TransZ=32  Unk0=64
```

في اصطلاح خط الإنتاج هذا، العظم الموسوم `RotX|RotY|RotZ` يُعامَل كعظم
مدفوع بالدوران. **[inference]** **غير مثبت** أين — أو ما إذا كان — يُخزَّن
قناع كهذا داخل سجل عظم `gr::Skeleton` البالغ 80 بايت:
`RAGE_FORMAT_NOTES.md` §6/§9 يسجّلان الموقع مجهولاً (ادعاء `+0x70` السابق
يقع خارج السجل ولذلك سُحب)، والقارئ المسترد (`walk_bone_array` في
`rage.rs`) يثبّت `BoneChannelMask(0)`. وبالمثل، ادعاء أن هذا القناع هو ما
يبقي بيانات مقاطع RAGE صغيرة — أي أن المقطع يخزّن فقط القنوات التي
يستعملها المفصل — هو **[inference]** لا حقيقة مستردة: ترميز المقاطع
المحشو لكل إطار ما زال مدرجاً كمجهول في §9 من
`RAGE_FORMAT_NOTES.md`.

### 2.4 سلسلة LOD

أربع مستويات: **عالٍ / متوسط / منخفض / منخفض جداً**. **[verified]** في ملف
`carbine` القابل للرسم، جميع مسافات التبديل الأربع المسجّلة `9998`،
والمستوى العالي مُعلَّم (`flags = 5`) بينما الثلاثة الأخرى `0` (مُتحقق في
الاختبارات مقابل نسخة CodeWalker؛ `RAGE_FORMAT_NOTES.md` §3).
**[inference]** قراءة `9998` بمعنى "لا تتبدّل أبداً"، وتعميمها كافتراضي
للأسلحة والخصائص عموماً، تفسيرٌ — ملاحظة الـ carbine وحدها لا تثبت هذه
الدلالة. الشخصيات والمركبات تستبدل أول ثلاث قيم بمسافات حقيقية (أرقام
30 م / 120 م / 400 م في مواضع أخرى من هذا الدليل إرشاد خط إنتاج، لا ثوابت
مستردة).

### 2.5 الخامات

| المُحدِّد (Sampler) | اللاحقة | المعنى |
| --- | --- | --- |
| `DiffuseSampler` | — | Albedo |
| `DiffuseExtraSampler` | — | Albedo ثانٍ (مثل طبقة الضرر) |
| `DetailSampler` | — | خريطة التفاصيل عالية التردد |
| `BumpSampler` | `_n` | خريطة النورمال |
| `SpecSampler` | `_s` | خريطة الـ Specular / الـ Roughness |
| `TextureSamplerDiffPal` | `_dpal` | القناع / لوحة الألوان |

### 2.6 إطار الإحداثيات

Blender و RAGE و GTA 5 تتشارك **نفس** الإطار (X يمين، Y أمام، Z أعلى). ابنِ
في Blender تماماً كما تفعل لأي لعبة أخرى؛ المُصدِّر يتكفّل بتبديل محور
واحد إلى glTF.

---

## 3. سطح أوامر MCP

| الأداة | الأمر | الغرض |
| --- | --- | --- |
| `blender_conventions` | `conventions` | قراءة القواعد التي يطبّقها هذا البناء |
| `blender_scene_reset` | `scene.reset` | تفريغ المشهد قبل أصل جديد |
| `blender_scene_info` | `scene.info` | سرد الكائنات والإجراءات والخامات ومجموعات الرؤوس |
| `blender_build_humanoid_rig` | `rig.humanoid` | إنشاء هيكل `SKEL_*` |
| `blender_build_face_rig` | `rig.face` | إنشاء شبكة أهداف `FACIAL_*` |
| `blender_build_vehicle_rig` | `rig.vehicle` | إنشاء عظام المركبة المساعدة |
| `blender_prepare_vertex_data` | `mesh.prepare` | إنشاء اللون/المماس، وتقليم الأوزان |
| `blender_build_lods` | `mesh.lods` | بناء سلسلة LOD رباعية |
| `blender_compute_bounds` | `mesh.bounds` | حساب حدود RAGE |
| `blender_build_clip` | `anim.build_clip` | إنشاء إجراء 30 هرتز باسم GTA |
| `blender_export_animation` | `anim.export` | تقرير القنوات لكل مفصل |
| `blender_export_glb` | `export.glb` | تصدير glTF متوافق مع RAGE |
| `blender_export_rage_descriptor` | `export.rage_descriptor` | واصف الـ Drawable بصيغة JSON |

---

## 4. خط إنتاج الشخصيات

### 4.1 ترتيب العمليات

```
1. scene.reset
2. rig.humanoid                       ← هيكل SKEL_*
3. نمذجة جسم الشخصية يدوياً في Blender
4. تسمية مجموعات الرؤوس بعد العظام
5. mesh.prepare                       ← اللون، المماس، تقليم الأوزان
6. rig.face                           ← أهداف Morph للوجه
7. mesh.lods                          ← LOD0..LOD3
8. mesh.bounds                        ← حدود الـ Drawable
9. تأليف مقاطع الأنميشن
10. anim.export                       ← تقرير القنوات لكل مفصل
11. export.glb + export.rage_descriptor
```

### 4.2 قواعد النمذجة التي تحدد إن كانت ستبدو بمستوى Rockstar

* **ابنِ بمقياس 1:1 بالمتر.** شخصيات GTA 5 حوالي 1.80 م. كود التصادم
  والكاميرا في المحرك يفترضان وحدات مترية؛ جذر مُكبَّر يجعل الشخصية تسبح
  في الأرض.
* **أبقِ الحوض عند Z = 0.98.** في بيانات RAGE الحقيقية تقع مستوى أقدام
  الشخصية عند `Z = 0.98` في فضاء الأصل. ضع الهيكل بحيث تكون نواعد القدمين
  عند `Z = 0.98` فوق أصل الأصل.
* **افصل عظام الملابس.** عظام الملابس (`MH_*`) والقمصان (`SM_*`) والأشرطة
  (`RB_*`) يجب أن موجودة على الهيكل حتى لو كانت الملابس ساكنة؛ نظام
  الأنميشن يبحث عنها بالاسم.
* **لا تترك الوجه كخامة مطبوطة.** GTA 5 يمزج أهداف Morph حقيقية. سلّم
  Shape Keys باسم `FACIAL_*`.

### 4.3 قواعد الوزن

* **وزن يدوياً، بقاعدة 40%.** الرؤوس المتأثرة بعظم واحد أو اثنين في النموذج
  المحترَف؛ ميزانية أربعة تأثيرات شبكة أمان لا هدف.
* **تناظر الأوزان.** كل زوج `Left`/`Right` يجب أن تكون أوزانه متناظرة وإلا
  تشوّهت الشخصية تحت الأنميشن.
* **ثبّت المفاصل.** رؤوس الكوع والركبة والرسغ والكاحل يجب أن تكون 100%
  على المفصل نفسه وإلا انهارت الأطراف.
* **صفر تأثير الجذر على الرأس.** أي رأس موزّع جزئياً على `SKEL_ROOT` سيسبح
  عند دوران الشخصية.
* `mesh.prepare` يقلّم إلى أربعة تأثيرات ويعيد التطبيع، لكنه لا يصلح
  الأوزان السيئة — يضمن فقط أن التخطيط قانوني.

### 4.4 أهداف الوجه

شبكة الوجه تحمل Shape Key واحداً لكل اسم `FACIAL_*`. التسمية صارمة:
`FACIAL_<جانب>_<خاصية>`، الجانب `{L, R}`، والخاصية من مفردات ثابتة
(`eyelidUpper`، `eyelidLower`، `eyeball`، `lipUpper`، `lipLower`،
`lipCorner`، `cheekInner`، `cheekOuter`، `noseBridge`، `noseTip`، `jaw`،
`chin`، `chinSide`، `chinSkinTop`، `chinSkinMid`، `chinSkinBottom`، `ear`،
`earLower`، `forehead`، `underChin`، `jawRecess`، `masseter`، `temple`،
`eyelashUpperOuter`، `eyelashLowerOuter`، `skull`، `nostrilThickness`،
`noseLower`، `noseUpper`، `tongueA`…`tongueE`).

استدعِ `blender_conventions` للحصول على القائمة الدقيقة التي يحملها هذا
البناء.

### 4.5 LOD الشخصيات

| LOD | ميزانية المثلثات | ملاحظات |
| --- | --- | --- |
| 0 (عالٍ) | 8 k – 25 k | وجه كامل، أصابع كاملة، كل الملابس |
| 1 (متوسط) | 3 k – 8 k | وجه مبسّط، أصابع مدموجة |
| 2 (منخفض) | 800 – 2 k | بلا وجه، اليدان ككتل |
| 3 (منخفض جداً) | 200 – 600 | أطراف أسطوانية، بلا ملابس |

`mesh.lods` يقلّص بنسبة، لكن **التقليل يدمّر الأوزان اليدوية**. للشخصيات
ابنِ المستويات الدنيا يدوياً وأعد وزنها.

---

## 5. خط إنتاج المركبات

### 5.1 مجموعة العظام

```
CHASSIS
├── WHEEL_FL → STEER_FL
├── WHEEL_FR → STEER_FR
├── WHEEL_RL
└── WHEEL_RR
```

`STEER_*` هو محور التوجيه؛ والعجلة تدور حول محورها.expects محرك اللعبة في
`prologue/src/vehicles.rs` تسمية متسقة لمحاور العجلات كي يستطيع تدويرها
وتوجيهها.

### 5.2 قواعد المركبات

* **افصل الهيكل عن الزجاج.** الزجاج يُرسم باستدعاء منفصل بمُ shaders
  مختلف؛ العُرف في GTA 5 هو خانة خامة منفصلة بسطح منخفض Roughness وشفافية
  منخفضة.
* **اطبع التعليق الفارسي.** يجب أن تكون محاور العجلات في مركز العجلة، ومركز
  الأصل في منتصف المسافة بين المحورين، ليضع محرّك الفيزياء الهيكل على
  الأرض.
* **أبقِ تلامس الإطار عند Z = 0.** المركبات تُؤلَّف بحيث تلامس الإطارات
  على مستوى الأرض.
* **ناظر اليسار/اليمين** كما في الشخصيات.

### 5.3 LOD المركبات

| LOD | المسافة | الميزانية المعتادة |
| --- | --- | --- |
| 0 | 0 م | 40 k – 120 k مثلث |
| 1 | 60 م | 12 k – 30 k |
| 2 | 180 م | 3 k – 8 k |
| 3 | 500 م | 600 – 2 k |

---

## 6. خط إنتاج الأسلحة

الأسلحة أبسط الحالات، وهي الحالة التي غطّاها الهندسة العكسية أكثر من غيرها.

* شبكة واحدة، استدعاء رسم واحد، **رؤوس GTAV1 بخطوة 60 بايت**.
* تخطيط `GTAV1` يتضمن أوزان الدمج والفهارس، فالأسلحة يمكن إرفاقها بعظم
  اليد واتباع الأنميشن.
* مجموعة الخامات: `NAME` و`NAME_n` و`NAME_s` و`NAME_dpal`.
* مسافات LOD كلها `9998` **[verified]** في الـ carbine الملاحَظة؛ و"السلاح
  لا يتبدّل أبداً" **[inference]** (§2.4).
* مجموعة عظام السلاح (`Gun_Root`، `Gun_GripL`، `Gun_GripR`، `Gun_Breach`،
  `Gun_Cock1`، `WAPClip`، `WAPGrip`، `WAPScop`، `WAPSupp`) تخصّ السلاح لا
  الشخصية: تُربَط وقت التشغيل بعظم يد الشخصية. **[inference]** هذه
  القائمة اصطلاح خط إنتاج؛ `RAGE_FORMAT_NOTES.md` لا يسجّل أي عدد مداخل
  لهيكل الـ carbine يدعمها.

في `w_ar_carbinerifle.ydr` يسترد القارئ **عدد معاملات خامات `6`**
**[verified]** (عدد المعاملات عند `+0x10` في مدخل الـ shader هو 16 لذلك
المدخل)، مطابقاً لربط الـ samplers الستة فيه.

---

## 7. خط إنتاج الخصائص

* شبكة واحدة، خامة واحدة، بلا هيكل عظمي.
* مسافات LOD كلها `9998` إلا إذا كان العقار كبيراً (مبنى يحصل على منحدر
  حقيقي). **[inference]** `9998` هنا افتراضي خط الإنتاج هذا منقولاً من
  ملاحظة الـ carbine (§2.4)، لا ثابت مسترد للخصائص.
* تُحسب الحدود بـ `mesh.bounds`؛ فهي تغذّي نظام البث، فحد خاطئ يعني أن
  العقار يظهر متأخراً أو لا يظهر إطلاقاً.

---

## 8. خط إنتاج الأنميشن

### 8.1 تسمية المقاطع

أسماء مقاطع GTA 5 بصيغة `a_<عائلة>_<تنويعة>`:

```
a_idle          a_walk_fwd      a_run_fwd        a_jog_idle
a_sprint        a_crouch_idle   a_climb_up       a_step_01
```

الإضافة تنشئ إجراءات بهذا التسمية وتضع عليها `rage_fps = 30`.

### 8.2 معدل الإطارات

**مقاطع أنميشن GTA 5 تعمل بـ 30 هرتز.** إذا كان مشهد Blender يعمل بـ 24
أو 60، يجب إعادة أخذ عيّنات المقطع إلى 30 هرتز قبل التصدير وإلا ظهرت
الشخصية بسرعة خاطئة. إعدادات `export_force_sampling` و`export_bake_animation`
موجودة لهذا الغرض تحديداً.

### 8.3 أقنعة القنوات

استخدم `anim.export` بعد مفتاح المقطع. فهو يعرض، لكل عظم لمسه المقطع، قناع
قنوات وعدد الكيفريمات. **[verified]** اشتقاق هذا التقرير من منحنيات
f-curves في Blender (منحنى الموقع يضيف قنوات `Trans*` الثلاث كلها، ومنحنى
الدوران قنوات `Rot*` الثلاث كلها) سلوك أداة هذه الإضافة
(`export_animation_clip`)؛ أما **[inference]** أن RAGE يخزّن قناعاً كهذا
أو يستعمله فغير مثبت (§2.3):

```json
{
  "action": "a_walk_fwd",
  "fps": 30,
  "bones": [
    { "bone": "SKEL_L_Thigh", "channels": ["RotX","RotY","RotZ"],
      "channel_mask": 7, "keyframes": 24 }
  ],
  "keyframes": 312
}
```

القواعد:

* مفصل يدور فقط يجب أن **لا** يحتوي على أي مفتاح Location. قناع تقرير
  Blender مشتق من الكيفريمات، فمفتاح Location زائد على المعصم يضيف
  `TransX|TransY|TransZ` لذلك التقرير **[سلوك أداة verified]**؛ أما كونه
  يضخّم مقطع RAGE حقيقياً فهو **[inference]** (§2.3).
* استخدم إجراءً واحداً لكل مقطع، واجعل نطاق الإجراء ضيقاً. إجراء يمتد من
  الإطار 1 إلى 250 بينما مفاتيحه بين 20 و70 يهدر ذاكرة المقطع ويكسر نوافذ
  المزج.
* المقاطع الحلقية يجب أن يتطابق فيها الإطار الأول مع الأخير. GTA 5 يمزج
  بين مقطعين؛ الطقطقة عند نقطة الوصل سببها اختلاف الإطارين.

### 8.4 المزج في المحرك

حزمة `ow-animation` في المحرك تنفّذ نموذج المقطع الذي ينتجه هذا الخط:

* `AnimationClip` مع `TransformTrack` لكل من الترجمة/الدوران/المقياس؛
* استيفاء `Step` و`Linear` و**Cubic Hermite**، مع slerp دائم للـ
  quaternions؛
* أشجار مزج `Blend1D` و`Blend2D` و`Additive` و`CrossFade`؛
* وزن خطي (Linear Blend Skinning) بأربعة تأثيرات.

مسار الاستيراد الذي يغذّيها هو `crates/asset/src/rage.rs` → `RageSkeleton` →
`ow_animation::Skeleton`.

---

## 9. خط إنتاج الخامات

### 9.1 الدقة والعدد

| فئة الأصل | حجم الأطلس | العدد |
| --- | --- | --- |
| سلاح | 2048 × 2048 | 1 – 2 |
| مركبة | 2048 × 2048 | 2 – 4 |
| شخصية | 2048 × 2048 | 4 – 8 (لكل زيّ) |
| عقار | 1024 – 2048 | 1 – 3 |

### 9.2 قواعد الحشو

* **خامة واحدة لكل منطقة في الأطلس**، مع هامش 4 بكسل لمنع تسرّب الـ mip.
* **أبقِ جزر UV داخل ربع واحد لكل خامة** إذا كان المحرك يستخدم إعادة
  توزيع أرباع؛ فـ `export_gta_real_models.py` في هذا المستودع يطبّق إعادة
  توزيع من هذا النوع (`uv_offset + uv * uv_scale`)، لذا يجب أن يتّفق تخطيط
  الأطلس مع الإحداثيات.
* **ولّد mips حتى 1×1** بمرشّح box، ولا تدع أي مستوى mip يعبر حدود جزيرة.
* **خرائط النورمال** يجب أن تكون في فضاء Tangent وباصطلاح OpenGL (+Y
  لأعلى)، مطابقةً لقناة `Tangent` التي يقرأها المحرك.

### 9.3 فضاء الألوان

* `DiffuseSampler`: sRGB.
* `BumpSampler` (`_n`): خطي، لا يُصحَّح بـ gamma إطلاقاً.
* `SpecSampler` (`_s`): خطي.
* `TextureSamplerDiffPal` (`_dpal`): خطي؛ هو قناع لا لون.

تستخدم `crates/render/src/material.rs` تسلسل Metallic-Roughness،
بينما تستخدم GTA 5 خريطة Specular. اجسر بين الاثنين في الخامة: اعتبر `_s`
مصدر الـ Specular/الـ Roughness، واستخرج منه زوج Metallic-Roughness.

### 9.4 تأليف مدخلات التفاصيل للمسار المؤجل

يقرأ مسار الهندسة المؤجل خريطتين اختياريتين لكل مادة: خريطة ألوان تفاصيل
(Detail Albedo) تُسحب عند `uv * detail_scale` وتُضرب في الألوان الأساسية
(`crates/render/src/gpu_deferred.rs:271`)، وخريطة نتوءات تجاعيد (Wrinkle Normal)
في فضاء الظل تُدمج في الظل الطبيعي بوزن `wrinkle_strength` مقيّد بين `0..=1`
(`crates/render/src/gpu_deferred.rs:280-290`). تُؤلَّف القيمتان لكل مادة في glTF
داخل كائن `extras` الخاص بالمادة (`crates/asset/src/model.rs:263-330`، ويقرأه
`crates/asset/src/loader.rs:189`):

```json
"extras": { "detail_scale": [4.0, 2.0], "wrinkle_strength": 0.25 }
```

* يقبل `detail_scale` مصفوفة من مكوّنين (تكراراً لكل محور) أو رقماً واحداً يُستخدم
  على المحورين. هو مضاعِف لإحداثيات UV المؤلَّفة، لذا `[4, 2]` تكرّر خريطة
  التفاصيل أربع مرات أفقياً ومرتين رأسياً؛ والقيم الأكبر تعطي تفاصيل عالية
  التردد أدق. ولا يتأثر أي material لا تربط خريطة تفاصيل.
* `wrinkle_strength` هو وزن دمج خريطة نتوءات التجاعيد وليس مضاعِفاً لخريطة
  التفاصيل: القيمة `0` تُبقي الظل الطبيعي كما هو، و`1` هي القوة الكاملة، ولا
  أثر له إن لم تُربط خريطة تجاعيد (`u_has_wrinkle` لا يُضبط إلا عند ربطها).
* المفتاحان اختياريان ومستقلان. القيم الغائبة أو ذات النوع الخطأ (مصفوفة بطول
  خاطئ، نص، `null`، رقم خارج نطاق `f32`) تُهمَل عند التحميل، فتحتفظ المادة بقيم
  المحرك الافتراضية (`detail_scale` تساوي `(1.0, 1.0)` و`wrinkle_strength` تساوي
  `1.0`)، ويحافظ أي GLB قديم بلا `extras` على مظهره السابق. ويُنقّي المُصيِّر
  القيم على مستوى الخاصية كذلك: أي مكوّن `detail_scale` غير منتهٍ يصبح `1.0`، وأي
  `wrinkle_strength` غير منتهٍ يصبح `0.0`
  (`crates/render/src/gpu_deferred.rs:1014-1018`)، فتُعطّل القيمة الخاطئة الأثر بدل
  إفساد المادة.
* تحمل مادة الـPrologue القيمتين إلى مساري الـGPU والأمامي
  (`prologue/src/assets.rs:86-101`)؛ ولا شيء من ذلك يُؤلَّف داخل قواميس خامات
  `.ytd`، إذ لا يوجد فيها حقل لأي من القيمتين.

---

## 10. التصدير

### 10.1 ما يكتبه المُصدِّر

`export.glb` يستخدم **كاتب glTF مكتوباً خصيصاً** بدل مُصدِّر Blender العام،
حتى:

* تكون مجموعة السمات بالضبط `POSITION, NORMAL, TANGENT, TEXCOORD_0, COLOR_0,
  JOINTS_0, WEIGHTS_0`؛
* تكون `JOINTS_0` من نوع `VEC4` بـ `UNSIGNED_BYTE` مطابقةً لفهارس العظام
  ذات 4 بايت في GTA؛
* تكون `WEIGHTS_0` من نوع `VEC4` بـ `FLOAT` مطبَّعة بمجموع 1؛
* يحتفظ المماس باتجاهه في `w`؛
* لا يعتمد التصدير على سياق النافذة في Blender، فيعمل في الوضع headless
  أيضاً.

يقرأ المحرك هذا الملف عبر محمّل glTF في `ow-asset` الذي يقرأ بالفعل
الـ skins والـ joints والـ weights.

### 10.2 واصف الـ Drawable

`export.rage_descriptor` يكتب JSON يعكس سجل `gr::Drawable`. مسافات `9998`
وعلامات `[5, 0, 0, 0]` في هذا المثال **[verified]** للـ carbine الملاحَظة؛
أما كافتراضي عام فهي افتراضيا خط الإنتاج هذا
(`GTA_DEFAULT_LOD_DISTANCES` / `GTA_DEFAULT_LOD_FLAGS`) **[inference]**:

```json
{
  "name": "my_carbine",
  "version": 165,
  "layout": "GTAV1",
  "stride": 60,
  "channels": ["Position","BlendWeights","BlendIndices","Normal",
               "Colour0","TexCoord0","Tangent"],
  "bounds": { "sphere_center": [...], "sphere_radius": ...,
              "box_min": [...], "box_max": [...] },
  "lod_distances": [9998.0, 9998.0, 9998.0, 9998.0],
  "lod_flags": [5, 0, 0, 0],
  "shader_samplers": ["DiffuseSampler","DetailSampler",
                      "DiffuseExtraSampler","BumpSampler",
                      "SpecSampler","TextureSamplerDiffPal"],
  "texture_suffixes": { "BumpSampler": "_n", "SpecSampler": "_s",
                        "TextureSamplerDiffPal": "_dpal" },
  "objects": [ { "name": "...", "vertices": 0, "polygons": 0,
                 "materials": [], "vertex_groups": [] } ]
}
```

هذا ما يحتاجه المحرك لإعادة بناء الـ Drawable ومجموعة الـ shaders وسلسلة LOD
دون استنتاجها من الهندسة.

---

## 11. مثال كامل (استدعاءات MCP)

سلاح شخصية، من البداية إلى النهاية:

```
blender_scene_reset()

# 1. الهيكل الذي يُرفق به السلاح
blender_build_humanoid_rig  { "name": "SKEL_ROOT" }

# 2. شبكة السلاح تُنمذج يدوياً في Blender باسم "carbine"
blender_prepare_vertex_data { "name": "carbine" }

# 3. وزن السلاح على عظم اليد
#    (مجموعة رؤوس "SKEL_R_Hand" أُنشئت في Blender، والأوزان مؤلَّفة يدوياً)

# 4. مسافات LOD السلاح 9998 (مُلاحظة في الـ carbine؛ "لا يتبدّل أبداً"
#    [inference]، §2.4)
blender_build_lods { "name": "carbine",
                     "distances": [9998, 9998, 9998, 9998] }

# 5. حدود الـ Drawable
blender_compute_bounds { "name": "carbine" }

# 6. مقطع 30 هرتز
blender_build_clip { "name": "a_reload", "frame_start": 1,
                     "frame_end": 45, "fps": 30 }

# 7. التحقق من تقرير قنوات Blender لكل مفصل (§8.3؛ تخزين RAGE
#    للقناع [inference]، §2.3)
blender_export_animation { "armature": "SKEL_ROOT", "action": "a_reload" }

# 8. التصدير
blender_export_rage_descriptor { "objects": ["carbine"],
                                 "path": "prologue/assets/local/models/carbine.rage.json",
                                 "name": "carbine" }
blender_export_glb { "objects": ["carbine"],
                    "path": "prologue/assets/local/glb/carbine.glb" }
```

---

## 12. قائمة تحقق الإنتاج

### الهندسة
- [ ] بالمتر، الأصل على مستوى الأرض (الشخصيات: النواعد عند Z = 0.98)
- [ ] ميزانية المثلثات ضمن ميزانية الفئة
- [ ] أربعة مستويات LOD بمنحدر مسافات حقيقي للشخصيات والمركبات
- [ ] عموميات متسقة، لا وجوه مقلوبة، لا عموميات بطول صفر
- [ ] مماسات مولَّدة ومتسقة مع اتجاه UV

### الهيكل العظمي
- [ ] كل عظم مسمّى بالبادئة الصحيحة
- [ ] تدرّج `SKEL_*` كما في المجموعة المختصرة §2.2 التي تسلّمها الإضافة
  (ليس هيكل شخصية حقيقية كاملاً — §2.2)
- [ ] عظام `IK_*` و`PH_*` موجودة
- [ ] أربعة تأثيرات كحد أقصى، أوزان مطبَّعة
- [ ] المفاصل مثبَّتة، والجذر لا يؤثر على الرأس
- [ ] أوزان اليسار/اليمين متناظرة

### الوجه
- [ ] هدف Morph واحد لكل اسم `FACIAL_*`
- [ ] Morph على الجهة الصحيحة (`_L_` / `_R_`)
- [ ] شبكة الوجه باستدعاء رسم مستقل

### الخامات
- [ ] أطلس واحد لكل مجموعة خامات، هامش 4 بكسل
- [ ] اللواحق الصحيحة: `_n` و`_s` و`_dpal`
- [ ] سلسلة mip مولَّدة، بلا تسرّب
- [ ] خرائط النورمال خطية، الـ Albedo بـ sRGB

### الأنميشن
- [ ] أسماء المقاطع `a_<عائلة>_<تنويعة>`
- [ ] 30 هرتز
- [ ] لا مفاتيح Location على مفاصل دوران فقط
- [ ] تطابق الإطار الأول والأخير في الحلقات
- [ ] نطاق الإجراء ضيق

### التصدير
- [ ] `mesh.prepare` بعد آخر تعديل على الأوزان
- [ ] `mesh.bounds` بعد آخر تعديل على الهندسة
- [ ] `export.glb` و`export.rage_descriptor` كُتبا معاً
- [ ] المحرك حمّل glTF وارتبط الهيكل

---

## 13. استكشاف الأخطاء

| العرض | السبب | الحل |
| --- | --- | --- |
| `Operator bpy.ops.object.mode_set.poll() Context missing active object` | نُفِّذ الأمر على خيط المقبس | تُنقل الأوامر إلى الخيط الرئيسي لـ Blender؛ إن استدعيت `bpy` بنفسك فافعل ذلك من timer أو الخيط الرئيسي |
| `AttributeError: 'Context' object has no attribute 'active_object'` | المشغّل يحتاج نافذة | استخدم `export.glb` المدمج؛ لا يعتمد على النافذة |
| أطراف الشخصية تتشوّه | أوزان غير مطبَّعة، أو أكثر من أربعة تأثيرات | `mesh.prepare` ثم أعد الوزن يدوياً |
| الشخصية تسبح في الأرض | الجذر عند Z = 0 بدل مستوى القدمين | انقل الهيكل بحيث النواعد عند Z = 0.98 |
| الأنميشن سريع أو بطيء | معدل إطار المشهد ≠ 30 | أعد أخذ عيّنات المقطع إلى 30 هرتز |
| تسرّب الخامات عند مستويات mip | لا يوجد هامش | هامش 4 بكسل، mip بمرشّح box |
| popping عند حد LOD | منحدر مسافات غير مضبوط، أو LOD مبنيّ بالتقليل | ابنِ مستويات LOD يدوياً للشخصيات |
| `could not enter edit mode` | كائن نشط قديم بعد `scene.reset` | `scene.reset` ثم أعد بناء الهيكل في نفس تسلسل الأوامر |

---

## 14. وثائق ذات صلة

* [`RAGE_FORMAT_NOTES.md`](RAGE_FORMAT_NOTES.md) — ملاحظات الهندسة العكسية
  التي اشتُقّت منها القواعد.
* `crates/asset/src/rage.rs` — قارئ RAGE في المحرك.
* `crates/asset/src/rage_bridge.rs` — الجسر إلى نظام الأنميشن.
* `tests/rage_real_assets.rs` — تحقّقات آلية مقابل موارد GTA 5 حقيقية
  ونسخة XML مستقلة.
* `tools/blender_mcp/blender_addon/ferge_gta_pipeline.py` — إضافة Blender.
* `tools/blender_mcp/server.py` — خادم MCP.
* `tools/blender_mcp/smoke_test.py` — الاختبار الشامل.
