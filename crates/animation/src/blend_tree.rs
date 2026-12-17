//! Animation blend trees.
//!
//! A blend tree is the data-driven way engines combine clips: locomotion
//! blends direction and speed into a 1D or 2D grid of clips, and the tree is
//! evaluated each frame into a pose. Keeping it as data (rather than code)
//! lets designers tune blends without a rebuild.

use crate::blend::{cross_fade, pose_additive, pose_blend, Pose};

/// A node in a blend tree.
#[derive(Debug, Clone)]
pub enum BlendNode {
    /// Samples the clip with this index at raw playback `time`.
    Clip { clip: usize },
    /// Linear blend of two or more children by an axis parameter.
    Blend1D {
        children: Vec<BlendNode>,
        /// Parameter values matching each child, ascending.
        positions: Vec<f32>,
        t: f32,
    },
    /// Bilinear blend of four children by two parameters.
    ///
    /// Children are row-major: `[0]=(x0,y0)`, `[1]=(x1,y0)`,
    /// `[2]=(x0,y1)`, `[3]=(x1,y1)`.
    Blend2D {
        children: Vec<BlendNode>,
        x_range: (f32, f32),
        y_range: (f32, f32),
        x: f32,
        y: f32,
    },
    /// Additive layer over a base.
    Additive {
        base: Box<BlendNode>,
        layer: Box<BlendNode>,
        weight: f32,
    },
    /// Cross-fade between two children using smoothstep.
    CrossFade {
        a: Box<BlendNode>,
        b: Box<BlendNode>,
        t: f32,
    },
}

/// Evaluates a blend tree into a pose.
///
/// `sample_fn(clip, time) -> Pose` is supplied by the host so the tree stays
/// independent of clip storage; typically it delegates to an
/// `AnimationClip::sample`.
pub fn evaluate(
    node: &BlendNode,
    bone_count: usize,
    time: f32,
    sample_fn: &mut impl FnMut(usize, f32) -> Pose,
) -> Pose {
    match node {
        BlendNode::Clip { clip } => sample_fn(*clip, time),

        BlendNode::Blend1D { children, positions, t } => {
            blend_1d(children, positions, *t, bone_count, time, sample_fn)
        }

        BlendNode::Blend2D {
            children,
            x_range,
            y_range,
            x,
            y,
        } => {
            // A 2D grid needs exactly four corners.
            if children.len() != 4 {
                return Pose::identity(bone_count);
            }
            let mut boxed: [Box<BlendNode>; 4] = [
                Box::new(BlendNode::Clip { clip: 0 }),
                Box::new(BlendNode::Clip { clip: 0 }),
                Box::new(BlendNode::Clip { clip: 0 }),
                Box::new(BlendNode::Clip { clip: 0 }),
            ];
            for (slot, child) in boxed.iter_mut().zip(children.iter()) {
                **slot = child.clone();
            }
            blend_2d(
                &Blend2DInput {
                    children: boxed,
                    x_range: *x_range,
                    y_range: *y_range,
                    x: *x,
                    y: *y,
                },
                bone_count,
                time,
                sample_fn,
            )
        }

        BlendNode::Additive { base, layer, weight } => {
            let base_pose = evaluate(base, bone_count, time, sample_fn);
            let layer_pose = evaluate(layer, bone_count, time, sample_fn);
            pose_additive(&base_pose, &layer_pose, *weight)
        }

        BlendNode::CrossFade { a, b, t } => {
            let pa = evaluate(a, bone_count, time, sample_fn);
            let pb = evaluate(b, bone_count, time, sample_fn);
            cross_fade(&pa, &pb, *t)
        }
    }
}

