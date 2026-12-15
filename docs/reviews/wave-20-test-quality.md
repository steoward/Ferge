# Wave 20 - assertions in `ow-render` that cannot fail

Base commit: `7311130` (end of wave 19). This review is one item of wave 20: find
and either repair or delete assertions in the `ow-render` test suites that cannot
fail, and prove that the ones that stay can.

The trigger was not a bug. Wave 19 shipped a defect class rather than a defect:
`ground_shadow_source_table_agrees_with_the_accessors` compared a table row that
*is* a constant to the accessor returning that same constant, and
`pbr_pipeline.rs:472` asserted an emptiness that its own input made impossible.
Both sat in a green suite for a whole wave. An assertion that cannot fail is
worse than a missing one, because the coverage report counts it.

## Scope and sampling rule

`crates/render/src/**` only: 313 lib tests, 1356 assertions, plus the one
integration test in `crates/render/tests/`. Not touched: `prologue/**` (two lanes
in there), `crates/shader/**`, `docs/ROADMAP.md`.

Mutation testing all 313 tests is not affordable, so the sample was chosen by rule,
before looking at any result:

- **Stratum 1 (exhaustive).** Every assertion in the crate, scanned mechanically
  for the five shapes listed below. 1356 of 1356 seen.
- **Stratum 2 (by module weight).** The seven modules that hold 77% of the
  assertions (1,043 of 1,356): `deferred` (270), `gpu_deferred` (259), `shader` (144), `particles`
  (109), `rasterizer` (93), `shadow_map` (90), `gpu_mesh` (78).
- **Stratum 3 (by name).** Every test whose name promises a behaviour
  (`cap`, `clamp`, `reject`, `evict`, `sensitive`, `only`, `never`, ...), because a
  name that over-promises is how the wave-19 defect read from the outside.
- **Stratum 4 (small modules, one mutation each).** `camera`, `material`, `light`,
  `pass`, `texture_streamer`, `renderer`.
- **Not examined.** `mesh` (57 assertions), `renderer`'s two integration-shaped
  tests, the four `#[ignore]` GPU tests, and all remaining mutations inside the
  Stratum-2 modules beyond the ones listed below. No claim of completeness: this
  is a sample of 24 production mutations plus one exhaustive syntactic scan.

## Mechanical scan

Three throwaway scanners in `target/` (not committed), so the look was not
taste-based:

| scan | what it looked for | assertions | hits |
| --- | --- | --- | --- |
| `audit-assertions.py` | identical sides; same call on both sides; const/literal vs const/literal | 955 parsed statements | 3 |
| `audit-vacuity.py` | `is_empty()`, `is_clean()`, `len() == 0`, `is_none()` in assertions | 34 suspects | reviewed by hand |
| `audit-names.py` | behaviour words in the test name with no behaviour assertion | 317 tests | 5 |

The three syntactic hits were `particles.rs:1188-1189`
(`build_vertices() == build_vertices()` twice, a determinism pair) and
`shadow_map.rs:1120` (`MAX_CASCADES == 8`, a constant-value pin). Both are
falsifiable; see "cleared" below. The two scanners found **one** tautology that
they could not see syntactically, because it is vacuous through its input rather
than its shape - the one already known at `pbr_pipeline.rs:472`.

The five name-over-promising tests are all GLSL-in-a-string pins
(`point_light_loop_is_capped_to_the_uniform_array`,
`shadow_sampling_rejects_degenerate_projection`,
`bone_indices_are_clamped_to_the_bone_array`, `non_negative_caps_infinities`,
`geometry_bone_indices_are_clamped_before_the_int_conversion`). They cannot
execute GLSL, so they assert a substring of the shader source. That is weak but
falsifiable: editing the guard away fails them. They are not in the "cannot fail"
class and were left alone.

## Finding 1 - `pbr_pipeline.rs:472`, a one-sided audit against an empty set

Original:

```rust
fn program_report() -> ProgramReport {
    validate_program(&[vertex, fragment], &[]).expect("the modern PBR program must validate")
}
...
assert!(report.audit.set_not_declared.is_empty());
```

`audit_uniforms(declared, set)` computes `set_not_declared = set - declared`. The
set passed was `&[]`, so `set_not_declared` is empty for *any* shader, including
one that declares nothing at all. The assertion had no content and its companion
direction (`declared_not_set`, the whole shader, since nothing is uploaded) was
never checked.

Repaired, not deleted: the direction was worth having, it just needed a real
input. The modern PBR program has no uploader in this crate yet, so the test now
carries the contract such an uploader must meet - the 36 uniform base names either
stage declares, as literals - and checks both directions plus the length:

