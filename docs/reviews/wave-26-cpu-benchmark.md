# CPU rasteriser benchmark record (W26-11)

One run of the ignored CPU rasteriser benchmark
(`crates/render/src/rasterizer.rs:3494`, `bench_rasterizer_640x480`) in release on
the owner's desktop. This is a record, not a gate, and no number here is compared
to anything external.

## Setup

- **Date:** 2026-12-19, 18:46 local (+04:00).
- **HEAD at launch:** `f22742be552a45cb757029583243472253255c37`. The checkout is
  shared with the rest of the swarm, so HEAD advanced while the release build ran
  (docs-only commits `7a62f2c` and `34299325`); the test binary was built from the
  launch checkout plus whatever the other agents had on disk.
- **CPU:** Intel(R) Core(TM) i7-9700K CPU @ 3.60GHz, 8 cores / 8 logical
  processors.
- **RAM:** 34,298,990,592 bytes (~32 GiB).
- **OS:** Windows 10 Pro, version 26H2.
- **Toolchain:** rustc 1.100.1 (20ddd0171 2026-11-25), cargo 1.100.1
  (3acc79c0c 2026-11-05).
- **Command:**

```powershell
cargo test -p ow-render --release -j 2 -- --ignored bench_rasterizer_640x480 --nocapture
```

## Verbatim output

```
    Finished `release` profile [optimized] target(s) in 1m 09s
     Running unittests src\lib.rs (target\release\build\ow-render/8ddcc9f53fccad56\out\ow_render-8ddcc9f53fccad56.exe)

running 1 test
bench 640x480: 9216 tris/frame (2 passes), 27.71 ms/frame parallel, 614400 fragments, 307200 passed
bench 640x480: 104.24 ms/frame serial
test rasterizer::tests::bench_rasterizer_640x480 ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 508 filtered out; finished in 1.58s

   Doc-tests ow_render

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 1 filtered out; finished in 0.00s
```

The test itself passed (`1 passed; 0 failed`); the PowerShell wrapper around the
command reported exit code 1 only because cargo's stderr progress lines
("Compiling ...") are surfaced as `NativeCommandError` by the shell.

## Caveat: shared host

This is a single sample from a desktop that was concurrently running the rest of
the swarm's builds and tests against the same `target/` directory. Wall-clock
numbers therefore include contention from other processes and will vary between
runs; they describe this machine at this moment, not a reproducible baseline.
The parallel/serial pair (27.71 ms vs 104.24 ms per frame) was measured in the
same process, serial after parallel, with 2 warm-up frames each.

No Rust file was edited for this record; the only change is this document.
