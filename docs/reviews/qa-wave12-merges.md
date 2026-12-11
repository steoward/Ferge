# QA wave 12 — merges review (`53a5f37`, `57530ce`)

Scope: the two newest source commits at HEAD `57530ce`, reviewed with
`git show`, HEAD code, whole-workspace grep, targeted
`cargo test -p ow-platform --lib` filters, and transplanted-test runs on
the pre-fix base `3ed0362` in a disposable temp worktree (removed after;
main tree untouched except this report).

- `53a5f37` — `Library::get_symbol` becomes `unsafe fn` with a Safety
  contract (`crates/platform/src/library.rs` only).
- `57530ce` — `[net] known_host.` prefix matched case-insensitively
  (`crates/platform/src/settings.rs` only).

## Counts by severity

| Severity | Count |
|---|---|
| Critical | 0 |
| High | 0 |
| Medium | 1 |
| Low | 1 |
| **Total findings** | **2** |

Both wave-9 H1 / wave-6 F1 headlines are substantively fixed (verified
below). The Medium is a new panic introduced by the settings slicing;
the Low is that the `unsafe` signature change has no compile-time
regression pin.

## Findings

### F1 — Medium — case-insensitive pin match panics on a `[net]` line whose byte 11 splits a UTF-8 char (`57530ce`, new)

- **Where:** `crates/platform/src/settings.rs:326-327`:
  `raw.len() >= PIN_PREFIX.len() && raw[..PIN_PREFIX.len()].eq_ignore_ascii_case(PIN_PREFIX)`
  (`PIN_PREFIX` is 11 bytes). For a line in `[net]`, `raw` is the
  trimmed, BOM-stripped line (`:308-309`); no ASCII/boundary guard
  precedes the slice.
- **Evidence:** slicing a `&str` at a non-char-boundary panics before
  `eq_ignore_ascii_case` ever runs. Reproduced two ways:
  1. Standalone reproduction of the exact expression shape on
     `"ééééééx=pin"` (6 × `é`, 2 bytes each): panicked with
     `byte index 11 is not a char boundary; it is inside 'é' (bytes 10..12)`.
  2. Real parser: in the temp worktree, HEAD's `settings.rs` plus a
     throwaway test parsing `"[net]\nééééééx=pin\n"` panicked at
     `crates/platform/src/settings.rs:327:27` with the same boundary
     message. `EngineSettings::from_ini` is documented as tolerant
     (missing/bad entries ignored, `:296-301`) and is reached via
     `load`/`load_or_default` (`:213-220`), so a hand-edited or shared
     settings file with such a line in `[net]` now crashes startup
     instead of ignoring the line. The parent code
     (`raw.strip_prefix("known_host.")`, `53a5f37` version) is
     boundary-safe and simply returned `None`, so this is a regression
     introduced by this commit, on a path this commit was meant to make
     *less* able to silently lose pins. Scope is `[net]` lines only
     (gate at `:324`), and the failure is a crash (fail-closed), not a
     trust downgrade — hence Medium, not High.
- **Minimal fix:** avoid str slicing for the test, e.g.
  `raw.as_bytes().get(..PIN_PREFIX.len()).is_some_and(|p| p.eq_ignore_ascii_case(PIN_PREFIX.as_bytes()))`
  (or `raw.get(..PIN_PREFIX.len())` with `map_or(false, …)`), keeping
  the existing `&raw[PIN_PREFIX.len()..]` slice afterwards (safe once
  the ASCII prefix truly matched). Add a regression test: a `[net]`
  section containing a multibyte-leading line such as the `é…` line
  above, asserting `from_ini` returns and a following pin still parses.

### F2 — Low — the `unsafe` signature change is not pinned by any test; it passes unchanged on the parent (`53a5f37`)

- **Where:** signature at `crates/platform/src/library.rs:64`;
  the only test touches are the wrapped calls at `:150,153,155`.
- **Evidence:** the commit adds no new test. Transplanting the HEAD
  test body verbatim onto the parent base `3ed0362` (where
  `get_symbol` is still a safe `pub fn`) and running it there:
  `test_library_resolves_pointer_sized_symbols_only ... ok`, with
  three `unused_unsafe` warnings as the only signal. There is no
  `#![deny(unused_unsafe)]` in the crate (`crates/platform/src/lib.rs:1-24`
  has no lint attrs), so reverting `unsafe fn` → `pub fn` would keep
  the whole suite green and silently reopen wave-9 H1. Runtime tests
  cannot pin this; it needs a compile-fail assertion.
- **Minimal fix:** add a `compile_fail` doctest on `get_symbol`
  (a safe-context call must not compile) or a trybuild UI test; no
  behaviour change.

## Verified — `53a5f37` (`get_symbol` unsafe contract)

- **All in-tree callers are inside `unsafe` blocks.** Whole-workspace
  grep for `get_symbol` in `*.rs` finds only the definition
  (`library.rs:64`) and three calls, all in
  `test_library_resolves_pointer_sized_symbols_only` (`:150,153,155`),
  each wrapped in `unsafe { … }`. There is no production caller in
  `crates/` or `prologue/` (`Library` itself is used only in this
  test module; `xinput.rs` resolves its own symbols via
  `GetProcAddress` directly, unrelated). The call sites compile at
  HEAD: the targeted test passes (see Verification).
