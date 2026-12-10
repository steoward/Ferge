//! Skeletal animation: bone hierarchies, keyframe tracks, pose blending,
//! additive layers, and two-bone inverse kinematics.
//!
//! The pipeline is the standard one used by every skinned-mesh engine:
//!
//! ```text
//! keyframe tracks (pos/rot/scale) --sample--> local bone transforms
//!                                           --local->model--> model transforms
//!                                           --inverse bind--> skinning matrices
//!                                           --apply--> deformed vertices
//! ```

pub mod skeleton;
pub mod track;
pub mod clip;
pub mod blend;
pub mod ik;
pub mod skinning;
pub mod blend_tree;
pub mod retarget;
pub mod morph;
pub mod state_machine;

pub use skeleton::{local_to_model, local_to_model_into, Skeleton, Bone, BoneFlags, NO_PARENT};
pub use track::{
    Keyframe, VectorTrack, QuaternionTrack, TransformTrack, Interpolation, MorphTrack, VisemeTrack,
};
pub use clip::{map_playback_time, AnimationClip, ClipSample, WrapMode};
pub use blend::{cross_fade, pose_additive, pose_blend, BlendMask, Pose};
pub use ik::{solve_two_bone_ik, aim_constraint};
pub use skinning::{
    compute_skinning_matrices, decompose_matrix, pack_skinning_matrices_flat, apply_skinning,
    apply_skinning_normals, apply_skinning_positions, VertexInfluences, Skin,
};
pub use blend_tree::{BlendNode, BlendTree, Blend1D, Blend2D, evaluate};
pub use retarget::{canonical_bone, retarget_pose, BoneMapping, HumanoidBone};
pub use morph::{MorphTarget, MorphSet, MorphError, MorphWeights, VisemeMap};
pub use state_machine::{
    AnimState, Condition, LayeredEvent, LayeredStateMachine, LayeredUpdate, ParameterSet,
    StateEvent, StateEventDef, StateLayer, StateMachine, StateMachineUpdate, Transition,
};
