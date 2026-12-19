# W25 GL error diagnosis: `GL_INVALID_VALUE` after exact parity in the two HLSL arm oracles

- **Package:** gl-error-diagnosis
- **HEAD during the investigation:** `7526a12` -> `c7c6739` (the tree moved while I read it; the
  gate record's numbers are from `7437a73`)
- **GPU:** ATI Radeon RX 580, driver `31.0.21924.61`, `OpenGL 4.6.0 Compatibility Profile Context 26.1.1.251211`
- **Method:** reproduced both ignored oracles on this desktop, then replayed the downsample
  oracle's exact GL call sequence in a throwaway probe crate **outside the repo**
  (`%TEMP%\opencode\glprobe`) with `glGetError()` drained after every step. No project file was
  modified; this document is this package's only output.

## Verdict

The `0x501` is **not** raised by the negative control, by the uniform-block upload path, by
`glBindBufferBase`, or by any draw. It is raised during **shader program creation**, by a call to
`glGetUniformiv` that passes the wrong number of arguments to the real GL entry point:

- **Offending call:** `glGetUniformiv` invoked from `separate_sampler_units` at
  `crates/platform/src/window.rs:3238`, through the wrapper at
  `crates/platform/src/window.rs:2763-2769`, whose function-pointer type is declared at
  `crates/platform/src/window.rs:2549`.
- The real GL signature is `void glGetUniformiv(GLuint program, GLint location, GLint *params)`
  (three arguments). The shim declares and calls it with **two**: `(location, params)`.
- On x86-64 Windows this makes the driver read `program = location` (a uniform location, e.g. `0`)
  and `location = <the params pointer>`, with the real params pointer coming from stale register
  state. `program = 0` is not a program object, so the driver raises `GL_INVALID_VALUE`.
- Introduced by commit `e8dc454` ("platform: validate linked programs and separate sampler units
  before the check", 2026-12-18 23:24 +0400), which added both the validation path and this query.

The parity numbers are exact and unaffected: the query's only purpose is to save and restore a
sampler's texture unit around `glValidateProgram`, and the shader draws themselves are correct.

## Exact offending call, proven

Real entry point, called correctly (three arguments):

```text
glGetUniformiv(program, location, params)  [correct 3-arg] -> 0     [clean]
```

What the shim actually does (two arguments, so `program` is the uniform location):

```text
glGetUniformiv(program = 0, location, params)  [what the shim does]: 0x501   [DIRTY]
```

The wrapper body (`crates/platform/src/window.rs:2763-2769`):

```rust
pub unsafe fn glGetUniformiv(location: i32, params: *mut i32) {
    let ptr = get_proc_address("glGetUniformiv");
    if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
        let func: PfnGlGetUniformiv = std::mem::transmute(ptr);
        func(location, params);
    }
}
```

with `pub type PfnGlGetUniformiv = unsafe extern "system" fn(i32, *mut i32);` at line 2549.

## Reproduction

Both oracles fail exactly as recorded in `docs/reviews/wave-25-gpu-gate.md`:

```text
cargo test -p ow-render --lib -j 2 -- --ignored --nocapture --exact gpu_deferred::tests::hlsl_downsample_arm_matches_the_rust_constant

  downsample parity (derived UBO vs Rust glUniform): MAE 0.000000 | worst channel delta 0 | differing pixels 0 / 1024
  [blocks unbound] downsample vs Rust: MAE 43.830078 | differing pixels 1024 / 1024
  panicked at crates\render\src\gpu_deferred.rs:9024:13:   (8975 at the gate's HEAD)
  GL error GL_INVALID_VALUE (0x501)
```

```text
cargo test -p ferge-prologue --lib -j 2 -- --ignored --nocapture --exact render::tests::hlsl_ground_shadow_arm_matches_the_rust_constant_through_the_pass

  ground-shadow pass parity (derived UBO vs Rust glUniform): MAE 0.000000 | coverage rust 10919 px, hlsl 10919 px, missing 0, extra 0
  panicked at prologue\src\render.rs:6346:13:            (6335 at the gate's HEAD)
  assertion `left == right` failed: GL error 0x501
    left: 1281
   right: 0
```

## Bisection evidence (downsample oracle, step by step)

The probe crate replays the test's exact sequence: same window config, same deterministic 64x64
source, same 32x32 framebuffer, same four shader sources, the same `GlProgram` creation calls
(so the same debug-only validation), the same UBO creation and uploads, and the same draws
including the unbound-block negative control. A bounded `glGetError` drain runs after each step:

```text
GL version: 4.6.0 Compatibility Profile Context 26.1.1.251211
[clean] context creation
[clean] source texture
[clean] framebuffer
[DIRTY] Rust program creation (incl. glValidateProgram): 0x501
  Rust locations: u_source 0 u_texel 1
  direct glValidateProgram -> true, status 1
[clean] direct glValidateProgram (color texture on unit 0)
  direct glValidateProgram (source texture) -> true, status 1
[clean] direct glValidateProgram (source texture on unit 0)
  direct glValidateProgram (no texture) -> true, status 1
[clean] direct glValidateProgram (no texture on unit 0)
  active uniforms 2, max length 9
[clean] glGetActiveUniform(0) type 35678            (sampler2D)
[DIRTY] glGetUniformiv(sampler location)  [shim: 2 args]: 0x501
[clean] glUniform1i(sampler location, 0)
[clean] glGetUniformiv(program, location, params)  [correct 3-arg] -> 0
[DIRTY] glGetUniformiv(program = 0, location, params)  [what the shim does]: 0x501
[clean] glGetActiveUniform(1) type 35664            (vec2)
[clean] ground-shadow derived program creation (no sampler)
[clean] ground-shadow direct glValidateProgram
[DIRTY] derived program creation (incl. glValidateProgram): 0x501
[clean] glUniformBlockBinding
[clean] glBufferData(GL_UNIFORM_BUFFER)
[clean] glBindBufferBase(0, buffer)
[clean] draw Rust arm
[clean] draw derived arm (block bound)
[clean] glBindBufferBase(0, 0) - unbind
[clean] draw derived arm (block unbound)
```

Every step is clean except the `glGetUniformiv` call the platform shim issues inside
`separate_sampler_units`.

## Why both oracles fail and the sibling passes

`separate_sampler_units` runs for **every** program that has a sampler uniform, on every
`GlProgram::from_source*` in a debug build (`validate_linked_program` at
`crates/platform/src/window.rs:3290-3306`, called from `from_source_with_attribs` at line 3390).

- Downsample oracle: both programs declare a sampler (`u_source` on the Rust arm, the
  recombined `SPIRV_Cross_Combinedu_sourceu_source_sampler` on the derived arm) ->
  two failing queries before the first drain.
- Prologue through-the-pass oracle: `Renderer::new` (`prologue/src/render.rs:6209`) compiles the
  PBR program at `prologue/src/render.rs:2236`; its fragment shader declares `sampler2D`s (for
  example `crates/render/src/gpu_deferred.rs:359`). The first `0x501` is queued there, long
  before the parity probe, and the drain at `prologue/src/render.rs:6345` is the first place
  that reads the queue.
- Sibling oracle `hlsl_ground_shadow_arm_matches_the_rust_constant` passes
  (`crates/render/src/gpu_deferred.rs:8737-8738`): its only programs are the two ground-shadow
  pairs, which declare no samplers. That is exactly why it is clean while the other two fail.

## Should the negative control assert an expected error?

**No.** The evidence says the unbound-block draw is error-free on this driver:

- The step-by-step replay drains clean after `glBindBufferBase(GL_UNIFORM_BUFFER, 0, 0)` and after
  the subsequent draw (`[clean] draw derived arm (block unbound)`).
- The sibling oracle already draws the derived ground-shadow program with both blocks unbound
  (`crates/render/src/gpu_deferred.rs:8702-8717`) and its drain passes in
  `docs/reviews/wave-25-gpu-gate.md:68-79`.

The gate record's statement that "the unbound-block draw raises `GL_INVALID_VALUE`"
(`docs/reviews/wave-25-gpu-gate.md:439-441`) is an inference from *where* the drain sits, not a
measurement: the drain is the first error check in the test, and the queue already held the
program-creation error. Asserting an expected error from the negative control would bake in a
false belief and hide future real errors. The negative control's existing teeth
(`moved_mae > 5.0`, `crates/render/src/gpu_deferred.rs:9017`) are the right assertion.

## Proposed fix

All in `crates/platform/src/window.rs` (one file, one caller):

1. Line 2549: `pub type PfnGlGetUniformiv = unsafe extern "system" fn(u32, i32, *mut i32);`
2. Lines 2763-2769: change the wrapper to
   `pub unsafe fn glGetUniformiv(program: u32, location: i32, params: *mut i32)` and call
   `func(program, location, params)`.
3. Line 3238 (the only caller, in `separate_sampler_units`):
   `gl::glGetUniformiv(program, location, &mut previous);`

Regression pin: `test_gl_program_validation_separates_sampler_units_and_reports_conflicts`
(`crates/platform/src/window.rs:4323`) already creates a real GL program with two samplers but
never drains the queue. Adding `assert_eq!(gl::glGetError(), 0)` right after the
`GlProgram::from_source` call (before the deliberate conflict draws) fails on the current code
with `0x501` and passes after the fix. The two ignored GPU oracles then serve as the end-to-end
confirmation.

## Latent hazard beyond the spurious error

Calling a three-argument function through a two-argument pointer type is undefined behaviour. The
driver receives a garbage third argument (the params pointer). Today `location` is small and
`program = location` is usually not a live program, so the driver rejects it with
`GL_INVALID_VALUE` before writing. If a uniform location numerically matched a live program name,
the driver could treat the garbage register as the output pointer and write through it. The fix
above removes that entirely.

## What was ruled out

- `glValidateProgram` itself: clean with a color texture, the source texture, or no texture bound
  on unit 0, for both sampler and non-sampler programs.
- Uniform-block creation, `glUniformBlockBinding`, `glBufferData`, `glBindBufferBase`, and the
  block upload: all clean.
- The draws themselves (Rust arm, derived arm with the block bound, derived arm with the block
  unbound): all clean.
- Texture creation, framebuffer setup and completeness, `glGetActiveUniform`, `glUniform1i` on a
  sampler: all clean.

## Evidence index

- `crates/platform/src/window.rs:2549` - wrong `PfnGlGetUniformiv` arity.
- `crates/platform/src/window.rs:2763-2769` - wrapper that calls it with two arguments.
- `crates/platform/src/window.rs:3238` - the call in `separate_sampler_units`.
- `crates/platform/src/window.rs:3290-3306` - `validate_linked_program` (debug-only).
- `crates/platform/src/window.rs:3390` - it runs for every `from_source*`.
- `crates/platform/src/window.rs:4323` - existing GPU test that can carry the regression drain.
- `crates/render/src/gpu_deferred.rs:359` - `uniform sampler2D u_albedo_map;` in the PBR fragment.
- `crates/render/src/gpu_deferred.rs:8992` / `:9017` / `:9023` - negative control, its MAE assert and
  the drain (working tree; the gate cites `8975`).
- `crates/render/src/gpu_deferred.rs:8702-8717` / `:8737-8738` - the passing sibling's unbound-block
  draws and clean drain.
- `prologue/src/render.rs:2236` - PBR program creation inside `Renderer::new`.
- `prologue/src/render.rs:6345` - the failing drain (working tree; the gate cites `6335`).
- `docs/reviews/wave-25-gpu-gate.md:89-91`, `:193-197`, `:435-447` - the recorded failures and their
  routing.
- Commit `e8dc454` - introduced the validation path and the broken query.
