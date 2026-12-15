//! Integration tests that validate the RAGE resource reader against **real**
//! GTA 5 assets.
//!
//! These tests are skipped when the local asset tree is absent, so the crate
//! stays CI-friendly. When the assets are present they assert the structural
//! facts established during the reverse-engineering pass:
//!
//! * a `.ydr` decompresses to a page-aligned memory image;
//! * the `gr::Drawable` bounding volume matches the independently produced
//!   CodeWalker XML dump of the same asset;
//! * a character `.yft` fragment exposes the `SKEL_*` bone pool and the
//!   `FACIAL_*` morph-target pool;
//! * the GTAV1 vertex declaration matches the 60-byte stride observed in the
//!   real resource bytes.

use std::path::PathBuf;

use ow_asset::rage::{
    BoneFamily, RageDrawable, RageImage, VertexDeclaration, VertexSemantic, RSC7_HEADER_SIZE,
    RSC7_MAGIC,
};

/// Repository root: integration tests live in the root package, so the
/// manifest directory *is* the repository root.
fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Returns a real asset path when it exists.
fn asset(relative: &str) -> Option<PathBuf> {
    let path = repo_root().join(relative);
    path.exists().then_some(path)
}

/// Records the assets a test could not exercise and prints one explicit `SKIP`
/// line per missing asset when it goes out of scope.
///
/// A skipped test still passes (the crate must stay CI-friendly), but the log
/// makes the difference between "verified against real bytes" and "nothing ran"
/// visible instead of silently counting the test as a pass.
struct SkipLog {
    test: &'static str,
    missing: Vec<PathBuf>,
}

impl SkipLog {
    fn new(test: &'static str) -> Self {
        Self {
            test,
            missing: Vec::new(),
        }
    }

    /// Returns the asset path, recording it as skipped when it is absent.
    fn asset(&mut self, relative: &str) -> Option<PathBuf> {
        match asset(relative) {
            Some(path) => Some(path),
            None => {
                self.missing.push(repo_root().join(relative));
                None
            }
        }
    }
}

impl Drop for SkipLog {
    fn drop(&mut self) {
        for path in &self.missing {
            eprintln!(
                "SKIP [{}]: required asset not present: {}",
                self.test,
                path.display()
            );
        }
    }
}

/// The weapon drawable used for the bounding-volume cross-check.
const CARBINE: &str = "game/assets/extracted/weapons_loose/w_ar_carbinerifle.ydr";

/// The character fragment used for the skeleton and morph-target checks.
const PLAYER_ZERO: &str = "game/assets/raw_gta/models/player_zero.yft";

/// A ped diffuse texture dictionary.
const PED_TEXTURE: &str =
    "game/assets/extracted/cutspeds_loose/levels/gta5/generic/cutspeds.rpf/cs_brad/head_diff_000_a_whi.ytd";

/// A ped drawable whose shader group embeds the material maps.
const PED_DRAWABLE: &str =
    "game/assets/extracted/cutspeds_loose/levels/gta5/generic/cutspeds.rpf/cs_brad/head_000_r.ydd";

#[test]
fn real_drawable_decodes_to_a_page_aligned_image() {
    let mut skip = SkipLog::new("real_drawable_decodes_to_a_page_aligned_image");
    let Some(path) = skip.asset(CARBINE) else {
        return;
    };
    let bytes = std::fs::read(&path).expect("read drawable");
    let image = RageImage::decode(&bytes).expect("decode RSC7 drawable");

    assert!(image.header.is_rsc7());
    assert_eq!(image.header.version, 165, "drawables use resource version 165");
    assert_eq!(
        image.len() % 0x1000,
        0,
        "RAGE images are an exact multiple of the 4 KiB page size"
    );
}

