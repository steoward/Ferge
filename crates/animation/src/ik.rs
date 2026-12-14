//! Inverse kinematics.
//!
//! Two-bone IK (a.k.a. analytic CCD for a single chain) is closed form: given
//! the two bone lengths and the target distance, the interior angle follows
//! from the law of cosines. This is exact and O(1), unlike iterative CCD, and
//! is what engines use for legs, arms and look-at targets.
//!
//! The aim constraint is the simpler problem of orienting a single bone so its
//! forward axis points at a target.

use ow_math::{Quat, Vec3};

/// Environment a two-bone chain is solved in.
#[derive(Debug, Clone, Copy)]
pub struct TwoBoneChain {
    /// Root joint position in model space.
    pub root: Vec3,
    /// Length of the upper bone (root -> middle).
    pub upper_length: f32,
    /// Length of the lower bone (middle -> end).
    pub lower_length: f32,
    /// Axis the chain's rest pose points along, in model space.
    pub rest_axis: Vec3,
    /// Pole vector the bend plane should align with. Defaults to `+Y`.
    pub pole: Vec3,
}

/// The solved configuration of a two-bone chain.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TwoBoneSolution {
    /// New middle joint position.
    pub middle: Vec3,
    /// New end-effector position (clamped to the reachable annulus).
    pub end: Vec3,
    /// Whether the target was reachable; `false` means the chain was fully
    /// extended and `end` is the closest reachable point.
    pub reachable: bool,
}

/// Normalizes a vector, falling back to a perpendicular basis vector when the
/// input is degenerate so callers never have to handle a zero direction.
///
/// Degenerate means zero-length *and* non-finite: a NaN vector normalizes to
/// NaN, whose `length_squared` compares false against every threshold, so a
/// naive `length < eps` test would hand the NaN straight back to the caller.
fn safe_normalize(v: Vec3, fallback: Vec3) -> Vec3 {
    let n = v.normalize();
    if is_finite(n) && n.length_squared() >= 1e-8 {
        return n;
    }
    if is_finite(fallback) && fallback.length_squared() >= 1e-8 {
        return fallback;
    }
    Vec3::FORWARD
}

fn is_finite(v: Vec3) -> bool {
    v.x.is_finite() && v.y.is_finite() && v.z.is_finite()
}

/// Bone lengths are rig data: a non-finite or negative length is nonsense and
/// collapses to a zero-length bone rather than poisoning the trig.
fn sanitize_length(length: f32) -> f32 {
    if length.is_finite() {
        length.max(0.0)
    } else {
        0.0
    }
}

/// A non-finite position has no direction to solve along, so it collapses to
/// `fallback` (the root or the origin).
fn sanitize_point(p: Vec3, fallback: Vec3) -> Vec3 {
    if is_finite(p) {
        p
    } else {
        fallback
    }
}

/// Returns a finite, unit-length rotation, falling back to identity so a
/// numerically poisoned quaternion can never leak into a pose.
fn sanitize_rotation(q: Quat) -> Quat {
    if q.x.is_finite() && q.y.is_finite() && q.z.is_finite() && q.w.is_finite() {
        q.normalize()
    } else {
        Quat::IDENTITY
    }
}

/// Shortest-arc rotation taking `from` to `to`.
///
/// The dot product is clamped before `acos`: rounding can push a normalized
/// dot slightly outside `[-1, 1]`, and `acos` outside its domain is NaN.
/// Returns `None` when the vectors already point the same way.
fn rotation_between(from: Vec3, to: Vec3) -> Option<Quat> {
    let dot = from.dot(&to).clamp(-1.0, 1.0);
    let axis = from.cross(to);
    let sin = axis.length();

    if sin < 1e-9 {
        if dot >= 0.0 {
            return None;
        }
        // Exactly opposite: any 180° turn works, so pick a stable
        // perpendicular axis instead of dividing by a vanishing sine.
        let reference = if from.x.abs() < 0.9 {
            Vec3::RIGHT
        } else {
            Vec3::UP
        };
        let axis = safe_normalize(from.cross(reference), Vec3::UP);
        return Some(sanitize_rotation(Quat::from_axis_angle(
            axis,
            std::f32::consts::PI,
        )));
    }

    Some(sanitize_rotation(Quat::from_axis_angle(
        axis / sin,
        dot.acos(),
    )))
}

/// Replaces non-finite joints with a finite reconstruction so the solver can
/// never hand NaN back to callers, even on pathological input.
fn sanitize_joints(positions: &mut [Vec3], lengths: &[f32]) {
    for i in 0..positions.len() {
        if is_finite(positions[i]) {
            continue;
        }
        positions[i] = if i == 0 {
            Vec3::ZERO
        } else {
            let length = lengths
                .get(i - 1)
                .copied()
                .filter(|l| l.is_finite())
                .unwrap_or(0.0);
            positions[i - 1] + Vec3::UP * length
        };
    }
}