```rust
const PBR_UNIFORM_CONTRACT: &[&str] = &[ "u_albedo_map", ..., "u_view" ];
assert_eq!(PBR_UNIFORM_CONTRACT.len(), 36, "the PBR uniform contract");
assert_eq!(report.audit.declared_not_set, Vec::<String>::new(), ...);
assert_eq!(report.audit.set_not_declared, Vec::<String>::new(), ...);
```

Failing-first, three mutations, all `exit 101`:

```
# rename a uniform in the shader (uniform float u_metallic; -> u_metalness)
assertion `left == right` failed: every uniform the shader declares must appear in PBR_UNIFORM_CONTRACT
  left: ["u_metalness"]   right: []

# drop a name from the contract
assertion `left == right` failed: the PBR uniform contract
  left: 35   right: 36

# the wave-19 shape returns: pass &[] at the call site
assertion `left == right` failed: every uniform the shader declares must appear in PBR_UNIFORM_CONTRACT
  left: ["u_albedo_map", "u_ambient_ground", ...]   right: []
```

The third mutation is the point: the vacuity itself is now a test failure.

## Findings 2-4 - three assertions that were merely absent

Each of these was found by mutating production code and watching the suite stay
green. None was in the strict "cannot fail" class; all three were places where a
real behaviour had no pin, so the fix is a new case, not a rewritten assertion.

### 2. `gpu_mesh::sanitized_indices` - the boundary index

`(*index as usize) < vertex_count` mutated to `<=` survived the whole suite: every
existing case used `u32::MAX` or a zero vertex count, never the one value that
distinguishes `<` from `<=`. Added to
`hostile_index_lists_upload_only_addressable_triangles`:

```rust
let count = vertices.len() as u32;
assert!(sanitized_indices(&[0, 1, count], vertices.len()).is_empty());
assert!(!sanitized_indices(&[0, 1, count - 1], vertices.len()).is_empty());
```

Mutation re-run: `CAUGHT exit=101`.

### 3. `TextureStreamer` - which texture sheds first under pressure

The shed list is sorted farthest-first before demotion, and the loop stops as soon
as the footprint is back under the 90% threshold, so the ordering decides *which*
texture pays. Flipping the comparator to nearest-first
(`b.0.partial_cmp(&a.0)` -> `a.0.partial_cmp(&b.0)`) left 313 tests green: the one
ordering test in the module, `test_eviction_orders_by_squared_distance_once_per_update`,
covers `evict_lru`, a different path. Added
`pressure_shedding_demotes_the_farthest_texture_first`: three identical 1024x1024
BC1 textures at 1e5/1e6/1e7 units, five resident mips each, budget set to exactly
what they occupy, then one `update`; the farthest must lose mips and the nearest
must keep all five, and the resident-byte cache must stay consistent.

Mutation re-run: `CAUGHT exit=101`.

### 4. `camera` - a zero near plane with a positive far plane

`sanitized_depth_range` floors `near` at `MIN_NEAR` (1e-4). Dropping the floor left
the suite green, because `(near, far) = (0, 0)` is covered by the finiteness
fallback at `update_projection_matrix` (a NaN matrix is replaced by
`conservative_projection`) - so the degenerate lens list never exercised the case
where the matrix stays *finite* and becomes singular: `near = 0` with `far = 200`
gives two identical rows and `inverse()` returns `None`. Added that lens to
`test_degenerate_lens_parameters_keep_projection_finite_and_invertible`:

```rust
// Zero near with a positive far: without the MIN_NEAR floor the projection
// collapses to two identical rows and is singular, while still finite, so only
// the invertibility assertion sees it.
(60f32.to_radians(), 0.0, 200.0),
```

Mutation re-run: `CAUGHT exit=101`, with

```
projection must stay invertible for lens 1.0471976 0 200
```

## Mutations that were caught - the assertions that are doing work

One plausible bug per site; "caught" means at least one test failed. All restored.