- **Contract covers the wave-9 misuse** (`qa-wave9-merges.md` H1:
  `Box<u64>` freed at a code address; `&u64`/`Arc<u64>` bound to code
  bytes). Against the doc at `library.rs:55-63`:
  - `Box<u64>`: named explicitly ("for example `Box<T>`", `:61`) and
    doubly excluded — it has a `Drop` impl (`:59-60`) and a heap-pointer
    validity invariant a code address cannot satisfy.
  - `Arc<u64>`: excluded by the no-`Drop` rule (`:59-60`); its
    allocation/non-null/aliasing invariants also fall under the
    validity clause.
  - `&u64` / `&mut T` aliasing: references are listed as allowed
    (`:58-59`) only subject to the validity clause ("one whose validity
    invariant the address does not satisfy", `:60-61`, which for
    references includes alignment, initialized valid pointee, and
    `&mut` uniqueness — the doc calls out "`&mut T` that aliases
    another live reference", `:61-62`) and the signature clause ("the
    symbol really has the signature `T` describes", `:62-63`), which
    forbids binding a *function* symbol as `&u64` while permitting a
    genuine `u64` static. The pre-existing size check (`:67-73`),
    null check (`:88-90`), and lifetime sentence (`:53`, `:62-63`
    "outlives every use") are unchanged and still sound inside the
    `unsafe fn`. As an `unsafe` contract this is sufficient: the
    obligations are stated at the level Rust `unsafe` contracts
    require, and every wave-9 example is either named or subsumed.
- **Safe wrapper outside the crate:** marking the fn `unsafe` closes
  the *safe-code* hole — no safe caller can invoke it without an
  `unsafe` block taking responsibility for the contract, which is
  exactly the fix wave-9 prescribed ("make it `pub unsafe fn` … or
  sealed-trait bound"). A downstream author could still write an
  unsound safe wrapper by violating the contract inside their own
  `unsafe` block, but that is the wrapper author's UB, not this API;
  no such wrapper exists in-tree (grep above). Defense-in-depth
  (sealed trait) was the alternative wave-9 offered, not a
  requirement. No finding counted for this; see F2 for the pin.

## Verified — `57530ce` (case-insensitive pin prefix)

- **Opaque-value behaviour preserved.** The matched branch
  (`settings.rs:324-338`) operates on `raw` (not the comment-stripped
  `line` computed at `:310`), slices only the 11-byte prefix, then
  splits the untouched rest at the first `=` (`:329-330`), decodes and
  trims host/value (`:331-332`), and `continue`s (`:337`). Pins
  starting/containing `;`/`#` survive — pinned by the new test
  (`:1071-1083`, `;corrupt-pin`, `#also-corrupt`) and the pre-existing
  handwritten test (`:1056-1068`, incl. spaced values). `hex:` escapes
  ride the unchanged `decode_ini_text` (`:513-522`, case-sensitive
  lowercase `hex:` prefix — the encoder only ever emits lowercase,
  `:504-510`, and an uppercase `HEX:` hand-edit is kept verbatim and
  rejected downstream, i.e. fail-closed, unchanged behaviour).
  Embedded-newline/control pins still round-trip through
  `encode_ini_text` (control chars forced to `hex:…`, `:464-470,504-510`)
  — `corrupt_pin_classes_are_preserved_for_the_net_layer` passes at
  HEAD. Host case is normalized by the unchanged
  `.to_ascii_lowercase()` at `:331`; pin case is preserved.
- **No other `[net]` parsing changed.** The generic match
  (`:346-445`) has no `("net", …)` arm, so non-pin `[net]` keys were
  and are ignored; the only behavioural delta is that prefix-matching
  lines now `continue` at `:337` instead of falling through to that
  no-op (previously true only for the lowercase spelling). Section
  matching was already case-insensitive (`:315`), and non-`[net]`
  sections are unaffected (gate `:324`). Empty-host/empty-pin lines
  are still swallowed by the same guard (`:333`) as before.
- **No second dropping path for uppercase entries.**
  `sanitized()` (`:207`) and `to_ini()` (`:285`) both run
  `clean_known_hosts` (`:546-555`), which trims and
  `to_ascii_lowercase`s the host and drops only empty host/pin — case
  is normalized, never a drop reason. `to_ini` always writes the
  lowercase `known_host.` prefix (`:288`) with `encode_ini_text` on
  host and pin (`:289-290`); `save` chains `sanitized().to_ini()`
  (`:228`). Lookup (`known_host`, `:114-118`) normalizes the query the
  same way. So an uppercase entry admitted by the fixed parser
  survives sanitize/write/reload; the only remaining drop is the
  pre-existing empty-host/empty-pin rule, which is documented intent
  (absent pin ≠ corrupt pin), not a case path.

## Do the new tests fail on the parents?

Method: in a temp worktree at `3ed0362` (the parent of `53a5f37`;
`settings.rs` there is identical to `53a5f37`'s, since `53a5f37`
touched only `library.rs`), transplanted the HEAD test bodies
verbatim and ran both.

- **Settings (`57530ce`): YES, fails on parent.** Transferred test
  `uppercase_pin_prefix_is_not_dropped_to_first_use_trust` FAILED on
  `3ed0362` with `left: None, right: Some(";corrupt-pin")` — a genuine
  regression test for wave-6 F1.
- **Library (`53a5f37`): NO, passes on parent** (3 `unused_unsafe`
  warnings only) — see F2. The commit changed call sites to match the
  new signature but added no pin.

## Verification at HEAD

- `cargo test -p ow-platform --lib -- <7 targeted tests>` (new pin
  test, handwritten pins, round-trip, malformed-pin, sanitization,
  corrupt-pin classes, library symbol test): **7 passed, 0 failed**.
- Parent-transplant runs and the F1 panic reproduction: executed in
  the disposable temp worktree described above; results quoted in F1,
  F2, and "Do the new tests fail on the parents?". Worktree and
  scratch target removed afterwards; `git status` clean apart from
  this report. No workspace-wide build was run.

## External failures

None in the main tree. The only failing runs were the intentional
parent-transplant / panic-reproduction runs in the temp worktree,
whose outcomes are the evidence for F1/F2 above.