/// Solves a two-bone chain so its end-effector reaches `target`.
///
/// The interior angle at the middle joint comes from the law of cosines, so
/// the result is exact rather than iterated to convergence.
///
/// The solution is always finite: a non-finite or negative bone length is
/// treated as a zero-length bone, a non-finite root as the origin, and a
/// non-finite target as the root (so the chain folds onto its own root). A
/// zero-length upper bone puts the middle joint on the root, because the law
/// of cosines has no direction to recover when its denominator vanishes.
pub fn solve_two_bone_ik(chain: &TwoBoneChain, target: Vec3) -> TwoBoneSolution {
    let a = sanitize_length(chain.upper_length);
    let b = sanitize_length(chain.lower_length);
    let root = sanitize_point(chain.root, Vec3::ZERO);
    let target = sanitize_point(target, root);

    // Clamp the target to the reachable annulus [|a-b|, a+b].
    let to_target = target - root;
    let dist = to_target.length();
    let max_reach = a + b;
    let min_reach = (a - b).abs();

    let reachable = dist <= max_reach + 1e-6 && dist >= min_reach - 1e-6;

    let dir = safe_normalize(to_target, chain.rest_axis);

    // Distance along root->target where the middle joint sits.
    let clamped_dist = dist.clamp(min_reach.max(1e-6), max_reach.max(1e-6));
    let clamped_target = root + dir * clamped_dist;

    // Law of cosines for the angle at the root between the upper bone and the
    // root->target direction. The denominator `2 a d` vanishes for a
    // zero-length upper bone, so that case folds the chain onto the root
    // (angle 0) instead of dividing zero by zero into a NaN angle.
    let cos_root = if a > 1e-6 && clamped_dist > 1e-6 {
        ((a * a + clamped_dist * clamped_dist - b * b) / (2.0 * a * clamped_dist)).clamp(-1.0, 1.0)
    } else {
        1.0
    };
    let root_angle = cos_root.acos();

    // Build an orthonormal basis for the bend plane: forward = root->target,
    // side = the pole direction made perpendicular to it.
    let forward = safe_normalize(clamped_target - root, chain.rest_axis);
    let pole = safe_normalize(
        chain.pole - forward * chain.pole.dot(&forward),
        Vec3::RIGHT,
    );
    let side = safe_normalize(pole.cross(forward), Vec3::RIGHT);

    // Middle joint: rotate `forward` by root_angle around `side`, then scale.
    let rotation = Quat::from_axis_angle(side, root_angle);
    let upper_dir = safe_normalize(rotation.rotate_vector(forward), forward);
    let middle = root + upper_dir * a;

    TwoBoneSolution {
        middle,
        end: clamped_target,
        reachable,
    }
}

/// Orients a single bone so its local `+Z` axis points at `target`.
///
/// Returns identity when the target coincides with the bone position.
pub fn aim_constraint(from: Vec3, to: Vec3, fallback_up: Vec3) -> Quat {
    let dir = safe_normalize(to - from, Vec3::FORWARD);
    let forward = Vec3::FORWARD;

    if (dir - forward).length_squared() < 1e-8 {
        return Quat::IDENTITY;
    }
    if (dir + forward).length_squared() < 1e-8 {
        // Target is directly behind: any 180° turn works, pick one around `up`.
        let axis = safe_normalize(fallback_up, Vec3::UP);
        return Quat::from_axis_angle(axis, std::f32::consts::PI);
    }

    // Shortest-arc rotation from `forward` to `dir`. Clamp the dot product
    // before `acos` so rounding can never push it outside the domain.
    let dot = forward.dot(&dir).clamp(-1.0, 1.0);
    let axis = safe_normalize(forward.cross(dir), fallback_up);
    sanitize_rotation(Quat::from_axis_angle(axis, dot.acos()))
}