fn blend_1d(
    children: &[BlendNode],
    positions: &[f32],
    t: f32,
    bone_count: usize,
    time: f32,
    sample_fn: &mut impl FnMut(usize, f32) -> Pose,
) -> Pose {
    if children.is_empty() {
        return Pose::identity(bone_count);
    }
    if positions.len() != children.len() {
        return evaluate(&children[0], bone_count, time, sample_fn);
    }
    if children.len() == 1 {
        return evaluate(&children[0], bone_count, time, sample_fn);
    }

    // Find the segment containing `t`, clamping at both ends.
    let mut i = 0;
    while i + 1 < positions.len() && t > positions[i + 1] {
        i += 1;
    }
    if i + 1 >= children.len() {
        return evaluate(&children[children.len() - 1], bone_count, time, sample_fn);
    }

    let span = positions[i + 1] - positions[i];
    // A non-finite `t` would otherwise reach `pose_blend` as a NaN weight and
    // poison every bone of the result; sample the segment's first child.
    let alpha = if span.abs() > 1e-6 && t.is_finite() {
        ((t - positions[i]) / span).clamp(0.0, 1.0)
    } else {
        0.0
    };

    let pa = evaluate(&children[i], bone_count, time, sample_fn);
    let pb = evaluate(&children[i + 1], bone_count, time, sample_fn);
    pose_blend(&pa, &pb, alpha)
}

/// Everything a 2D blend needs: the four child poses plus the two parameter
/// axes. Bundled so the blend step stays under the argument-count lint.
struct Blend2DInput {
    children: [Box<BlendNode>; 4],
    x_range: (f32, f32),
    y_range: (f32, f32),
    x: f32,
    y: f32,
}

fn blend_2d(
    input: &Blend2DInput,
    bone_count: usize,
    time: f32,
    sample_fn: &mut impl FnMut(usize, f32) -> Pose,
) -> Pose {
    let tx = parameter(input.x, input.x_range);
    let ty = parameter(input.y, input.y_range);

    let bottom = {
        let p0 = evaluate(&input.children[0], bone_count, time, sample_fn);
        let p1 = evaluate(&input.children[1], bone_count, time, sample_fn);
        pose_blend(&p0, &p1, tx)
    };
    let top = {
        let p2 = evaluate(&input.children[2], bone_count, time, sample_fn);
        let p3 = evaluate(&input.children[3], bone_count, time, sample_fn);
        pose_blend(&p2, &p3, tx)
    };

    pose_blend(&bottom, &top, ty)
}