#[test]
fn real_drawable_bounding_volume_matches_the_codewalker_dump() {
    let mut skip = SkipLog::new("real_drawable_bounding_volume_matches_the_codewalker_dump");
    let Some(path) = skip.asset(CARBINE) else {
        return;
    };
    let bytes = std::fs::read(&path).expect("read drawable");
    let image = RageImage::decode(&bytes).expect("decode RSC7 drawable");
    let drawable = RageDrawable::parse(&image).expect("parse drawable");

    // Values taken from the independent CodeWalker XML dump of this asset:
    //   <BoundingSphereCenter x="0.032012" y="-0.000108" z="-0.022161" />
    //   <BoundingSphereRadius value="0.389529" />
    //   <BoundingBoxMin x="-0.341101" y="-0.033317" z="-0.129012" />
    //   <BoundingBoxMax x="0.405125" y="0.033101" z="0.084689" />
    //   <LodDistHigh value="9998" /> (and the same for Med / Low / Vlow)
    let approx = |a: f32, b: f32| (a - b).abs() < 1e-5;

    assert!(
        approx(drawable.bound.sphere_center.x, 0.032012),
        "sphere centre x was {}",
        drawable.bound.sphere_center.x
    );
    assert!(approx(drawable.bound.sphere_center.y, -0.000108));
    assert!(approx(drawable.bound.sphere_center.z, -0.022161));
    assert!(approx(drawable.bound.sphere_radius, 0.389529));
    assert!(approx(drawable.bound.box_min.x, -0.341101));
    assert!(approx(drawable.bound.box_min.y, -0.033317));
    assert!(approx(drawable.bound.box_min.z, -0.129012));
    assert!(approx(drawable.bound.box_max.x, 0.405125));
    assert!(approx(drawable.bound.box_max.y, 0.033101));
    assert!(approx(drawable.bound.box_max.z, 0.084689));

    for distance in drawable.lod_distances {
        assert!(
            approx(distance, 9998.0),
            "weapon LOD switch distance was {distance}"
        );
    }
}

#[test]
fn real_drawable_exposes_its_shader_group() {
    let mut skip = SkipLog::new("real_drawable_exposes_its_shader_group");
    let Some(path) = skip.asset(CARBINE) else {
        return;
    };
    let bytes = std::fs::read(&path).expect("read drawable");
    let image = RageImage::decode(&bytes).expect("decode RSC7 drawable");
    let drawable = RageDrawable::parse(&image).expect("parse drawable");

    assert!(
        !drawable.shaders.is_empty(),
        "the weapon drawable binds at least one shader"
    );
    let shader = &drawable.shaders[0];
    // The CodeWalker dump records the same shader name and file hashes.
    assert_eq!(
        shader.name_hash, 0x5FF0_2C23,
        "shader name hash for the carbine"
    );
    assert_eq!(
        shader.file_name_hash, 0xC460_3DDD,
        "shader file name hash for the carbine"
    );
    assert_eq!(
        shader.texture_parameter_count, 6,
        "the carbine shader binds six texture samplers"
    );
    assert!(shader.parameter_count >= 6);
    if let Some(name) = &shader.name {
        assert!(!name.is_empty());
    }
}

#[test]
fn real_character_fragment_exposes_bones_and_morph_targets() {
    let mut skip = SkipLog::new("real_character_fragment_exposes_bones_and_morph_targets");
    let Some(path) = skip.asset(PLAYER_ZERO) else {
        return;
    };
    let bytes = std::fs::read(&path).expect("read fragment");
    let image = RageImage::decode(&bytes).expect("decode RSC7 fragment");
    assert_eq!(image.header.version, 162, "fragments use resource version 162");

    let bones = ow_asset::rage::scan_bone_names(&image);
    assert!(
        bones.len() > 50,
        "a GTA 5 character fragment carries a large bone pool, found {}",
        bones.len()
    );
    for expected in [
        "SKEL_ROOT",
        "SKEL_Pelvis",
        "SKEL_Spine0",
        "SKEL_Head",
        "SKEL_L_Hand",
        "SKEL_R_Foot",
    ] {
        assert!(
            bones.iter().any(|b| b == expected),
            "missing expected bone {expected}"
        );
    }
    assert!(bones
        .iter()
        .all(|b| BoneFamily::classify(b) == BoneFamily::Skeleton));

    let morphs = ow_asset::rage::scan_facial_targets(&image);
    assert!(
        morphs.len() > 50,
        "a GTA 5 character fragment carries a large face morph pool, found {}",
        morphs.len()
    );
    assert!(morphs.iter().all(|m| m.family == BoneFamily::Facial));
    assert!(morphs.iter().any(|m| m.name == "FACIAL_skull"));
    assert!(morphs.iter().any(|m| m.name == "FACIAL_L_eyelidUpper"));
}

