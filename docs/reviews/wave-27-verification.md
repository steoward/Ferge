# Wave 27 verification - W26-10 async-streamer determinism

Turns the two W26-10 DoD items that `wave-26-merges.md:209-219` recorded as unrecorded
in the tree - the mutation proof and the repeated runs of the latch-based test - into
observed results.

- **HEAD at run:** `2bac2e798a57da4f86ff8c6bf8efb25bdb5aa2df` (verified before the runs;
  `crates/asset` was clean). HEAD was `6d41206` when this was written; that commit
  touches only `crates/platform/src/window.rs`, and
  `crates/asset/src/async_streamer.rs` is blob `f395ad4` at both HEADs, so both records
  apply to either.
- **Date:** 2026-12-20, Windows (win32), rustc/cargo 1.100.1.
- **Shared-host caveat:** this machine was shared with the rest of the wave-27 swarm
  (parallel `cargo` builds at `-j 2`), so the durations below are one sample, not a
  baseline. No GTA V asset was read.

## Mutation proof - capacity check removed

Test: `bounded_capacity_rejects_until_space_is_available`
(`crates/asset/src/async_streamer.rs:1254`).

Mutation: in `AsyncStreamer::try_submit` (`async_streamer.rs:457`), delete the
bounded-queue guard:

```rust
        if state
            .max_pending
            .is_some_and(|max_pending| state.queue.len() >= max_pending)
        {
            return Err(SubmitError::Full);
        }
```

Command:

```text
cargo test -p ow-asset --lib -j 2 bounded_capacity_rejects_until_space_is_available
```

Verbatim output (exit code 101):

```text
   Compiling ow-asset v0.1.0 (D:\Projects\OpenWorldEngine\crates\asset)
warning: field `max_pending` is never read
   --> crates\asset\src\async_streamer.rs:224:5
    |
214 | struct State {
    |        ----- field in this struct
...
224 |     max_pending: Option<usize>,
    |     ^^^^^^^^^^^
    |
    = note: `#[warn(dead_code)]` (part of `#[warn(unused)]`) on by default

warning: `ow-asset` (lib test) generated 1 warning
    Finished `test` profile [unoptimized + debuginfo] target(s) in 3.46s
     Running unittests src\lib.rs (target\debug\build\ow-asset/9373915a3f74f9f3\out\ow_asset-9373915a3f74f9f3.exe)

running 1 test
test async_streamer::tests::bounded_capacity_rejects_until_space_is_available ... FAILED

failures:

---- async_streamer::tests::bounded_capacity_rejects_until_space_is_available stdout ----

thread 'async_streamer::tests::bounded_capacity_rejects_until_space_is_available' (24588) panicked at crates\asset\src\async_streamer.rs:1284:9:
assertion `left == right` failed: a full bounded queue must reject with the typed Full error
  left: Ok(())
 right: Err(Full)
note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace


failures:
    async_streamer::tests::bounded_capacity_rejects_until_space_is_available

test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 484 filtered out; finished in 0.00s

error: test failed, to rerun pass `-p ow-asset --lib`
```

Notes: the assertion is at `async_streamer.rs:1290` at HEAD; `:1284` is its shifted
line in the mutated copy (six removed lines). The dead-code warning on `max_pending`
is the expected side effect of the mutation.

Revert: the guard was restored verbatim immediately after the run.
`git hash-object crates/asset/src/async_streamer.rs` equals
`HEAD:crates/asset/src/async_streamer.rs` (`f395ad432d186c910c4afaaca60a8855376691d5`),
and `git diff -- crates/asset/src/async_streamer.rs` is empty - no source change remains.

## Repeated runs of the latch-based test

Command, run 10 times sequentially:

```text
cargo test -p ow-asset --lib -j 2 bounded_capacity_rejects_until_space_is_available
```

| Run | Exit | Result line |
|---|---|---|
| 01 | 0 | `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 484 filtered out; finished in 0.00s` |
| 02 | 0 | `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 484 filtered out; finished in 0.00s` |
| 03 | 0 | `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 484 filtered out; finished in 0.00s` |
| 04 | 0 | `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 484 filtered out; finished in 0.00s` |
| 05 | 0 | `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 484 filtered out; finished in 0.00s` |
| 06 | 0 | `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 484 filtered out; finished in 0.00s` |
| 07 | 0 | `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 484 filtered out; finished in 0.00s` |
| 08 | 0 | `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 484 filtered out; finished in 0.00s` |
| 09 | 0 | `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 484 filtered out; finished in 0.00s` |
| 10 | 0 | `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 484 filtered out; finished in 0.00s` |

All 10 runs passed. Verbatim output of run 01 (the first run recompiled the reverted
source, which is why it shows `Compiling`):

```text
   Compiling ow-asset v0.1.0 (D:\Projects\OpenWorldEngine\crates\asset)
    Finished `test` profile [unoptimized + debuginfo] target(s) in 3.27s
     Running unittests src\lib.rs (target\debug\build\ow-asset/9373915a3f74f9f3\out\ow_asset-9373915a3f74f9f3.exe)

running 1 test
test async_streamer::tests::bounded_capacity_rejects_until_space_is_available ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 484 filtered out; finished in 0.00s
```

No failure occurred in the repeated runs; had one occurred it would be recorded here
with its output and reason.
