# Wave 20 — the mission end panels fit or they refuse

Base commit: `58eea00` (wave 19). Files touched: `prologue/src/hud.rs`
(`+554/-1`), `prologue/src/ui.rs` (`+161/-52`). Nothing else: `mission.rs` did
not need to change (the panel has always lived in `hud`/`ui`), and
`prologue/src/render.rs`, `crates/**` and `docs/ROADMAP.md` were never opened by
this item. (Wave 20 as a whole did change `crates/render/**` and
`docs/ROADMAP.md`; those are the other items' work, and this claim is scoped to
the mission-panel item, not to the wave.)

Two defects, both measured before anything was edited:

1. the PASSED / FAILED panel
   is a fixed-height box anchored at the window centre, so on a short window it
   hangs off the top and the bottom at the same time;
2. the failure `reason` is a `Label`, drawn on one unwrapped line, so any reason
   wider than the panel paints straight through the panel's right edge.

The house rule this wave inherits from wave 19's pause menu is **the panel fits
or it refuses — it never scrolls and it never clips silently.**

## What was measured, before

Every number below is from the shipped trees at `58eea00` (a throwaway probe in
`hud::tests`, deleted afterwards; the surviving pins reproduce the same
occurrences).

| viewport | screen | measurement |
| --- | --- | --- |
| 1280×200 | PASSED | panel `y = -30`, i.e. **30 px** off the top and **30 px** off the bottom |
| 1280×160 | PASSED | panel `y = -50` — **50 px** each way |
| 1280×160 | FAILED | panel `y = -4` — 4 px each way |
| 1280×720, 72-char reason | FAILED | reason drawn 801.0 px wide inside a 480 px panel: **160.5 px past the panel edge** even at the reference size |
| 640×480, 72-char reason | FAILED | **80.5 px past the window edge** |
| 1280×720, 60-char single token | FAILED | **12 px past the panel edge** |
| 300×300, shipped reason | FAILED | **5.5 px past the panel edge** |

One correction to the brief, because it matters for what the pin has to say:

> "An unwrapped `reason` string overflows to the right by 22 px at 640×480."

With the three reasons the mission can actually produce today —
`"The getaway truck was destroyed"`, `"Michael was killed"` (×2) — nothing
overflows at 640×480: the widest is 31 characters, 279 px at scale 1.5, inside
the 432 px inner width. The overflow needs a reason of roughly 48 characters or
more at that window, and the 22 px figure was a 66-character sample. The defect
is real and worse than reported at other sizes (table above), but it is a
**contract** hole rather than a reproduced clip: `reason` is a `String` fed from
`mission.failed_reason`, and nothing in the layout stops a future or
localised string from being three times longer. The pin therefore wraps a
72-character reason and a 60-character single token, not today's literals.

The layout's own measurement could not have caught this either:
`wrapped_extent` clamps the width it reports with `.min(max_width)`, so the
horizontal overflow is invisible to `Widget::measure`. The pins inspect rendered
`UiCommand` rectangles, which is the only place the overflow exists.

## What it does now, after

The panel's height is no longer a constant to be trusted: `ui::result_panel`
builds the children, asks `ui::widget_size` how big the panel wants to be
(`Widget::measure`, the same function the layout runs), and then either places
the panel inside the window or returns the refusal card.

| viewport | screen | result |
| --- | --- | --- |
| 1280×720 | PASSED | panel `(380, 230, 520, 260)` — **identical to the pre-fix rectangle** |
| 1280×720 | FAILED | panel `(400, 276, 480, 168)` — **identical** |
| 1280×720, 72-char reason | FAILED | same rectangle; the reason wraps onto two lines inside it |
| 1280×260 | PASSED | panel compresses to `520×244`; all seven lines still shown |
| 1280×232 | PASSED | panel `520×216` = the content, the last height that draws the summary |
| 1280×231 | PASSED | refusal card, 90.2 px tall, centred, nothing outside the window |
| 1280×153 | FAILED | panel `480×137` = the content |
| 1280×152 | FAILED | refusal card |
| 1280×164, 72-char reason | FAILED | the long reason's own floor: 168 px panel no longer needed, 164 is the flip |

Across the 14 shapes × 4 surfaces swept by
`every_mission_screen_stays_inside_the_window_and_its_panel` (1280×720 down to
200×200, plus 300×300 and 640×480), **no command leaves the window and no
command leaves its panel.** The measured clip is `0.0` everywhere, including on
the refusal cards.

## The threshold is a measurement, not a guess

Two floors, because the two screens carry different content and the FAILED one
carries a runtime string:

