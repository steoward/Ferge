# Adversarial QA — foundation fixes (`2ed9523`: memory / core / ecs)

Scope: `crates/memory`, `crates/core`, `crates/ecs` as merged in
`2ed9523` ("pool ABA, allocator UB, event/scene deadlocks, entity generation
reuse and health bounds"). `git diff 2ed9523 HEAD -- crates/memory crates/core
crates/ecs` is empty, so HEAD code is the merged code. The working tree had
unrelated modifications in other crates at review time; none were touched.

Method: read every file in the three crates, ran the shipped suites, and ran
throwaway probes from `%TEMP%\qa-foundations-probe` (outside the repo)
covering the cases the shipped tests do not: zero-capacity/zero-size and
adversarial-size allocations, wrong-layout/double/stale frees, forged and
next-generation handles, subscribe/emit/reentrant dispatch and listener
panics, resource accounting overflow and register/unload races, concurrent
scene mutation with post-quiescence invariant checks, mid-run system
registration, panicking systems, and non-finite `Health` inputs. Deadlock
probes ran behind 2 s watchdogs; the scene stress behind a 25 s watchdog.
Miri is not installed for this toolchain (`cargo miri` component missing), so
unsafe-code findings are from manual pointer/provenance audit, not a Miri run.

Shipped suites: `cargo test -p ow-memory -p ow-core -p ow-ecs` — **69/69 pass**
(24 memory, 24 core, 21 ecs). Everything below is behaviour those suites do
not cover. Severity: **High** = corruption/crash on plausible use;
**Medium** = wrong result or lost state on edge input, or a claim the code
does not keep; **Low** = surprising semantics, documentation gap, or
theoretical-only failure.

---

## High

### F1. Concurrent `Scene` mutation corrupts the graph (phantom roots, orphans)

- Where: `crates/core/src/scene.rs:102-114` (`create_node` inserts into
  `nodes`, drops the lock, then pushes to `root_nodes`);
  `:117-151` (`destroy_node` collects the subtree under a read lock, drops it,
  re-acquires the write lock to remove, then prunes `root_nodes` after
  dropping `nodes`); `:165-216` (`set_parent` mutates the node graph under
  `nodes.write()`, drops it at `:206`, then updates `root_nodes`).
- Evidence: probe `scene-stress` (8 threads × 300 mixed
  create/set_parent/destroy/get ops per round, invariant check after
  quiescence) failed **4/4 runs** within 12 rounds:
  - run 1: round 3 `ROOT MISMATCH` — `root_nodes` contained phantom `NodeId(5)`
    not in the live parentless set;
  - run 2: round 6 `ROOT MISMATCH`; run 3: round 0 `ROOT MISMATCH`;
  - run 4: round 5 `ORPHAN node NodeId(168) parent NodeId(117) missing`.
  No hang — the stress always completed well inside the watchdog, so this is
  incoherence, not deadlock. The mechanisms are all in the code: a node can
  be destroyed between its `nodes` insert and its `root_nodes` push (phantom
  root); two racing `set_parent` calls can update `root_nodes` in the
  opposite order to the graph update (missing/extra root); a child can be
  reparented into or out of a subtree in the gap between `destroy_node`'s
  read-lock collection (`:120-138`) and its write-lock removal (`:140-148`),
  leaving an orphan or deleting a node that was moved to safety.
- Fix: make `nodes` + `root_nodes` + `next_node_id` one lock
  (`RwLock<SceneInner>`), or hold both locks (nodes → roots, consistently)
  across each whole operation. In particular `destroy_node` must collect and
  remove the subtree under a single write acquisition. Add a concurrent
  stress test asserting `root_nodes == {nodes with parent == None}` and
  parent/child symmetry after quiescence. Note `Engine` wraps `Scene` in an
  external `RwLock`, but `Scene`'s own interior locks invite direct
  concurrent `&Scene` use, which is exactly what breaks.

---

## Medium

### F2. `FreeListAllocator::dealloc` trusts caller ptr/layout — safe code can alias live allocations

- Where: `crates/memory/src/allocator.rs:141-166` (range check plus
  "overlaps an existing free block" check only), `:211-248`
  (`insert_free_region`).
- Evidence (all via safe calls, no `unsafe` in the probe):
  - Oversized free: alloc `a`, `b` (8 B each, adjacent); `dealloc(a, 16-byte
    layout)` → `used() == 0` while `b` is still live; next two allocations
    return `c == a` and **`d == b`, aliasing the live allocation**.
  - Stale double-free after reuse: alloc `a`, free it, alloc `c` (reuses `a`),
    free `a` again → not detected (the region is live, not free); next alloc
    **`d == c`**.
  - Middle free: alloc 32 B at `a`; `dealloc(a+16, 16)`; next 16 B allocation
    returns `a+16`, inside the live block.
  - Undersized free leaks: alloc 16 B, `dealloc(ptr, 8)` → `used() == 8`
    phantom bytes that no allocation can reach.
  Correct-use behaviour is fine (shipped randomized model test passes), and
  double-free/foreign-pointer guards work *before* reuse. But the new guards
  only check overlap against the free list, never that `(ptr, layout)` is a
  live allocation this allocator handed out.
- Fix: either track live allocations (`ptr → layout` map, validated in
  `dealloc`) or make `dealloc` an `unsafe fn` with a documented precondition
  "ptr/layout must be exactly a live allocation returned by `alloc`, freed
  once" — the current safe signature promises more than the implementation
  checks. At minimum document the exact-match requirement at
  `allocator.rs:141`.

### F3. `FreeListAllocator` recursion depth grows with fragmentation — stack overflow crash

- Where: `crates/memory/src/allocator.rs:195-207` (`remove_block` recurses
  per free block), `:211-249` (`insert_free_region` recurses per block).
- Evidence: probe `freelist-recursion` — 6000 live 8-byte blocks in a 1 MiB
  arena on a thread with a 256 KiB stack, freeing every other block in
  address order (each insert recurses one frame deeper). Process aborted
  with stack overflow (`0xC00000FD`, exit `-1073741571`); no result returned.
  Depth is unbounded in the number of free blocks, and each frame carries
  locals, so small-stack worker threads (common in game thread pools) crash
  at fragmentation levels a main thread might survive.
- Fix: rewrite `insert_free_region` and `remove_block` iteratively (walk to
  the predecessor/successor with an explicit loop) — `first_fit` and the
  `dealloc` overlap scan at `:156-164` are already iterative.

### F4. `ResourceManager` memory accounting: unchecked `+=` overflow, and insert/add not atomic

- Where: `crates/core/src/resource.rs:57-58` — entry inserted under
  `resources.write()` (guard dropped at end of statement), then
  `*self.total_memory.write() += size` as a separate lock acquisition;
  `:73`/`131` show the nested resources→total order used elsewhere.
- Evidence: register two resources with `size_in_bytes() == usize::MAX/2 + 1`
  (a safe `Resource` impl returning adversarial sizes):
  - debug probe: second `register` **panics** on the overflow (`count=2`,
    total still shows only the first);
  - release probe (`cargo run --release`): no panic, `total_memory()` wraps
    to **0 with `resource_count() == 2`**.
  Separately, the split insert/add means a concurrent reader can observe the
  entry (`get`/`get_resources_by_type`) before its bytes are counted, and an
  `unload_all` landing in the window drains and zeroes the entry, after
  which the register thread adds phantom bytes for a resource that no longer
  exists and returns a handle to nothing. A 16k-register stress against
  continuous `unload_all` did not land the final mismatch in that run, so
  the atomicity half is code-order evidence; the overflow half is reproduced
  in both build modes.
- Fix: hold the `resources` write lock across insert + accounting (consistent
  with the resources→total order in `unregister`/`unload_all`), and use
  checked addition (roll the insert back and panic/fail on overflow, or
  document saturation). `registered_size` + `saturating_sub` at `:74` already
  prevents the opposite underflow; only the add side is unguarded.

### F5. A panicking `EventBus` listener silently drops the rest of the batch

- Where: `crates/core/src/event.rs:46-57` — `process_events` `mem::take`s the
  whole queue, then loops listeners with no panic isolation.
- Evidence: listeners L1/L2/L3, L2 panics on event 1. Probe log after
  `catch_unwind`: `[(1,1), (2,1)]`, `pending_events() == 0`. L3 never saw
  event 1 and *no* listener saw event 2 — both events were consumed from the
  queue and dropped with the unwound frame.
- Fix: isolate each listener call (`catch_unwind(AssertUnwindSafe(...))`),
  continue dispatching, and surface/record listener failures; or document
  explicitly that a listener panic discards the in-flight batch. Silent
  loss is the worst option.

### F6. `EventBus` listeners can never be unsubscribed (lifetime leak)

- Where: `crates/core/src/event.rs:30-36` — `subscribe` returns `()`, there is
  no `unsubscribe`/subscription handle anywhere in the API (`:30-67`).
- Evidence: by inspection — once subscribed, a closure (and everything it
  captures) lives until the `EventBus` is dropped. `Engine` holds the bus in
  an `Arc` for its whole lifetime (`crates/core/src/engine.rs:48`), so dead
  owners' listeners accumulate and keep firing for the life of the engine.
  The snapshot dispatch at `:51` already makes removal cheap to support.
- Fix: return a subscription id/handle from `subscribe` and add
  `unsubscribe(id)`; snapshot semantics mean removal takes effect on the
  next dispatch, which should be documented.

### F7. A panicking system permanently strips **all** systems from `World`

- Where: `crates/ecs/src/world.rs:74-89` — systems are `mem::take`n out of
  the `RwLock`, run, and only restored on the normal-completion path
  (`:86-88`).
- Evidence: world with a recording system + a panicking system,
  `system_count() == 2`. After `catch_unwind(run_systems(Update))`:
  recorder ran (`log == ["rec"]`) but **`system_count() == 0`** — both
  systems are gone, silently, for every subsequent frame.
- Fix: restore on unwind as well — e.g. an RAII guard whose `Drop` merges the
  taken systems back (ahead of any added mid-run), or `catch_unwind` around
  each `run` with restore-before-`resume_unwind`. The `run_systems` taking
  pattern itself is fine (see Passes).

### F8. `Scene::get_node_mut` returns a clone — mutations are silently discarded

- Where: `crates/core/src/scene.rs:158-160`
  (`self.nodes.write().get_mut(&id).cloned()`). Pre-existing (unchanged by
  `2ed9523`), but very much live code.
- Evidence: probe — set `name = "mutated"` and `parent = Some(999)` on the
  returned node; `get_node` afterwards still shows `name="orig"`,
  `parent=None`. The write lock is taken only to clone. Downstream impact is
  visible in `src/main.rs:58-68`, where camera/player transforms assigned
  through `get_node_mut` never reach the scene.
- Fix: offer mutation under the lock, e.g.
  `with_node_mut(id, |node| ...) -> Option<R>`, and rename/deprecate
  `get_node_mut` to make the clone semantics name-obvious (or return a
  mapped write guard as `parking_lot::MappedRwLockWriteGuard`).

### F9. `destroy_node` is quadratic in subtree size

- Where: `crates/core/src/scene.rs:129` (`doomed.contains(&current)` inside
  the collection loop), `:151` (`root_nodes.retain(... !doomed.contains)`).
- Evidence: probe `scene-wide` (root with N children, destroy timing isolated
  after build): N=8000 → 127 ms; N=16000 → 563 ms; **N=32000 → 2.29 s**
  (~4× per doubling). A 32k-wide subtree destroy is a multi-second hitch.
- Fix: collect into a `HashSet<NodeId>` (cycle guard included) and retain
  roots against the set. Same treatment for `add_child`'s linear
  `contains` at `:55` if wide-parent construction matters (build was also
  quadratic in the probe).

### F10. `Health` bounds are defeated by non-finite inputs

- Where: `crates/ecs/src/component.rs:38-56`.
- Evidence: finite/negative-damage bounds from the fix all hold, but:
  - `Health::new(100.0)` then `take_damage(f32::NAN)` → `current = NaN`,
    `ratio() = NaN`, `is_alive() == false`; a subsequent `heal(10.0)` does
    not recover (NaN + 10 clamped is NaN) — the entity is permanently stuck.
  - `Health::new(f32::INFINITY)`: `ratio()` is NaN from birth (`inf/inf` at
    `:52`), violating the "ratio never leaves [0,1]" property the tests
    assert for finite inputs.
  - `Health::new` stores NaN `max` verbatim (`current = max = NaN`);
    damage/heal then propagate NaN (no panic — `clamp` only validates its
    bounds, and `:39`'s `.max(0.0)` turns NaN bound into 0.0).
- Fix: sanitize at the boundary — ignore non-finite `damage`/`heal`, define
  non-finite/negative `max` handling in `new` (e.g. coerce to 0.0), and
  guard `ratio()` against non-finite state. (Fields are `pub`, so direct
  assignment can still bypass this — worth a doc note.)

---

## Low / semantics

### L1. ID-counter exhaustion is unhandled (theoretical)

- Where: `crates/memory/src/pool.rs:40,48` (`index as u32` truncates past
  2³² slots; `get` compares against `len as u32`); `crates/core/src/resource.rs:44-45`,
  `crates/core/src/scene.rs:104-106`, `crates/ecs/src/world.rs:33-38`
  (`*next += 1` on `u64`; in release the wrap reuses id 0 and the
  `HashMap::insert` silently overwrites the live entry at that id).
- Evidence: by inspection; not runtime-reachable in practice (2⁶⁴ creates, or
  a >4-billion-slot pool whose tables alone exceed RAM). The pool's
  *generation* retirement at `u32::MAX` is correctly handled (see Passes);
  only the index/counter widths are not.
- Fix: `checked_add` with panic/retire on exhaustion, consistent with the
  generation-retirement policy; `u32::try_from(index)` in `Pool::insert`.

### L2. Allocator constructors panic on absurd sizes (no UB, but no `try_new`)

- Where: `crates/memory/src/allocator.rs:6-9,18-24`, same pattern in
  `stack_allocator.rs:4-7,16-22`.
- Evidence: probe `BumpAllocator::new(usize::MAX)` panics cleanly
  ("invalid backing allocation size …") from the `Layout` check before any
  allocation — no UB. Individual huge allocations behave correctly
  (`alloc` of 2⁴⁰ returns `None`; `isize::MAX` size cannot even form a
  `Layout` on this target). But `new` returning `Self` makes panic the only
  failure channel for e.g. a user-supplied arena size at engine startup.
- Fix: add `try_new(size) -> Option<Self>` alongside the panicking `new`.

### L3. Reentrancy deadlocks the shipped tests don't probe

- Where: `crates/ecs/src/entity.rs:63-70` — `with_component_mut` holds the
  store write lock while running the caller's closure.
  `crates/core/src/resource.rs:81,135` — `unregister`/`unload_all` take the
  resource's own write lock to call `unload()`.
- Evidence (2 s watchdogs, both still blocked at timeout):
  - closure passed to `with_component_mut` calling `get_component` on the
    same entity → deadlock (read attempted under held write lock);
  - holding `manager.get(h).write()` guard and calling `manager.unregister(h)`
    from the same thread → deadlock inside the unload at `resource.rs:81`.
- Fix: document "closures/unload must not touch the same entity/resource;
  do not hold a `get()` guard across `unregister`" in rustdoc — the locks
  are exposed by the API, so these are plausible mistakes, not exotic ones.

### L4. `world.system_count()` lies during `run_systems`; mid-run semantics are snapshot-only

- Where: `crates/ecs/src/world.rs:74-89`.
- Evidence: probe spawner system logged `count_during=0` (systems are taken
  out), `count_after_add=1`; a `HIGH`-priority system added mid-run does not
  run until the *next* run (then it correctly sorts first). Final
  `system_count() == 3` and equal-priority insertion order are correct.
- Fix: track the taken count so `system_count()` is accurate during a run
  (or document the window). The snapshot/no-run-this-frame behaviour itself
  is deterministic and defensible; it just isn't documented on `World`.

### L5. Stale retained `Entity` clones stay fully usable after destroy; `EntityBuilder` defaults collide

- Where: `crates/ecs/src/entity.rs:20-24` (`#[derive(Clone)]` shares the
  component store), `:108-110` (builder defaults to `EntityId::new(0)`);
  `crates/ecs/src/world.rs:47-56` (destroy removes the map entry only).