#[test]
fn gta_v1_vertex_layout_matches_the_observed_resource_bytes() {
    let declaration = VertexDeclaration::gta_v1();
    assert_eq!(declaration.stride, 60);
    assert_eq!(declaration.channels.len(), 7);

    // The order matches the CodeWalker "GTAV1" layout declaration.
    let order = [
        VertexSemantic::Position,
        VertexSemantic::BlendWeights,
        VertexSemantic::BlendIndices,
        VertexSemantic::Normal,
        VertexSemantic::Color0,
        VertexSemantic::TexCoord0,
        VertexSemantic::Tangent,
    ];
    for (index, semantic) in order.iter().enumerate() {
        let channel = declaration
            .channel(*semantic)
            .unwrap_or_else(|| panic!("missing channel {semantic:?}"));
        assert_eq!(declaration.channels[index].semantic, *semantic);
        assert_eq!(channel.offset, declaration.channels[index].offset);
    }

    // Blend weights and indices are 4-byte normalised / index channels, which
    // is what lets a GTA 5 mesh be skinned by the engine.
    let weights = declaration
        .channel(VertexSemantic::BlendWeights)
        .expect("blend weights");
    assert_eq!(weights.format.byte_size(), 4);
    let indices = declaration
        .channel(VertexSemantic::BlendIndices)
        .expect("blend indices");
    assert_eq!(indices.format.byte_size(), 4);
}

#[test]
fn real_character_skeleton_binds_into_the_engine_animation_system() {
    let mut skip = SkipLog::new("real_character_skeleton_binds_into_the_engine_animation_system");
    let Some(path) = skip.asset(PLAYER_ZERO) else {
        return;
    };
    let bytes = std::fs::read(&path).expect("read fragment");
    let image = RageImage::decode(&bytes).expect("decode RSC7 fragment");

    // The bone names live in the resource's name pool, so the engine
    // skeleton is built from the recovered names with the RAGE hierarchy.
    let names = ow_asset::rage::scan_bone_names(&image);
    assert!(names.len() > 50, "expected a large bone pool");

    let skeleton = ow_asset::rage_bridge::rage_skeleton(&ow_asset::rage::RageSkeleton {
        bones: names
            .iter()
            .enumerate()
            .map(|(index, name)| ow_asset::rage::RageBone {
                name: Some(name.clone()),
                tag: 0,
                index: index as u32,
                parent_index: -1,
                sibling_index: -1,
                channel_mask: ow_asset::rage::BoneChannelMask(0),
                translation: ow_math::Vec3::ZERO,
                rotation: ow_math::Vec4::new(0.0, 0.0, 0.0, 1.0),
                scale: ow_math::Vec3::ONE,
            })
            .collect(),
    });

    assert_eq!(skeleton.bones.len(), names.len());
    assert!(skeleton.is_valid(), "the engine skeleton must be well formed");
    // Every GTA 5 bone name keeps its `SKEL_` family prefix, so the engine
    // can classify it.
    assert!(skeleton
        .bones
        .iter()
        .all(|bone| ow_asset::rage::BoneFamily::classify(&bone.name)
            == ow_asset::rage::BoneFamily::Skeleton));
}