| screen | measured content (padding included) | floor = content + 2 × 8 | first height that draws |
| --- | --- | --- | --- |
| PASSED | **216.0 px** | 232 | 232 (`Fits`), 231 (`TooSmall`) |
| FAILED, shipped reason | **137.0 px** | 153 | 153 (`Fits`), 152 (`TooSmall`) |
| FAILED, 72-char reason | 147.5 px | 163.5 | 164 (`Fits`), 163 (`TooSmall`) |

Both sides of the first two boundaries are pinned one pixel apart in
`the_mission_panels_refuse_at_the_measured_content_floor`, and the same pin
re-measures the content of the shipped trees and fails if it is no longer
216.0 / 137.0 — so the two literals cannot drift away from the trees they
describe. That is the same contract `PAUSE_CONTENT_H` carries for the pause
menu, and the same reason the pause pin states 421 Fits / 420 TooSmall.

There is a third axis: a panel too narrow for a line it cannot wrap clips just
as badly as one too short for its rows. `mission_end_fit` therefore checks both
axes (`content + 2 × 8` vertically, `widest line + 2 × 16` across), and the
panel is never drawn narrower than its widest unwrappable line. Measured, one
pixel apart on each side:

| screen | widest line | panel floor | window floor | flip |
| --- | --- | --- | --- | --- |
| PASSED | "MISSION PASSED" at 3.0 = 252.0 | 300.0 | 332.0 | 332 `Fits` / 331 `TooSmall` |
| FAILED | "MISSION FAILED" at 2.8 = 235.2 | 283.2 | 315.2 | 316 `Fits` / 315 `TooSmall` |

Both pairs are pinned in
`the_mission_panels_refuse_at_the_measured_width_floor`. Below 316 px of width
the failure report is refused rather than given a title cut in half.

## Pins with teeth

Seven new pins in `hud::tests`, one renamed (stronger) pin in `ui::tests`:

| pin | what it would catch |
| --- | --- |
| `mission_panels_keep_the_reference_geometry_at_the_reference_size` | any movement at 1280×720, exact rect equality on both screens |
| `the_mission_panels_refuse_at_the_measured_content_floor` | a content change that silently invalidates the 232 / 153 literals, and both sides of each flip |
| `the_mission_panels_refuse_at_the_measured_width_floor` | the same, across: both sides of 332 and 316, and anything that leaves a narrow window |
| `the_mission_refusal_keeps_the_outcome_and_the_continue_key` | a fallback that drops the outcome or the key, or keeps trying to draw the detail at 120 px |
| `every_mission_screen_stays_inside_the_window_and_its_panel` | overflow past the window *or* past the panel, at 14 shapes |
| `the_mission_reason_wraps_and_hard_splits_inside_the_panel` | a reason that does not wrap, a token that is not split, a wrap that loses characters, and any line past the panel's right edge |
| `a_long_mission_reason_grows_the_panel_instead_of_overflowing` | a panel that refuses to grow for wrapped content, or grows past the window |
| `ui::tests::mission_result_trees_place_the_panel_at_the_reference_rect` (was `..._anchor_at_the_centre`) | the panel walking away from its reference rectangle |

The last one changed subject deliberately and is disclosed here: wave 19's pause
fix replaced `Anchor::Center` + zero offset with a clamped rectangle, wave 20
does the same for these two panels, so the pin now asserts the rectangle itself
instead of the anchor enum. That is strictly stronger — the old assertions would
have passed a panel that had moved anywhere on screen with its anchor intact —
and the two existing text-content pins
(`mission_passed_tree_shows_time_money_and_accuracy`,
`mission_failed_tree_shows_reason_and_checkpoint`) still pass unchanged, because
the reason is still one rendered line for any reason that fits.

### Failing-first output

The production half — `ui::result_panel` and the FAILED tree's reason — was
reverted to the pre-wave-20 form (fixed `reference_h`, `Anchor::Center` +
`Vec2::ZERO`, reason as a `Label`) and the pins were run against it:

```text
thread 'hud::tests::every_mission_screen_stays_inside_the_window_and_its_panel' (21864) panicked at prologue\src\hud.rs:4493:21:
FAILED-LONG: Rect { x: 239.5, y: 327.6, w: 801.0, h: 10.5 } leaves its panel Rect { x: 400.0, y: 276.0, w: 480.0, h: 168.0 } at 1280x720
```