| site | mutation | result |
| --- | --- | --- |
| `shadow_map::select_cascade` | `>=` -> `>` on the split boundary | 2 failed |
| `shadow_map::compute_cascade_splits` | uniform/log blend swapped | 4 failed |
| `particles::update` | drag term ignored (`drag = 1.0`) | 1 failed |
| `particles` unit clamp | upper bound 1.0 -> 0.5 | 1 failed |
| `particles::build_vertices` | alternating reversed order (hidden call state) | 1 failed |
| `gpu_deferred` TAA | `TAA_HISTORY_WEIGHT` 0.9 -> 0.5 | 2 failed |
| `gpu_deferred::halton` | `fraction` seed 1.0 -> base | 2 failed |
| `gpu_deferred::halton` | `index % base` -> `index % 2` | 2 failed |
| `material` unit clamp | finiteness guard dropped | 1 failed |
| `camera` (before the new lens) | near floor dropped | **0 - gap 4** |
| `deferred::clamp01` | unclamped | 1 failed |
| `deferred` bloom composite | weight 0.6 -> 0.5 | 3 failed |
| `deferred` bloom composite | quarter-mip weight 0.0 | 3 failed |
| `rasterizer::is_top_left_edge` | `dy < 0.0` -> `dy <= 0.0` | 1 failed |
| `texture_streamer` shed order | farthest-first -> nearest-first | **0 - gap 3** |
| `gpu_mesh::sanitized_indices` | `<` -> `<=` | **0 - gap 2** |
| `shader::parse_gl_version` | major/minor swapped | 1 failed |
| `shader::uniform_location_names` | block prefix dropped | 1 failed |
| `shader::block_members` | members split on whitespace | 1 failed |
| `pass::set_cascade_count` | `.max(1)` floor dropped | 1 failed |
| `light::with_range` | `non_negative` dropped | 1 failed |
| `light::with_cone_angles` | outer angle halved | 4 failed |

Three gaps, three new pins, each re-verified by the same mutation. 19 of 22
mutations were caught by the suite as it stood, which is the honest headline: this
crate's tests are mostly load-bearing, and the wave-19 defect was an outlier in a
suite that is otherwise hard to fool.

## Examined and cleared

Each of these was suspected by the mechanical scans or by inspection and survived
scrutiny. The reason is the interesting part.

- `shadow_map::compute_cascade_splits`, `.min(far)` removed: **equivalent mutant**.
  For `t < 1` the blend of the uniform and logarithmic splits is bounded by `far`
  by construction, so the clamp is defence in depth against f32 rounding, not a
  behaviour a bug could flip.
- `capped_cascade_count`, `>` -> `>=`: **equivalent for the return value**. At
  exactly `MAX_CASCADES` both branches return `MAX_CASCADES`; the mutation only
  silences the `eprintln!`. The warning itself is not pinned anywhere - a deliberate
  diagnostic, not behaviour, and asserting on stderr would be worse than not.
- `particles.rs:1188-1189`, `build_vertices() == build_vertices()`: kept. It is a
  determinism guard, and it *does* fail - I gave `build_vertices` a static call
  counter that reversed the output on odd calls and the pair failed (`exit 101`).
  It cannot fail for a pure function, which is exactly what it is there to keep.
- `shadow_map.rs:1120`, `assert_eq!(MAX_CASCADES, 8)`: kept. Constant-value pin;
  it fails if the constant changes, which is the change it exists to announce.
- `gpu_deferred.rs:5367`, `audit.set_not_declared.is_empty()`: kept. Unlike the
  pbr case, the set passed is seven literal cascade names, so a rename on either
  side fails it.
- `gpu_deferred.rs:5714`, `audit.is_clean()`: kept. The declared set is read from
  the real shader and the set side is a table plus a literal list; both directions
  can differ.
- `shader.rs:2891`, `report.audit.is_clean()`: kept. The names come from parsing
  the production `impl LightingUniforms` setters and are compared against two
  literal tables before the audit runs.
- `shadow_map/deferred/pass`, `cascades().is_empty()` and `select_cascade(&[], ..)`
  : kept. Both are negative assertions on constructors that could plausibly add a
  cascade; `select_cascade(&[], ..)` is additionally covered by the boundary test.

## Method note - a green mutant is only green if it compiled

The first driver restored each mutated file with `File.Copy`, which preserves the
backup's timestamp. Cargo fingerprints on mtime, so a restore that is *older* than
the mutant build leaves the mutant's object code in the test binary: the next run
reports failures for code that is no longer on disk. I hit this once (a restored
`particles.rs` kept failing `pool_and_vertex_buffers_stay_bounded_and_deterministic`)
and chased it into the test before checking `git status`, which showed the file
clean. The driver now resets the mtime on restore, and the two "equivalent mutant"
verdicts (M3, M4) plus one caught case (M1) were re-run from that fixed path. Any
future mutation campaign in this repo needs that reset, or its greens are worthless.

One planned mutation was dropped: the FXAA occlusion factor at `deferred.rs:3258`
(`1.0 - 0.12 * occlusion`). The anchor did not match on the first attempt and it
was not retried, so that line carries no evidence either way.

## Gates

```
cargo test   -p ow-render -j 2                               exit 0   314 lib passed (313 + 1 new), 0 failed, 4 pre-existing ignored; 1 integration passed
cargo clippy -p ow-render --all-targets -j 2 -- -D warnings   exit 0
```

The four pre-existing `#[ignore]`s are untouched, no `#[allow]` was added, no
assertion was loosened, and no mock was introduced. The three new tests are
`pressure_shedding_demotes_the_farthest_texture_first` (new) plus two new cases
inside existing tests.