#[test]
fn real_character_fragment_recovers_the_full_bone_hierarchy() {
    let mut skip = SkipLog::new("real_character_fragment_recovers_the_full_bone_hierarchy");
    let Some(path) = skip.asset(PLAYER_ZERO) else {
        return;
    };
    let bytes = std::fs::read(&path).expect("read fragment");
    let image = RageImage::decode(&bytes).expect("decode RSC7 fragment");
    let skeleton =
        ow_asset::rage::RageSkeleton::parse_fragment(&image).expect("parse skeleton");
    assert!(
        skeleton.bones.len() >= 300,
        "a GTA 5 ped skeleton is large, recovered {}",
        skeleton.bones.len()
    );

    let index = |name: &str| {
        skeleton
            .bones
            .iter()
            .position(|b| b.name.as_deref() == Some(name))
            .unwrap_or_else(|| panic!("missing {name}"))
    };
    let root = index("SKEL_ROOT");
    let pelvis = index("SKEL_Pelvis");
    let arm = index("SKEL_L_UpperArm");
    let forearm = index("SKEL_L_Forearm");
    assert_eq!(skeleton.bones[root].parent_index, -1);
    assert_eq!(skeleton.bones[pelvis].parent_index as usize, root);
    assert_eq!(skeleton.bones[forearm].parent_index as usize, arm);

    for bone in &skeleton.bones {
        let q = bone.rotation;
        let length = (q.x * q.x + q.y * q.y + q.z * q.z + q.w * q.w).sqrt();
        assert!(
            (length - 1.0).abs() < 0.02,
            "{} has a non-unit bind rotation (|q| = {length})",
            bone.name.clone().unwrap_or_default()
        );
        assert!(bone.parent_index < bone.index as i32);
    }

    let converted = ow_asset::rage_bridge::rage_skeleton(&skeleton);
    assert!(converted.is_valid());
    assert_eq!(converted.bones.len(), skeleton.bones.len());
    let engine_pelvis = converted.bone_index("SKEL_Pelvis").unwrap();
    assert_ne!(converted.bones[engine_pelvis].parent, ow_animation::NO_PARENT);
}

#[test]
fn real_ped_drawable_embeds_material_textures() {
    let mut skip = SkipLog::new("real_ped_drawable_embeds_material_textures");
    let Some(path) = skip.asset(PED_DRAWABLE) else {
        return;
    };
    let bytes = std::fs::read(&path).expect("read ydd");
    let image = RageImage::decode(&bytes).expect("decode ydd");
    let dictionary =
        ow_asset::rage::RageDrawableDictionary::parse(&image).expect("parse dictionary");
    let textures: Vec<&ow_asset::rage::RageTexture> = dictionary
        .drawables
        .iter()
        .flat_map(|drawable| drawable.textures.iter())
        .collect();
    assert!(!textures.is_empty(), "ped drawable embeds its material maps");
    for texture in &textures {
        println!(
            "texture {:?}: {}x{} format={:#x}",
            texture.name, texture.width, texture.height, texture.format
        );
        assert!(
            texture.decode_rgba().is_some(),
            "every embedded material map decodes"
        );
    }
    assert!(textures.iter().any(|texture| texture
        .name
        .as_deref()
        .is_some_and(|name| name.contains("normal"))));
    assert!(textures.iter().any(|texture| texture
        .name
        .as_deref()
        .is_some_and(|name| name.contains("spec"))));
}