- Evidence: probe — after `destroy_entity(e)`, `world.get_entity(e)` is
  `None` but a previously cloned `Entity` still reads `Health(42)` and
  accepts writes; the *reused* slot gets a fresh store (no ABA cross-talk —
  see Passes). Two `EntityBuilder::new().build()` calls both yield
  `EntityId { id: 0, generation: 0 }`.
- Fix: decide and document the semantics — clearing the store on destroy
  makes retained clones inert; alternatively document that a cloned `Entity`
  is an orphaned but live store. Make the builder's id required/`Option`.

### L6. `EventBus` reentrant dispatch breaks global FIFO (deterministic, loss-free)

- Where: `crates/core/src/event.rs:42-57` (docs promise FIFO/subscription
  order; implementation is batch-snapshot).
- Evidence: probe (matches the shipped test's expected log): listener 1
  emits event 3 and calls `process_events()` reentrantly during event 1 →
  order `(1,1) (1,3) (2,3) (2,1) (1,2) (2,2)`. Event 3 reaches everyone
  before event 1 reaches listener 2. No events are lost or duplicated, and
  single-threaded non-reentrant dispatch is exactly FIFO; concurrent
  `process_events` calls from two threads likewise split batches via the
  atomic `mem::take` (no loss, but inter-thread ordering is arbitrary).
- Fix: either document batch-local ordering and forbid/document reentrant
  `process_events`, or implement a dispatch loop that processes one queued
  event at a time globally.

### L7. `ResourceManager` semantic caveats (snapshot accounting, `unload_all` snapshot)

- Where: `crates/core/src/resource.rs:21-24,49-58` (only the
  registration-time size is ever counted), `:126-137` (`unload_all` drains a
  snapshot, then unloads outside the lock), `:96-102` (`get_typed`).
- Evidence:
  - A resource growing 10 → 20 B while alive keeps `total_memory() == 10`
    until unregister (shipped test documents the choice: registered size
    prevents underflow — that part works; the total is a registration-time
    snapshot, not current usage).
  - Probe: a resource whose `unload()` registers a new resource leaves
    `resource_count() == 1, total_memory() == 7` after `unload_all()` —
    "all" means "everything drained at call time", which the name/docs
    don't say.
  - `get_typed::<T>(valid_handle)` returns `None` always. This is now
    *documented* (`:96-99`) and test-asserted, so it matches its contract —
    but it is a silent stub: callers get `None` for valid handles with no
    way to distinguish "unsupported" from "stale". Recommend deprecating it
    or implementing typed storage, rather than leaving a trap.
- Fix: rename/document `total_memory` as registration-time accounting;
  document `unload_all` snapshot semantics; deprecate `get_typed`.

### L8. Handles are forgeable public tuples (by design — know what they are)

- Where: `crates/memory/src/pool.rs:4-7`, `crates/core/src/resource.rs:6-9`,
  `crates/ecs/src/entity.rs:9-12`, `crates/core/src/scene.rs:6` — all handle
  fields are `pub` and generations/ids are predictable.
- Evidence: probe — after freeing slot 0 (gen 0→1), a forged
  `PoolHandle{index:0, generation:1}` returned `None` while empty, then
  became a *working* handle the moment the legitimate reuse created that
  exact tuple. Stale-handle ABA protection works; the tuples are simply not
  capabilities and must not be treated as secrets/authorization.
- Fix: none needed for engine-internal use; add a doc line "handles are
  identifiers, not capabilities" to each handle type.

### L9. `StackAllocator` markers are forgeable addresses

- Where: `crates/memory/src/stack_allocator.rs:53-63` — any in-range,
  non-ahead `usize` is accepted, not just previously returned markers.
- Evidence: probe — `free_to_marker(base + 4)` (arithmetic on a legitimate
  marker) rewound into the middle of a live 8-byte allocation; the next
  allocation overlapped its second half. Out-of-range/ahead markers are
  correctly ignored (shipped test).
- Fix: document markers as opaque single-use tokens that must come from
  `get_marker` unmodified (the usual stack-allocator contract). Tracking
  allocation boundaries to validate markers is possible but probably not
  worth it.

---

## Verified — the merged fixes that hold

- **Pool ABA / clear / retirement** (`pool.rs`): generation retention across
  `clear` works (probe: pre-clear handles `b`/`c` stay `None` after reinsert;
  stale double-`remove` after reuse does not free the new occupant). Retired
  slots at `u32::MAX` handled correctly by inspection: `remove` does not
  recycle (`:89-94`), `clear` excludes `MAX` slots from the free list
  (`:133-135`), and a `MAX` handle can only match an empty, never-reused
  slot. Not runtime-probed (needs 2³² cycles on one slot). Iteration during
  remove is impossible in safe code — `iter`/`iter_mut` borrow the pool
  (`:111-117`), so structure mutation mid-iteration is a borrow error.
  Forged out-of-range/wrong-generation handles rejected (shipped tests +
  probe). Caveat: L8.
- **Bump/Stack/FreeList correct-use paths** (`allocator.rs`,
  `stack_allocator.rs`): zero-capacity arenas return `None` for non-zero
  sizes and an aligned dangling pointer for zero-size (consuming nothing);
  alignment up to 4096 honoured via absolute-address padding; checked
  arithmetic returns `None` instead of overflowing (2⁴⁰ probe); exact-fit
  exhaustion and reset/marker round-trips pass shipped model tests;
  FreeList coalescing + padding/tail reclamation correct under correct use
  (shipped randomized alloc/dealloc model, `used()` exact). Manual
  miri-style audit of the unsafe paths found no UB in correct use: backing
  layout uses `max(1)` so `alloc`/`dealloc` layouts always match, pointer
  advances stay within or one-past the backing allocation, drops recompute
  the identical layout. The failures are F2/F3 (misuse robustness and
  recursion), not bounds errors.
- **EventBus dispatch** (`event.rs`): subscribe/emit during dispatch no
  longer deadlock (snapshot taken, locks released before callbacks);
  events emitted mid-dispatch queue for the next call; listeners subscribed
  mid-dispatch join at the next dispatch; single-threaded FIFO +
  subscription order exact. Caveats: F5, F6, L6.
- **ResourceManager registry** (`resource.rs`): stale/forged-type handles
  rejected in `get` and `unregister`; exactly-one unload on unregister
  (retained `Arc` observes `is_loaded() == false`, registry returns `None`);
  ids monotonic (modulo L1); size-change cannot underflow
  (`registered_size` + `saturating_sub`); `unload_all` basics and
  by-type sorted listing pass. `get_typed` always-`None` matches its
  documented contract (L7). Lock ordering resources→total is consistent in
  `unregister`/`unload_all`; no deadlock observed under register/unload_all
  stress. Caveats: F4, L3, L7.
- **Scene single-threaded graph ops** (`scene.rs`): destroying a parent
  removes the whole subtree and prunes roots; destroying a child detaches
  it; reparenting moves children/roots correctly; cycle requests
  (descendant-as-parent, self-parent, unknown nodes) leave the graph
  unchanged (shipped tests + randomized invariant test). `find_by_name` is
  deterministic (lowest id), `find_by_tag` sorted. Caveat: F1 (concurrency),
  F8, F9.
- **ECS entity reuse** (`world.rs`, `entity.rs`): destroyed slots reused
  with generation+1; stale `EntityId` cannot read or destroy the new
  occupant (probe: future-generation forged id → `None`/`None`); component
  stores are per-incarnation (reused slot does not share the stale clone's
  store); concurrent create/destroy shipped test passes; `MAX`-generation
  slots are retired rather than wrapped (`world.rs:52-54`, same policy as
  the pool, verified by inspection).
- **ECS system ordering** (`world.rs:74-89`): priority-then-insertion order,
  stable across runs; systems added mid-run never run in the current pass
  and keep insertion order for equal priorities on later runs (shipped test
  + probe). Caveat: F7, L4.
- **Health finite bounds** (`component.rs`): damage/heal clamp to
  `[0, max]` with negative amounts and non-positive max handled (shipped
  tests). Caveat: F10.
- **Engine** (`engine.rs`): the duplicate frame-count increment in `run()`
  is gone; `update` dispatches queued events; no foundation issues found.

---

## Reproduction

```text
cargo test -p ow-memory -p ow-core -p ow-ecs        # 69/69 pass
%TEMP%\qa-foundations-probe> cargo run --quiet            # F2,F4,F5,F7,F8,F10,L4,L5,L9 probes
%TEMP%\qa-foundations-probe> cargo run --quiet deadlock-resource   # L3
%TEMP%\qa-foundations-probe> cargo run --quiet deadlock-entity     # L3
%TEMP%\qa-foundations-probe> cargo run --quiet scene-stress 12     # F1
%TEMP%\qa-foundations-probe> cargo run --quiet scene-wide 32000    # F9
%TEMP%\qa-foundations-probe> cargo run --quiet freelist-recursion  # F3 (stack overflow abort)
```