/// Normalises `value` into `[0, 1]` across `range`, clamped at both ends.
///
/// A non-finite parameter or range has no position on the axis and maps to
/// `0`, the low end, rather than propagating a NaN weight into the blend.
fn parameter(value: f32, range: (f32, f32)) -> f32 {
    let span = range.1 - range.0;
    if span.abs() > 1e-6 && value.is_finite() && span.is_finite() {
        ((value - range.0) / span).clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// A 1D blend axis, for authoring readable tree definitions.
#[derive(Debug, Clone)]
pub struct Blend1D {
    pub clips: Vec<usize>,
    /// Parameter value per clip, ascending.
    pub positions: Vec<f32>,
}

impl Blend1D {
    pub fn new(clips: Vec<usize>, positions: Vec<f32>) -> Self {
        Self { clips, positions }
    }

    /// Builds the corresponding tree node.
    pub fn to_node(&self) -> BlendNode {
        BlendNode::Blend1D {
            children: self.clips.iter().map(|c| BlendNode::Clip { clip: *c }).collect(),
            positions: self.positions.clone(),
            t: 0.0,
        }
    }
}

/// A 2D blend grid, for direction × speed locomotions.
#[derive(Debug, Clone)]
pub struct Blend2D {
    /// Row-major 2×2 grid of clip indices.
    pub clips: [usize; 4],
    pub x_range: (f32, f32),
    pub y_range: (f32, f32),
}

impl Blend2D {
    pub fn new(clips: [usize; 4], x_range: (f32, f32), y_range: (f32, f32)) -> Self {
        Self { clips, x_range, y_range }
    }

    pub fn to_node(&self) -> BlendNode {
        BlendNode::Blend2D {
            children: self.clips.iter().map(|c| BlendNode::Clip { clip: *c }).collect(),
            x_range: self.x_range,
            y_range: self.y_range,
            x: 0.0,
            y: 0.0,
        }
    }
}

/// A complete animation graph.
#[derive(Debug, Clone)]
pub struct BlendTree {
    pub root: BlendNode,
}

impl BlendTree {
    pub fn new(root: BlendNode) -> Self {
        Self { root }
    }

    pub fn evaluate(
        &self,
        bone_count: usize,
        time: f32,
        sample_fn: &mut impl FnMut(usize, f32) -> Pose,
    ) -> Pose {
        evaluate(&self.root, bone_count, time, sample_fn)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ow_math::{Quat, Transform, Vec3};

    /// Clip `n` poses bone 0 at `10n` on the x axis, so a blend result names
    /// its inputs directly.
    fn pose_at(clip: usize) -> Pose {
        let mut pose = Pose::identity(1);
        pose.locals[0].position = Vec3::new(clip as f32 * 10.0, 0.0, 0.0);
        pose
    }

    fn evaluate_x(node: BlendNode) -> f32 {
        let mut sampler = |clip: usize, _time: f32| pose_at(clip);
        BlendTree::new(node)
            .evaluate(1, 0.0, &mut sampler)
            .locals[0]
            .position
            .x
    }

    fn clips(indices: &[usize]) -> Vec<BlendNode> {
        indices.iter().map(|&clip| BlendNode::Clip { clip }).collect()
    }

    #[test]
    fn blend_1d_interpolates_the_segment_containing_the_parameter() {
        let node = BlendNode::Blend1D {
            children: clips(&[0, 1]),
            positions: vec![0.0, 1.0],
            t: 0.25,
        };

        assert!((evaluate_x(node) - 2.5).abs() < 1e-5);
    }

    #[test]
    fn blend_1d_clamps_past_the_last_position() {
        let node = BlendNode::Blend1D {
            children: clips(&[0, 1]),
            positions: vec![0.0, 1.0],
            t: 4.0,
        };

        assert!((evaluate_x(node) - 10.0).abs() < 1e-5);
    }

    #[test]
    fn blend_1d_falls_back_to_the_first_child_when_positions_do_not_match() {
        let node = BlendNode::Blend1D {
            children: clips(&[0, 1]),
            positions: vec![0.0],
            t: 0.5,
        };

        assert_eq!(evaluate_x(node), 0.0, "no axis means no interpolation");
    }

    #[test]
    fn an_empty_blend_is_the_identity_pose() {
        let node = BlendNode::Blend1D {
            children: Vec::new(),
            positions: Vec::new(),
            t: 0.5,
        };

        assert_eq!(evaluate_x(node), 0.0);
    }

    #[test]
    fn blend_2d_is_bilinear_across_the_four_corners() {
        let node = BlendNode::Blend2D {
            children: clips(&[0, 1, 2, 3]),
            x_range: (0.0, 1.0),
            y_range: (0.0, 1.0),
            x: 0.5,
            y: 0.5,
        };

        // bottom = (0 + 10) / 2, top = (20 + 30) / 2, result = (5 + 25) / 2.
        assert!((evaluate_x(node) - 15.0).abs() < 1e-5);
    }

    #[test]
    fn blend_2d_needs_exactly_four_children() {
        let node = BlendNode::Blend2D {
            children: clips(&[0, 1]),
            x_range: (0.0, 1.0),
            y_range: (0.0, 1.0),
            x: 0.5,
            y: 0.5,
        };

        assert_eq!(evaluate_x(node), 0.0, "an incomplete grid has no pose");
    }

    /// A NaN axis parameter is asset state that must not reach the blend
    /// weights: every bone of the result would otherwise be NaN.
    #[test]
    fn non_finite_parameters_do_not_poison_the_blend() {
        let linear = BlendNode::Blend1D {
            children: clips(&[0, 1]),
            positions: vec![0.0, 1.0],
            t: f32::NAN,
        };
        let grid = BlendNode::Blend2D {
            children: clips(&[0, 1, 2, 3]),
            x_range: (0.0, 1.0),
            y_range: (0.0, 1.0),
            x: f32::NAN,
            y: f32::INFINITY,
        };

        assert_eq!(evaluate_x(linear), 0.0);
        assert_eq!(evaluate_x(grid), 0.0);
    }

    #[test]
    fn cross_fade_and_additive_nodes_walk_their_children() {
        let fade = BlendNode::CrossFade {
            a: Box::new(BlendNode::Clip { clip: 0 }),
            b: Box::new(BlendNode::Clip { clip: 1 }),
            t: 0.5,
        };
        let additive = BlendNode::Additive {
            base: Box::new(BlendNode::Clip { clip: 0 }),
            layer: Box::new(BlendNode::Clip { clip: 1 }),
            weight: 1.0,
        };

        assert!((evaluate_x(fade) - 5.0).abs() < 1e-5);
        assert!((evaluate_x(additive) - 10.0).abs() < 1e-5);
    }

    // -- Hostile-input sweep ------------------------------------------------
    //
    // A blend tree is asset data: child counts, axis positions, ranges and
    // weights can all disagree with each other. The sweep builds deterministic
    // random trees from the public constructors and evaluates them with a
    // hostile parameter set, asserting totality (no panic), a pose sized to
    // the rig and finite locals.

    struct Rng(u64);

    impl Rng {
        fn new(seed: u64) -> Self {
            Self(seed.max(1))
        }

        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }

        fn pick<T: Copy>(&mut self, values: &[T]) -> T {
            values[(self.next() as usize) % values.len()]
        }

        fn below(&mut self, bound: usize) -> usize {
            if bound == 0 {
                0
            } else {
                (self.next() as usize) % bound
            }
        }
    }

    /// Parameters an asset can carry: ordinary values, empty ranges,
    /// inverted/degenerate ranges, NaN and infinities.
    const HOSTILE_FLOATS: [f32; 12] = [
        0.0,
        -0.0,
        0.5,
        1.0,
        -1.0,
        1.0e30,
        f32::MAX,
        f32::MIN,
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        1.0e-30,
    ];

    /// Weights that stay inside the documented blend contract: interpolation
    /// plus one step of extrapolation.
    const WEIGHTS: [f32; 6] = [0.0, 0.5, 1.0, -1.0, 2.0, -2.0];

    fn random_node(rng: &mut Rng, depth: usize, clip_bound: usize, weights: &[f32]) -> BlendNode {
        let choice = rng.below(if depth == 0 { 1 } else { 5 });
        match choice {
            0 => BlendNode::Clip {
                clip: rng.below(clip_bound),
            },
            1 => {
                let children = rng.below(4);
                BlendNode::Blend1D {
                    children: (0..children)
                        .map(|_| random_node(rng, depth - 1, clip_bound, weights))
                        .collect(),
                    positions: (0..rng.below(5)).map(|_| rng.pick(&HOSTILE_FLOATS)).collect(),
                    t: rng.pick(&HOSTILE_FLOATS),
                }
            }
            2 => BlendNode::Blend2D {
                children: (0..rng.below(6))
                    .map(|_| random_node(rng, depth - 1, clip_bound, weights))
                    .collect(),
                x_range: (rng.pick(&HOSTILE_FLOATS), rng.pick(&HOSTILE_FLOATS)),
                y_range: (rng.pick(&HOSTILE_FLOATS), rng.pick(&HOSTILE_FLOATS)),
                x: rng.pick(&HOSTILE_FLOATS),
                y: rng.pick(&HOSTILE_FLOATS),
            },
            3 => BlendNode::Additive {
                base: Box::new(random_node(rng, depth - 1, clip_bound, weights)),
                layer: Box::new(random_node(rng, depth - 1, clip_bound, weights)),
                weight: rng.pick(weights),
            },
            _ => BlendNode::CrossFade {
                a: Box::new(random_node(rng, depth - 1, clip_bound, weights)),
                b: Box::new(random_node(rng, depth - 1, clip_bound, weights)),
                t: rng.pick(&HOSTILE_FLOATS),
            },
        }
    }

    fn assert_pose_sane(pose: &Pose, bone_count: usize, context: &str) {
        assert_eq!(pose.locals.len(), bone_count, "{context}: pose size");
        for (bone, local) in pose.locals.iter().enumerate() {
            for (axis, value) in [
                ("position", local.position),
                ("scale", local.scale),
            ] {
                assert!(
                    value.x.is_finite() && value.y.is_finite() && value.z.is_finite(),
                    "{context}: bone {bone} {axis} {value:?}"
                );
            }
            let rotation = local.rotation;
            assert!(
                rotation.x.is_finite()
                    && rotation.y.is_finite()
                    && rotation.z.is_finite()
                    && rotation.w.is_finite(),
                "{context}: bone {bone} rotation {rotation:?}"
            );
        }
    }

    fn evaluate_random_tree(seed: u64, weights: &[f32]) -> Vec<(Pose, usize, String)> {
        let mut rng = Rng::new(seed);
        // A small bank plus out-of-range indices: the sampler rejects clips it
        // does not own, exactly like a host with a truncated clip table.
        let bank = [
            Transform::new(Vec3::new(1.0, 0.0, 0.0), Quat::IDENTITY, Vec3::ONE),
            Transform::new(Vec3::ZERO, Quat::from_axis_angle(Vec3::UP, 0.7), Vec3::splat(2.0)),
            Transform::new(Vec3::new(-3.0, 2.0, 0.5), Quat::IDENTITY, Vec3::splat(0.5)),
        ];
        let mut results = Vec::new();
        for case in 0..256 {
            let bone_count = rng.below(7);
            let tree = random_node(&mut rng, 4, bank.len() + 3, weights);
            let mut sampler = |clip: usize, _time: f32| {
                let mut pose = Pose::identity(bone_count);
                if let Some(local) = bank.get(clip) {
                    pose.locals.fill(*local);
                }
                pose
            };
            let pose = evaluate(&tree, bone_count, rng.pick(&HOSTILE_FLOATS), &mut sampler);
            results.push((pose, bone_count, format!("case {case}: {tree:?}")));
        }
        results
    }

    /// Hostile trees (mismatched child/axis counts, NaN parameters, empty
    /// nodes) must be total and always return a pose sized to the rig.
    #[test]
    fn hostile_tree_sweep_never_panics_and_returns_rig_sized_poses() {
        for (pose, bone_count, context) in evaluate_random_tree(0x0B1E_77EE, &WEIGHTS) {
            assert_eq!(pose.locals.len(), bone_count, "{context}: pose size");
        }
    }

    /// With weights inside the documented blend contract (interpolation plus
    /// one step of extrapolation) every output component stays finite even
    /// when the axis parameters are hostile.
    #[test]
    fn tree_sweep_with_finite_weights_stays_finite() {
        for (pose, bone_count, context) in evaluate_random_tree(0x0B1E_77EE, &WEIGHTS) {
            assert_pose_sane(&pose, bone_count, &context);
        }
    }

    /// An additive node with moderate weights extrapolates but stays
    /// representable; a transform must not overflow or collapse to NaN.
    #[test]
    fn additive_extrapolation_stays_finite_for_moderate_weights() {
        for weight in [-2.0, -1.0, 0.0, 0.5, 1.0, 2.0] {
            let node = BlendNode::Additive {
                base: Box::new(BlendNode::Clip { clip: 0 }),
                layer: Box::new(BlendNode::Clip { clip: 1 }),
                weight,
            };
            let mut sampler = |clip: usize, _time: f32| {
                let mut pose = Pose::identity(1);
                pose.locals[0].scale = if clip == 0 { Vec3::splat(0.5) } else { Vec3::splat(3.0) };
                pose
            };
            let pose = BlendTree::new(node).evaluate(1, 0.0, &mut sampler);
            assert_pose_sane(&pose, 1, &format!("weight {weight}"));
        }
    }

    /// A 1D axis whose positions are unsorted, duplicated, non-finite or not
    /// aligned with its children must still pick a real child and stay inside
    /// the children's value range.
    #[test]
    fn blend_1d_survives_hostile_axes() {
        let mut rng = Rng::new(0x00A1_11CE);
        for case in 0..256 {
            let children = rng.below(5);
            let positions = rng.below(6);
            let node = BlendNode::Blend1D {
                children: clips(&(0..children).collect::<Vec<_>>()),
                positions: (0..positions).map(|_| rng.pick(&HOSTILE_FLOATS)).collect(),
                t: rng.pick(&HOSTILE_FLOATS),
            };
            let mut sampler = |clip: usize, _time: f32| pose_at(clip);
            let pose = BlendTree::new(node).evaluate(1, 0.0, &mut sampler);
            assert_eq!(pose.locals.len(), 1, "case {case}");
            let x = pose.locals[0].position.x;
            assert!(x.is_finite(), "case {case}: {x}");
            let max = (children.saturating_sub(1)) as f32 * 10.0;
            assert!(
                (-1.0e-5..=max + 1.0e-5).contains(&x),
                "case {case}: {x} outside 0..={max}"
            );
        }
    }
}