#[test]
fn real_ped_texture_dictionary_decodes_to_rgba() {
    let mut skip = SkipLog::new("real_ped_texture_dictionary_decodes_to_rgba");
    let Some(path) = skip.asset(PED_TEXTURE) else {
        return;
    };
    let bytes = std::fs::read(&path).expect("read ytd");
    let image = RageImage::decode(&bytes).expect("decode ytd");
    assert_eq!(image.header.version, 13, "texture dictionaries use version 13");

    let dictionary =
        ow_asset::rage::RageTextureDictionary::parse(&image).expect("parse ytd");
    assert!(!dictionary.textures.is_empty(), "dictionary has textures");
    let texture = &dictionary.textures[0];
    println!(
        "texture {:?}: {}x{} levels={} format={:#x} stride={} data={} bytes",
        texture.name,
        texture.width,
        texture.height,
        texture.levels,
        texture.format,
        texture.stride,
        texture.data.len()
    );
    assert!(texture.width >= 256 && texture.height >= 256);
    assert!(!texture.data.is_empty());

    let rgba = texture.decode_rgba().expect("decode mip 0");
    assert_eq!(
        rgba.len(),
        texture.width as usize * texture.height as usize * 4
    );
    // A real face texture is not a single flat colour.
    let first = [rgba[0], rgba[1], rgba[2], rgba[3]];
    assert!(
        rgba.as_chunks::<4>().0.iter().any(|pixel| pixel != &first),
        "decoded texture is a flat colour"
    );
    // Alpha of an opaque ped diffuse is mostly 255.
    let opaque = rgba.as_chunks::<4>().0.iter().filter(|p| p[3] == 255).count();
    assert!(opaque > rgba.len() / 4 / 2);
}

/// Reports which real-asset inputs exist, so a run made entirely of skips is
/// distinguishable from a run that actually verified something.
#[test]
fn asset_inventory_reports_which_inputs_are_present() {
    const INVENTORY: &[(&str, &str)] = &[
        ("weapon drawable", CARBINE),
        ("character fragment", PLAYER_ZERO),
        ("ped texture dictionary", PED_TEXTURE),
        ("ped drawable dictionary", PED_DRAWABLE),
    ];

    let mut present = 0;
    for &(label, relative) in INVENTORY {
        match asset(relative) {
            Some(path) => {
                assert!(path.is_file(), "[{label}] {relative} is a file");
                println!("PRESENT [{label}] {relative}");
                present += 1;
            }
            None => eprintln!("SKIP [asset inventory]: [{label}] {relative} not present"),
        }
    }
    println!(
        "asset inventory: {present}/{} present; tests whose asset is missing are SKIPPED, not verified",
        INVENTORY.len()
    );
}

/// Builds a synthetic RSC7 container: the 16-byte header followed by `body`.
fn rsc7_bytes(version: u32, body: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(RSC7_HEADER_SIZE + body.len());
    bytes.extend_from_slice(&RSC7_MAGIC.to_le_bytes());
    bytes.extend_from_slice(&version.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(body);
    bytes
}

/// A truncated or corrupt RSC7 payload must be reported as an error, never
/// panic. Every byte here is synthetic, so this runs without GTA V assets.
#[test]
fn corrupt_rsc7_payload_is_rejected_instead_of_panicking() {
    assert!(
        RageImage::decode(&[]).is_err(),
        "empty input is rejected as truncated"
    );
    assert!(
        RageImage::decode(&rsc7_bytes(165, &[])).is_err(),
        "a header without a body is rejected"
    );

    // A well-formed header followed by bytes that are not a DEFLATE stream.
    let garbage = rsc7_bytes(165, &[0xFF; 64]);
    let outcome = std::panic::catch_unwind(|| RageImage::decode(&garbage));
    assert!(
        matches!(&outcome, Ok(Err(_))),
        "garbage body must return an error, not panic: {outcome:?}"
    );

    // A valid raw-DEFLATE end-of-block marker inflates to zero bytes, which the
    // decoder rejects because a RAGE image is never empty.
    assert!(
        RageImage::decode(&rsc7_bytes(165, &[0x03, 0x00])).is_err(),
        "an empty DEFLATE stream is rejected"
    );

    // A truncated header and a foreign magic are rejected as well.
    let header_only = rsc7_bytes(165, &[]);
    assert!(RageImage::decode(&header_only[..RSC7_HEADER_SIZE - 1]).is_err());
    let mut bad_magic = header_only;
    bad_magic[..4].copy_from_slice(&0u32.to_le_bytes());
    assert!(
        matches!(
            RageImage::decode(&bad_magic),
            Err(ow_asset::rage::RageError::BadMagic(0))
        ),
        "a non-RSC7 magic is rejected"
    );
}