```text
thread 'hud::tests::the_mission_panels_refuse_at_the_measured_content_floor' (14032) panicked at prologue\src\hud.rs:4396:13:
assertion `left == right` failed: at 1280x231 the PASSED screen should not show "ACCURACY:  42%", got ["MISSION PASSED", "PROLOGUE", "TIME:      01:35", "HAUL:      $179,000", "HOSTILES:  12", "ACCURACY:  42%", "PRESS ENTER"]
```

Five of the seven new pins went red under this revert; the geometry pin
(`mission_panels_keep_the_reference_geometry_at_the_reference_size`) stayed
green on purpose — the reference rectangle never moved, which is the property it
exists to protect. The seventh, the width-floor pin, was **not** part of this
experiment: it builds its trees through `mission_passed_tree` /
`mission_failed_tree` and asserts on the produced text, so a mutation on the draw
side (the reference height, the anchor, the wrapped reason) does not reach it. Its
evidence is its own measured thresholds, 332/331 and 316/315, and it is not
claimed here to have failed under a revert it never saw. An earlier version of
this paragraph said "five of the six", which was one short of the pin count. The
other three failures, for the record:

```text
thread 'hud::tests::the_mission_reason_wraps_and_hard_splits_inside_the_panel' (24488) panicked at prologue\src\hud.rs:4522:25:
1280 px wide: "YOU WERE WASTED BY THE LUDENDORFF STREET SAINTS WHILE CARRYING THE FULL HAUL TO THE DOCKS" runs past the panel edge 880.0
```

```text
thread 'hud::tests::the_mission_refusal_keeps_the_outcome_and_the_continue_key' (27400) panicked at prologue\src\hud.rs:4431:13:
PASSED at 120 px must be the refusal card, got ["MISSION PASSED", "PROLOGUE", "TIME:      01:35", "HAUL:      $179,000", "HOSTILES:  12", "ACCURACY:  42%", "PRESS ENTER"]
```

```text
thread 'hud::tests::a_long_mission_reason_grows_the_panel_instead_of_overflowing' (20868) panicked at prologue\src\hud.rs:4571:9:
a wrapped reason needs more height: Rect { x: 400.0, y: 276.0, w: 480.0, h: 168.0 } vs Rect { x: 400.0, y: 276.0, w: 480.0, h: 168.0 }
```

With the production half restored both gates are green:
`cargo test -p ferge-prologue -j 2` → 699 lib + 9/18/21/3/3 integration passed,
0 failed, 2 ignored (both the pre-existing GPU smoke tests in
`tests/smoke_render.rs`; the crate also carries one ignored doc-test target);
`cargo clippy -p ferge-prologue --all-targets -j 2 -- -D warnings` → exit 0.
(An earlier version of this line said 698 lib tests and 3 ignored; the crate's
lib target reports 699, and the third ignore was a doc-test target counted as a
test.)

## What the fallback keeps, and what it drops

The refusal card keeps the two things a player cannot do without — which way the
mission went, and the key that moves them on (`PRESS ENTER` / `PRESS R TO
RETRY`, named in the card's own sentence, the way the pause menu's refusal names
ESC). It drops the detail: the run's statistics on a pass, the reason and the
checkpoint on a failure. Nothing hangs off the tree for input — the app handles
Enter and R independently of what the tree draws, so the card is display only.

**One honest line about a 260 px viewport:** at 260 px of height the PASSED
summary still shows in full (the panel compresses from 260 to 244 px); what it
cannot show is a reason longer than two wrapped lines, which refuses the whole
failure report, and below 231 px of height the player loses the statistics,
below 152 px the reason and checkpoint — they keep the outcome and the key and
nothing else.

## Did this need a new layout primitive?

No second layout engine, and nothing that `ui.rs` did not already contain — but
two things that were not reachable from `hud.rs` now are:

- `ui::widget_size(&Widget, width) -> Vec2`, a one-line wrapper over the
  existing `Widget::measure`, made `pub` so `hud.rs` can call it. The fit
  decision and the drawing must agree, so the decision has to ask the same code
  the layout runs rather than duplicate its arithmetic.
- `hard_split_words(text, scale, max_width)`, **module-private** to `ui.rs` and
  applied only to the mission `reason` inside the tree builders. `WrapWords`
  deliberately keeps a word wider than the line whole — a pinned contract
  (`wrap_text_keeps_an_overlong_word_on_its_own_line`) that is right for a HUD
  label — so the split happens before the shared wrapper sees the text instead
  of changing what the shared wrapper does. The wrap width is
  `panel.w - 2 * RESULT_PANEL_PADDING`, taken from the panel, never a literal.
  It stays private because nothing outside `ui.rs` should be deciding to
  hard-split a word.
