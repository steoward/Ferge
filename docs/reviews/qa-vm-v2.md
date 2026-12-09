# Adversarial QA — script VM v2 (`6adc09d`)

Scope: `crates/gameplay/src/script.rs` as merged in commit `6adc09d`
(call frames, `Ret`, `WaitSeconds`, `WaitUntilCondition`, budget
rollback/resume, snapshots, instruction-boundary jumps, int/float
comparison). Read-only review; no source files modified.

Method:

- `cargo test -p ow-gameplay` — **54 passed** (script subset: 29 passed).
- Adversarial probe harness written under `%TEMP%\qa-vm-v2-probe\`
  (`src\main.rs`, path-dependency on `crates/gameplay`, never in the repo),
  run with `cargo run --quiet`; key output saved to
  `%TEMP%\qa-vm-v2-out.txt`. Probes are labelled P01…P23 below.
- Deterministic fuzzing inside the probe: 2,000 random-bytecode programs,
  2,000 `ScriptProgram::from_bytes` inputs plus every prefix of a valid
  container, 2,000 snapshot mutations (restore + bounded run). No panics
  except VM2-07.

## Findings summary

| ID | Severity | Location | Finding |
|----|----------|----------|---------|
| VM2-01 | **High** | `script.rs:1376-1394, 1734-1746, 1820` | Snapshot taken after a wait was handed to the fiber loses the wait; restored VM/fiber resumes immediately, skipping `WaitSeconds`/`WaitUntil` |
| VM2-02 | Medium | `script.rs:1753-1759, 1797-1802` | `restore_snapshot` does not validate `pc` / frame `return_pc` against instruction boundaries — mid-instruction decode bypass |
| VM2-03 | Medium | `script.rs:1908-1914` | Mixed int/float comparison via `f64` is inexact for `i64` beyond 2^53 — false `Eq`/`Gt` results |
| VM2-04 | Medium-low | `script.rs:1404-1413` | `run_with_budget(…, 0)` on a waiting VM destroys the pending wait and flips `Waiting → Running` without executing anything |
| VM2-05 | Medium-low | `script.rs:1580, 1546-1556` | `argc > program.locals` silently expands the callee frame past the declared local count; recursive calls amplify allocation |
| VM2-06 | Low | `script.rs:1709-1724` | `CallNative` whose return value overflows the stack faults *after* the native's side effects ran; the return value is lost |
| VM2-07 | Low-medium | `script.rs:1417, 1818` | Snapshot with `instructions_executed = u64::MAX` is accepted; next instruction panics (debug) / wraps (release) |
| VM2-08 | Low | `script.rs:1752-1810` | Snapshot validation gaps: frame count vs call-depth limit, arbitrary frame `local_count`, inconsistent `status`/`wait`/`last_error` accepted |
| VM2-09 | Low | `script.rs:1476-1487, 1849-1852` | `JumpIfFalse` never validates its target when not taken; boundaries stop at the first invalid byte, falsely rejecting decodable targets after it |
| VM2-10 | Low | `script.rs:1179, 1526-1541` | `WaitUntilCondition` on an unknown/empty key waits forever with no diagnostic; already-true conditions still cost an extra fiber frame |
| VM2-11 | Low | `script.rs:1415-1418` | `instructions_executed` counts attempted-but-faulting decoded instructions but not decode failures (invalid opcode/truncation count 0) |
| VM2-12 | Low | `script.rs:1151-1161, 1825-1833` | Snapshot carries no program fingerprint; a snapshot from program A restores into a same-shaped program B and executes B's code |
| VM2-13 | Info | `script.rs:1144-1149, 1748-1751` | Restore rewinds VM-internal state only; external native/`ScriptContext` side effects replay on re-run (undocumented checkpoint semantics) |
| VM2-14 | Low | `script.rs:299-304` | `Float(NaN)` on the stack breaks snapshot `PartialEq` round-trip equality |

---

## VM2-01 — High — snapshot after fiber handoff loses the pending wait

**Locations:** `ScriptVm::tick` `script.rs:1381-1388`;
`ScriptVm::snapshot` `script.rs:1744` (`wait: self.pending_wait…`);
`ScriptFiber::tick` wait storage `script.rs:155-177`;
`restore_snapshot` `script.rs:1820`.

When the VM hits a wait inside `tick()`, the pending `VmWait` is *taken*
out of the VM and converted into a `ScriptYield`, which the fiber stores
as its own `FiberWaitCondition` (`Frames`/`Seconds`/`Predicate`).
After that moment the VM holds `status = Waiting`, `pending_wait = None`,
and `snapshot()` therefore reports `wait: None`. The remaining wait
(seconds left, frames left, or the `WaitUntil` predicate) lives only in
the fiber, and there is no fiber/manager-level snapshot API.

Evidence (probes P20C/P20D): a `WaitSeconds(30)` program spawned via
`ScriptManager::spawn_vm`; after one `manager.update(0.016)` the snapshot
taken from `manager.vm(id)` has `status=Waiting, wait=None`. Restoring it
into a fresh manager and updating once (0.016 s) **finishes the VM
immediately** — the stack shows the post-wait `PushInt(1)` executed.
Same for `WaitUntilCondition`: snapshot after one manager update,
restored fiber completes on the next update although the global was
never set. By contrast, a snapshot taken from a bare `vm.run()` (wait
still pending in the VM) restores correctly through `tick()` (P20B:
`WaitSeconds(30)` re-yielded, pc/exec unchanged). So save/load behaviour
depends on *how* the wait was reached — the normal manager path is the
broken one.

Related manifestation (P07c): calling `vm.tick()` directly twice resumes
past a false `WaitUntil` condition, because the first tick transfers the
wait to the caller and the VM keeps no record. Through `ScriptManager`
the yield is honoured, so this is an API-contract footgun; the snapshot
loss above is a real bug on the intended path.

**Recommended fix:** keep a single source of truth for VM waits.

1. In `ScriptVm`, retain a cloneable wait descriptor
   (`Option<ScriptWaitSnapshot>`, set whenever `pending_wait` is set,
   cleared only when `execute` actually resumes past the wait — not when
   `tick()` converts it to a `ScriptYield`). `snapshot()` reports the
   retained descriptor.
2. Add a fiber-level snapshot that merges the fiber's *live remaining*
   wait (`Frames(n)` / `Seconds(remaining)` are in `FiberWaitCondition`;
   for VM `WaitUntil`, take the key from the retained descriptor), and
   deprecate/document `ScriptVm::snapshot()` as only valid before the
   wait is handed to a fiber. Step 1 alone would restart the full
   duration rather than the remainder, so (2) is needed for exactness.
3. Once retention exists, enforce `Waiting ⇔ wait.is_some()` in
   `restore_snapshot` (see VM2-08).

## VM2-02 — Medium — snapshot `pc`/`return_pc` bypass instruction boundaries

**Locations:** `restore_snapshot` pc check `script.rs:1753-1759`, frame
return-pc check `script.rs:1797-1802`; contrast `jump_target`
`script.rs:1593-1608` and `call` target check `script.rs:1560-1564`,
which both consult the `boundaries` bitmap (`script.rs:1841-1855`).

Restore only checks `pc <= code.len()` and `return_pc <= code.len()`.
A snapshot whose `pc` (or a frame's `return_pc`) points into the middle
of an instruction is accepted, and execution then decodes operand bytes
as fresh instructions — defeating the boundary invariant that jumps and
calls enforce.

Evidence (P16): program `Ret; PushInt(0x600000); PushInt(77); Return`
(bytes: `Ret`@0, `PushInt`@1 with byte `0x60` at offset 4,
`PushInt(77)`@10, `Return`@19).

- Snapshot with `pc = 4` → accepted; `run` executes the stray `0x60`
  (`Return`) decoded mid-`PushInt` and finishes with an empty stack.
- Snapshot with a frame `return_pc = 4` and `pc = 0` (`Ret`) → accepted;
  `Ret` jumps to offset 4 and again decodes `Return` from operand bytes.
  With the legitimate boundary `return_pc = 10` the same setup correctly
  pushes 77.

In the P15 battery, `pc = 1` (interior of a `PushInt`) was likewise
accepted and produced `InvalidOpcode(111)` from an operand byte instead
of `InvalidSnapshot`.

**Recommended fix:** in `restore_snapshot`, require
`boundaries[pc]` (with the existing `pc == code.len()` end case allowed)
and `boundaries[frame.return_pc]` for every frame; reject otherwise
with `InvalidSnapshot`. Live frames always satisfy this (return pc is
the instruction after `Call`).

## VM2-03 — Medium — mixed int/float comparison inexact beyond 2^53

**Location:** `eval_compare`, `script.rs:1908-1914`. The comment claims
exactness “up to 2^53” for the `i64 → f64` conversion actually used.

Evidence (P14): mathematically distinct values compare equal:

- `PushInt(2^53+1) PushFloat(2^53) Eq` → `1` (expected `0`);
  `Gt` → `0` (expected `1`). (`2^53+1` rounds to `2^53` in `f64`.)
- `PushInt(i64::MAX) PushFloat(2^63 as f32) Eq` → `1` (expected `0`,
  since `i64::MAX = 2^63−1 < 2^63`); `Lt` → `0` (expected `1`).
- `PushInt(i64::MIN+1) PushFloat(−2^63) Lt` → `0` (expected `0` here,
  but by the same rounding `i64::MIN+1` also rounds to `−2^63`, so
  `Eq` would falsely say equal).

The existing repo test only covers 2^24+1 (`16_777_217`), which `f64`
represents exactly. Note mixed *arithmetic* (`16777217 + 0.0f` →
`Float(16777216.0)`, P14) is inherent to the `f32` result type and is
not counted as a defect; comparison has no such excuse.

**Recommended fix:** implement an exact `cmp_int_float(i: i64, f: f32) ->
Option<Ordering>` (handle NaN → `None`; split overflow ranges
`|f| ≥ 2^63`, integral vs fractional floats via truncation in `i128`
with sign/range guards) and use it for both mixed arms. Add property
tests over random `i64` values near ±2^53, ±2^63 against a rational
oracle.

## VM2-04 — Medium-low — `run_with_budget(0)` destroys a pending wait

**Location:** `execute`, `script.rs:1404-1413` (`status = Running;
pending_wait = None;` *before* the budget check in the loop).

Evidence (P10c–P10e): VM run to `WaitSeconds(2.5)` → snapshot
`wait=Some(Seconds(2.5))`; restore, then `run_with_budget(ctx, 0)`
returns `BudgetExhausted{0}` with `exec` unchanged and `pc` unchanged —
but the post-call snapshot shows `wait=None`, `status=Running`, and the
next `tick()` executes straight past the wait. A zero budget should be
a pure no-op; instead it silently discards the wait. (On a fresh VM,
budget 0 is otherwise clean: `pc=0, exec=0`, resumable — P10.)

**Recommended fix:** check `budget == 0` (or generally: only clear
`pending_wait` after the first instruction is actually decoded/executed)
before mutating `status`/`pending_wait` in `execute`. Note the general
`run()` path intentionally skips waits (existing tests rely on a second
`run()` resuming); the zero-budget no-op case should not.

## VM2-05 — Medium-low — `argc` expands callee locals past the declared frame size

**Locations:** `call`, `script.rs:1580`
(`let local_count = (self.program.locals as usize).max(argc as usize);`),
`local_slot`, `script.rs:1546-1556` (bounds against the frame's
`local_count`, not the program's declared `locals`).

Evidence (P01): program declares `locals(2)`; `Call` with `argc=4`
succeeds and the callee reads `LoadLocal(3)`, a slot beyond the declared
frame. `program.locals` is therefore not an enforced per-frame bound —
it is a minimum that `argc ≤ 255` can silently exceed. Argument order
itself is correct (P01b: args 10,3 → callee `Sub` = 7; P05 nested-call
isolation stack `[8,333,5,99,111]` exactly as expected).

Amplification: each recursive `Call` allocates another
`max(locals, argc)` slots (`script.rs:1581-1583` `extend` + `resize`).
With `locals = 65535` (max `u16` header) the probe reached 4 frames and
`locals.len() = 327,675` slots before `CallDepthExceeded` (P03b);
extrapolating to the default depth 64 gives 65 × 65,535 =
4,259,775 `ScriptValue`s (~102 MiB at 24 bytes each, plus realloc
copying) allocated inside the first budget slice, all driven by the
untrusted program header + a self-`Call`. No panic — just a large,
budget-cheap allocation.

**Recommended fix:** pick a semantics and enforce it:

- Reject `argc as usize > program.locals` in `call` (before popping
  arguments) with a typed error, if declared locals are meant to bound
  frames; or
- If expansion is intentional, document it on `Instruction::Call`
  (“declared locals is a minimum”) and cap total local allocation —
  e.g. validate at `ScriptVm::new`/`call` that
  `(max_call_depth + 1) * frame_locals` stays within a configured bound.

## VM2-06 — Low — native return value can overflow after side effects

**Location:** `call_native`, `script.rs:1709-1724` (args split off, callback
invoked at line 1717, then `self.push(value)` at 1722).

Evidence (P12): `max_stack = 1`, stack `[Int(1)]`, `CallNative argc=0`
whose callback increments a counter and returns 99 →
`Err(StackOverflow{limit:1})`, counter already `1`, return value lost,
`pc` already past the call, VM `Finished`.

This is the success-path analogue of the documented partial-application
caveat for native *errors* (`script.rs:1350-1352`); a successful native
turning into a fault after doing its work is worse, and exactly-once
side-effect accounting now depends on stack headroom nobody checked.

**Recommended fix:** before invoking the callback, verify a return slot
would be free after popping args (`stack.len() - argc < max_stack`) and
fail with `StackOverflow` *before* any side effect; or explicitly allow
the one return push past the limit. Note the pre-check can reject calls
whose native would not have set a return value — failing before effects
is still preferable.

## VM2-07 — Low-medium — `instructions_executed = u64::MAX` snapshot panics on resume

**Locations:** counter increment `script.rs:1417`
(`self.instructions_executed += 1;`), restore accepts the field verbatim
`script.rs:1818`.

Evidence (P15): crafted snapshot with `instructions_executed = u64::MAX`
restores `Ok`; the very next `run` panicked in the probe (caught with
`catch_unwind`; `panicked=true`) on the debug overflow check. In release
(wrapping) it silently wraps to 0, breaking monotonicity instead.
Reachable only via a crafted snapshot (fields are `pub`), not from
bytecode execution. 2,000-case snapshot-mutation fuzz otherwise found
no panics (P22).

**Recommended fix:** `self.instructions_executed =
self.instructions_executed.saturating_add(1);` (one-line), optionally
also rejecting absurd counters at restore.

## VM2-08 — Low — remaining snapshot validation gaps

**Location:** `restore_snapshot`, `script.rs:1752-1810`. The length/base
checks are good (see Verified), but the following are all **accepted**
(P15 battery):

- `frames.len() = 100` of zero-size frames against the default
  `max_call_depth = 64` (stack length is checked against `max_stack`,
  frame count is not checked against anything).
- Arbitrary frame `local_count`: shrunk (1 where program declares 2 →
  `LoadLocal(1)` inside the frame is then unreachable by `local_slot`,
  though a pc at the `Return` still ran) and inflated (10 →
  `LoadLocal(2)` beyond declared locals succeeds). Live frames always
  have `local_count = max(program.locals, argc)`, `argc ≤ 255`.
- Inconsistent combos round-trip untouched: `Finished` + `Some(wait)`,
  `Ready`/`Running` + `Some(wait)`, `Waiting` + `None` (the VM2-01
  manager case), `Ready` + `last_error = Some(DivisionByZero)`,
  arbitrary `instructions_executed` (VM2-07). `tick()` on
  `Finished + wait` silently clears the wait; on `Ready + wait` it
  yields the wait — behaviour depends on an unvalidated combination.

**Recommended fix:** extend restore validation: `frames.len() ≤
max_call_depth`; per-frame
`program.locals ≤ local_count ≤ max(program.locals, 255)`; status/wait
consistency (`Waiting ⇔ wait.is_some()`, `Finished ⇒ wait.is_none()`,
`Ready ⇒ wait.is_none() && last_error.is_none()`; allow
`Running + last_error = BudgetExhausted` which live budget exhaustion
produces). Coordinate the `Waiting ⇔ wait` rule with VM2-01 — until
retention is fixed, manager snapshots legitimately have `Waiting +
None`. Failed restores are already atomic (VM unchanged, P17), which a
stricter validator preserves.

## VM2-09 — Low — jump validation asymmetries

**Locations:** `JumpIfFalse` arm `script.rs:1476-1487`;
`instruction_boundaries` `script.rs:1849-1852`.

- Not-taken `JumpIfFalse` never validates its target: P13 pushed `1`
  then `JumpIfFalse(1)` targeting the interior of the next `PushInt` →
  clean `Finished`, no `InvalidJump`. The falsy twin correctly errors
  (P13b, condition restored to the stack). Malformed offsets are thus
  data-dependent: the same bytecode faults or not depending on runtime
  values.
- `instruction_boundaries` stops linear decoding at the first invalid
  byte (`Err(_) => break`), so a decodable `PushInt` placed after a
  `0xFE` byte is not a boundary: P13d `Jump(1)` over `0xFE` to a valid
  `PushInt`@6 → `InvalidJump(1)`. Conservative, but it means layout is
  implicitly “dense sequential code, no padding/data”; that constraint
  is undocumented.

**Recommended fix:** validate the `JumpIfFalse` target unconditionally
(compute `jump_target` before/regardless of the pop) so malformed
bytecode fails deterministically. Document the dense-layout requirement
of the boundary bitmap, or build boundaries by recursive-descent from
the entry point plus valid jump/call targets.

## VM2-10 — Low — unbounded `WaitUntil` and an extra frame for ready conditions

**Locations:** predicate `script.rs:1178-1180`
(`context.get_global(&key) != 0`; `get_global` defaults unknown keys to
0, `script.rs:49-51`); wait execution `script.rs:1526-1541`.

Evidence (P08/P23b): `WaitUntilCondition` on a never-set key, and on the
empty string, parks the fiber forever — still active after repeated
manager updates, no error, no diagnostic; a typo'd global name silently
hangs the mission thread (it does resume once the global is set, P08b).
Similarly `WaitSeconds(1e38)` passes sanitisation untouched (P06) and
pins the fiber effectively forever. Separately (P08c), an
already-true condition still takes two manager updates to pass (one to
reach the wait and yield, one to evaluate the predicate), whereas
`WaitSeconds(0)`/negative/NaN all collapse to a one-frame wait via
`sanitize_seconds` (`script.rs:19-25, 1522`) — verified for −1.5, NaN,
±∞, −0.0, and int operands including negative (P06).

**Recommended fix:** document that unknown keys wait indefinitely (or
add an opt-in host timeout/diagnostic); consider re-checking a freshly
produced `WaitUntil` predicate once inside `tick()` before yielding, so
an already-true condition does not cost a frame. (Do not similarly
auto-resume zero-second waits in a loop — a `WaitSeconds(0)`/jump loop
would then spin inside one tick.)

## VM2-11 — Low — `instructions_executed` counting is decode-dependent

**Location:** `script.rs:1415-1418` (decode first, then increment).

Evidence (P11): invalid opcode / truncated instruction / empty code →
`exec = 0`, `pc` left *at* the bad byte. Faulting decoded instructions
(Div by zero, invalid jump, call-depth) → counted (`exec = 3` for the
`Div`), `pc` left *past* the instruction. “Executed” therefore means
“decoded and attempted”, which is defensible but undocumented, and a
snapshot of a decode-faulted VM looks identical (counter-wise) to one
that never ran.

**Recommended fix:** document the semantics on `instructions_executed()`
and `ScriptVmSnapshot`, or unify by counting decode attempts after the
budget gate. Budget behaviour itself is unaffected (verified below).

## VM2-12 — Low — no program fingerprint in snapshots

**Locations:** `ScriptVmSnapshot` `script.rs:1151-1161`;
`from_snapshot` `script.rs:1825-1833`. The doc says to restore into a
VM “built from the same program” (`script.rs:1148-1149`) but nothing
enforces it.

Evidence (P18): snapshot of `PushInt(111); Return` restored into a VM
built from `PushInt(222); Return` (same lengths) → accepted, runs and
pushes 222. Shape checks (globals/locals/code lengths) reject
differently-shaped programs, so this needs a same-shaped impostor —
still, a save-file swap or version skew would execute the wrong program
with transplanted stack/frames silently.

**Recommended fix:** store a program fingerprint (hash of
code/strings/natives/globals/locals) in the VM at construction and in
the snapshot; compare on restore. (Adding a field to the `pub` struct
is a breaking change for literal constructors — acceptable at this
stage, or add a constructor/`#[non_exhaustive]` follow-up.)