/// Iterative cyclic-coordinate-descent IK for chains longer than two bones.
/// Two-bone chains should use [`solve_two_bone_ik`] instead, which is exact.
///
/// Each iteration rotates the joint closest to the end-effector so that its
/// segment points at the target, walking back toward the root. Converges
/// quickly for well-conditioned chains.
pub fn solve_ccd_ik(
    positions: &mut [Vec3],
    lengths: &[f32],
    target: Vec3,
    iterations: usize,
    tolerance: f32,
) -> f32 {
    if positions.is_empty() {
        return f32::INFINITY;
    }
    if positions.len() != lengths.len() + 1 {
        return (positions[positions.len() - 1] - target).length();
    }

    let mut best_error = (positions[positions.len() - 1] - target).length();

    for _ in 0..iterations {
        let mut error = (positions[positions.len() - 1] - target).length();
        if error < tolerance {
            break;
        }

        // Walk from the joint nearest the end-effector back to the root.
        for i in (0..lengths.len()).rev() {
            let joint = positions[i];
            let end = positions[i + 1];
            if !is_finite(joint) || !is_finite(end) {
                continue;
            }

            let to_target = target - joint;
            let to_end = end - joint;

            // Degenerate segment: there is no direction to rotate, so keep
            // the previous configuration instead of normalizing to NaN.
            if to_target.length_squared() < 1e-12 || to_end.length_squared() < 1e-12 {
                continue;
            }

            let to_target = to_target.normalize();
            let to_end = to_end.normalize();

            let Some(rotation) = rotation_between(to_end, to_target) else {
                continue;
            };

            // Rotate every joint downstream of `i`.
            for downstream in positions[(i + 1)..].iter_mut() {
                let rel = *downstream - joint;
                *downstream = joint + rotation.rotate_vector(rel);
            }

            let new_error = (positions[positions.len() - 1] - target).length();
            if new_error < error {
                error = new_error;
            }
        }

        best_error = error;
        if best_error < tolerance {
            break;
        }
    }

    sanitize_joints(positions, lengths);

    let final_error = (positions[positions.len() - 1] - target).length();
    if final_error.is_finite() {
        best_error = best_error.min(final_error);
    }
    if best_error.is_finite() {
        best_error
    } else {
        f32::INFINITY
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_finite_joints(positions: &[Vec3]) {
        for (i, p) in positions.iter().enumerate() {
            assert!(
                p.x.is_finite() && p.y.is_finite() && p.z.is_finite(),
                "joint {i} became non-finite: {p:?}"
            );
        }
    }

    fn assert_segment_lengths(positions: &[Vec3], lengths: &[f32]) {
        for (i, &length) in lengths.iter().enumerate() {
            let d = (positions[i + 1] - positions[i]).length();
            assert!(d.is_finite(), "segment {i} stretched to {d}");
            assert!((d - length).abs() < 1e-3, "segment {i} stretched to {d}");
        }
    }

    #[test]
    fn ccd_ik_converges_for_three_bone_chain() {
        // Regression: a normalized dot slightly above 1 used to make `acos`
        // return NaN, poisoning every downstream joint.
        let mut positions = vec![
            Vec3::ZERO,
            Vec3::new(0.0, 1.0, 0.0),
            Vec3::new(0.0, 2.0, 0.0),
            Vec3::new(0.0, 3.0, 0.0),
        ];
        let lengths = [1.0, 1.0, 1.0];
        let target = Vec3::new(2.5, 1.0, 0.0);

        let error = solve_ccd_ik(&mut positions, &lengths, target, 64, 1e-4);

        assert!(error.is_finite(), "error became non-finite");
        assert_finite_joints(&positions);
        assert_segment_lengths(&positions, &lengths);
        assert!(error < 0.5, "CCD should converge, got error {error}");
    }

    #[test]
    fn ccd_ik_degenerate_inputs_stay_finite() {
        // Zero-length segments cannot be normalized; the solver must keep the
        // previous configuration rather than produce NaN.
        let lengths = [0.0, 0.0, 0.0];
        let mut positions = vec![Vec3::ZERO; 4];
        let error = solve_ccd_ik(
            &mut positions,
            &lengths,
            Vec3::new(1.0, -2.0, 3.0),
            32,
            1e-4,
        );
        assert!(error.is_finite());
        assert_finite_joints(&positions);

        // A zero-length middle segment with the target exactly on a joint.
        let lengths = [1.0, 0.0, 1.0];
        let mut positions = vec![
            Vec3::ZERO,
            Vec3::new(0.0, 1.0, 0.0),
            Vec3::new(0.0, 1.0, 0.0),
            Vec3::new(0.0, 2.0, 0.0),
        ];
        let error = solve_ccd_ik(&mut positions, &lengths, Vec3::ZERO, 32, 1e-4);
        assert!(error.is_finite());
        assert_finite_joints(&positions);

        // Fully degenerate: every segment has zero length and the target sits
        // on the chain root.
        let mut positions = vec![Vec3::ZERO; 4];
        let error = solve_ccd_ik(&mut positions, &[0.0; 3], Vec3::ZERO, 8, 0.0);
        assert!(error == 0.0, "expected zero error, got {error}");
        assert_finite_joints(&positions);
    }

    #[test]
    fn ccd_ik_repeated_solves_are_stable() {
        let lengths = [1.0, 1.0, 1.0];
        let target = Vec3::new(2.0, 1.5, 0.5);
        let rest = [
            Vec3::ZERO,
            Vec3::new(0.0, 1.0, 0.0),
            Vec3::new(0.0, 2.0, 0.0),
            Vec3::new(0.0, 3.0, 0.0),
        ];

        let mut first = rest.to_vec();
        let first_error = solve_ccd_ik(&mut first, &lengths, target, 64, 1e-4);

        // Solving again from the converged pose must not diverge or produce NaN.
        let mut second = first.clone();
        let second_error = solve_ccd_ik(&mut second, &lengths, target, 64, 1e-4);
        assert!(first_error.is_finite() && second_error.is_finite());
        assert!(
            second_error <= first_error + 1e-3,
            "repeated solve diverged: {first_error} -> {second_error}"
        );
        assert_finite_joints(&second);
        assert_segment_lengths(&second, &lengths);

        // Same input, same output: the solver is deterministic.
        let mut again = rest.to_vec();
        let again_error = solve_ccd_ik(&mut again, &lengths, target, 64, 1e-4);
        assert!(again_error == first_error);
        assert_eq!(again, first);
    }

    #[test]
    fn aim_constraint_stays_finite_for_degenerate_directions() {
        let q = aim_constraint(Vec3::ZERO, Vec3::ZERO, Vec3::UP);
        assert_eq!(q, Quat::IDENTITY);

        let q = aim_constraint(Vec3::ZERO, Vec3::FORWARD * -3.0, Vec3::UP);
        assert!(
            q.x.is_finite() && q.y.is_finite() && q.z.is_finite() && q.w.is_finite(),
            "opposite aim produced a non-finite rotation: {q:?}"
        );
    }

    fn chain(upper: f32, lower: f32) -> TwoBoneChain {
        TwoBoneChain {
            root: Vec3::ZERO,
            upper_length: upper,
            lower_length: lower,
            rest_axis: Vec3::UP,
            pole: Vec3::FORWARD,
        }
    }

    #[test]
    fn two_bone_ik_solves_a_reachable_target() {
        let chain = chain(1.0, 1.0);
        let target = Vec3::new(1.0, 1.0, 0.0);
        let solution = solve_two_bone_ik(&chain, target);

        assert!(solution.reachable, "a 1.41 m target is inside a 2 m reach");
        assert!((solution.end - target).length() < 1e-5, "end {solution:?}");
        // Both bone lengths must be preserved by the solution.
        assert!(((solution.middle - chain.root).length() - 1.0).abs() < 1e-4);
        assert!(((solution.end - solution.middle).length() - 1.0).abs() < 1e-4);
    }

    #[test]
    fn two_bone_ik_clamps_an_unreachable_target_to_the_reach() {
        let chain = chain(1.0, 1.0);
        let solution = solve_two_bone_ik(&chain, Vec3::new(0.0, 50.0, 0.0));

        assert!(!solution.reachable, "50 m is beyond a 2 m reach");
        assert!(
            (solution.end.length() - 2.0).abs() < 1e-4,
            "end must sit on the reach sphere, got {solution:?}"
        );
        assert!((solution.middle.length() - 1.0).abs() < 1e-4);
    }

    #[test]
    fn two_bone_ik_stays_finite_for_a_zero_length_upper_bone() {
        // A degenerate rig: the upper bone collapses, and the target sits
        // exactly one lower-bone length away, so the law of cosines divides a
        // vanishing numerator by a vanishing denominator.
        let chain = chain(0.0, 1.0);
        let solution = solve_two_bone_ik(&chain, Vec3::new(0.0, 1.0, 0.0));

        assert!(solution.middle.x.is_finite(), "middle {solution:?}");
        assert!(solution.middle.y.is_finite(), "middle {solution:?}");
        assert!(solution.middle.z.is_finite(), "middle {solution:?}");
        assert!(solution.end.x.is_finite() && solution.end.y.is_finite());
    }

    #[test]
    fn two_bone_ik_stays_finite_for_non_finite_input() {
        for (chain, target) in [
            (chain(f32::NAN, 1.0), Vec3::new(0.0, 1.0, 0.0)),
            (chain(1.0, f32::INFINITY), Vec3::new(0.0, 1.0, 0.0)),
            (chain(1.0, 1.0), Vec3::splat(f32::NAN)),
            (chain(1.0, 1.0), Vec3::splat(f32::INFINITY)),
        ] {
            let solution = solve_two_bone_ik(&chain, target);
            assert!(
                is_finite(solution.middle) && is_finite(solution.end),
                "a non-finite chain/target leaked into the pose: {solution:?}"
            );
        }

        // Negative lengths are nonsense as well; they must not produce NaN.
        let solution = solve_two_bone_ik(&chain(-1.0, -1.0), Vec3::new(1.0, 0.0, 0.0));
        assert!(is_finite(solution.middle) && is_finite(solution.end));
    }
}