## VM2-13 — Info — restore does not (and cannot) roll back external effects

**Locations:** `snapshot`/`restore_snapshot` `script.rs:1734-1822`;
doc comment `script.rs:1144-1149`.

Evidence (P19): snapshot taken before a `CallNative`; run (native
counter = 1, event emitted); restore that snapshot into a fresh VM and
re-run → counter = 2 (the re-run's event is the one observed). VM
globals/locals/stack/pc/counter rewind exactly; `ScriptContext`
globals/events and any native-owned state do not. Within a single
timeline budget rollback is exactly-once (P09 sweep), so this is purely
“checkpoint restore replays the segment” semantics — legitimate, but
nowhere stated; save systems must assume natives between checkpoint and
restore are not idempotent-safe to re-run.

**Recommended fix:** document checkpoint/replay semantics on
`snapshot()`/`restore_snapshot()`: external effects (native state,
context globals/events) are not captured; natives in replayable
segments should be idempotent or checkpointed by the host.

## VM2-14 — Low — `Float(NaN)` breaks snapshot equality round-trip

**Locations:** `ScriptValue` derive `PartialEq` `script.rs:299-304`;
snapshot struct derive `script.rs:1150`.

Evidence (P18b): VM finished with `[Float(NaN)]` on the stack;
`from_snapshot(...).snapshot() == original_snapshot` is `false`
(f32 `NaN != NaN`), although the restored state is bit-identical. Any
host dirty-checking snapshots with `==` will spuriously report changes
for NaN-carrying stacks.

**Recommended fix:** manual `PartialEq for ScriptValue` comparing
floats by `to_bits()` (exact snapshot round-trip; makes `-0.0 != 0.0`
bitwise — note `eval_compare` does not use `ScriptValue` equality, so
script comparison semantics are unaffected), or document that snapshot
equality is not a reliable round-trip check when NaNs are present.

---

## Verified-correct areas (mission checklist)

**Call frames**

- `argc > stack size` → `StackUnderflow{opcode:"call", needed:2,
  available:1}` before any pop; stack/frames untouched, VM `Finished`,
  resume is a no-op (P02).
- Recursion to the limit: depth 4 → exactly 4 frames, 5th `Call` →
  `CallDepthExceeded{4}`, `exec=5` (P03). `argc` lands in locals in push
  order (P01b: 10−3=7).
- `Ret` at top level → graceful `Finished`, stack preserved, later
  instructions not executed (P04: `[7]`, `exec=2`).
- Locals isolation: nested call modifying its own locals leaves caller
  (99) and intermediate (5, 333) intact — final stack
  `[8, 333, 5, 99, 111]` (P05). `Ret` truncates to `local_base`
  (`script.rs:1503`); frames from live execution are contiguous.
- `argc > program.locals` expands instead of erroring — see VM2-05.

**Wait opcodes**

- `WaitSeconds`: negative/NaN/+∞/−∞/−0.0 → clamped to 0
  (`sanitize_seconds`); int operands accepted via `as_float`
  (incl. negative → 0, `2` → 2 s); huge finite (1e38) passes through;
  string operand → `TypeMismatch{expected:"number"}`, operand restored
  to the stack, VM `Finished`, `tick → Done` (P06/P06b).
- `WaitUntilCondition`: int operand → `TypeMismatch{expected:"string"}`,
  operand restored (P23). Unknown/empty key waits indefinitely
  (VM2-10); already-true costs one extra fiber frame (P08c).
- Restored waits: pending-in-VM waits survive snapshot → `tick()`
  re-yields them unchanged (P20B); fiber-handoff waits are lost
  (VM2-01) and zero-budget runs discard them (VM2-04).

**Budget rollback / exactly-once**

- Sweep of budgets 1, 2, 3, 5, 7, 16, 1000 over a loop program mixing
  backward jumps, `Call`/`Ret`, and a counting `CallNative` (P09):
  every slice schedule finishes with `exec=73` (identical to the
  single-run total), native called exactly 5 times, identical
  stack `[0,0,0,0,0,5]` and globals `[5]`. Budget 1 therefore stops
  between *every* pair of instructions — including exactly on
  `Call` (frames already pushed, resume enters callee) and
  `CallNative` (native not re-invoked) boundaries.
- Explicit `Call` boundaries at budgets 0–8 (P10f): resume always
  completes with `exec=8`, stack `[5]`, no duplicated work.
- Budget exactly covering a `Wait` returns `Waiting` (not
  `BudgetExhausted`); budget stopping before it leaves `pc` on the
  `Wait` (P10). Budget 0 on a fresh VM: `BudgetExhausted{0}`,
  `pc/exec` unchanged (P10) — but see VM2-04 for the waiting case.
- `instructions_executed` matches the budget while stopping (existing
  infinite-loop test; P09/P10f) except the decode-fault counting
  nuance (VM2-11) and the `u64::MAX` snapshot path (VM2-07).

**Snapshot / restore**

- Rejected with `InvalidSnapshot`: `pc > len`, globals short/long,
  stack 257 > `max_stack` 256, locals short/long (no frames), first
  frame base ≠ `program.locals`, frame gap, frame overlap, frame
  window exceeding locals, frame `return_pc > len` (P15). Stack length
  exactly `max_stack` is accepted (P15).
- Failed restore is atomic: VM snapshot byte-identical afterwards and
  execution continues correctly (P17).
- Same-program round-trip into a different VM works, including a live
  call frame + pending wait (repo test
  `snapshot_round_trips_vm_state`, P20B). `pc == len` / `return_pc ==
  len` are accepted and then behave like fall-through (`EndOfCode`)
  (P15).
- Accepted-but-shouldn't / inconsistent snapshots: VM2-02 (boundaries),
  VM2-08 (frame count/counts/status combos).
- Restore replays external native effects: VM2-13.

**Jump validation & comparisons**

- Interior jumps, `Jump(i32::MAX)`, `Jump(i32::MIN)`, `Jump(-100)`,
  interior call targets, and call-to-`len` are all rejected with typed
  errors, no overflow/panic (P13, P13c, P13e). Jump-to-end deliberately
  allowed → `EndOfCode` next decode (existing test).
- Not-taken `JumpIfFalse` targets are *not* validated (VM2-09).
- Exact mixed comparison holds at 2^24 scale (16,777,217 vs
  16,777,216.0 → Eq 0, Gt 1 — existing test + P14) and for
  int/int and float/float; NaN comparisons follow IEEE-style outcomes
  (Eq 0, Gt 0, Ne 1 — P14). Beyond 2^53 it breaks (VM2-03).

**Panic surface / fuzz**

- 2,000 random-bytecode programs (bounded budgets): 0 panics.
- `ScriptProgram::from_bytes`: 2,000 random inputs + every truncated
  prefix of a valid container: 0 panics.
- 2,000 snapshot mutations (pc, stack, locals, frames, status, wait;
  restore + 32-instruction bounded run): 0 panics, 1,205 accepted
  (acceptance itself is VM2-02/VM2-08 territory, but nothing crashed).
- Targeted edge arithmetic (`i64::MIN / -1` via `wrapping_div`,
  float div-by-zero incl. −0.0, huge jump offsets) is panic-free by
  inspection and probe. The only panic found is VM2-07
  (`u64::MAX` counter from a crafted snapshot, debug builds).

## Bottom line

The v2 core mechanics — frames, budget pause/resume, jump boundaries
during execution, snapshot shape checks — are solid and pass the
embedded tests plus heavy boundary sweeps. The defects cluster at the
seams the new features created: wait state ownership between VM and
fiber (VM2-01, the one High), snapshot validation depth (VM2-02,
VM2-07, VM2-08), and numeric exactness claims (VM2-03). Fixing VM2-01
and hardening `restore_snapshot` (boundaries + frame invariants +
saturating counter) would close most of the risk; the rest are
specification/documentation decisions (VM2-05, VM2-09…VM2-14) that
should be made explicitly rather than inherited accidentally.
