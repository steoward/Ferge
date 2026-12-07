import json
from parse_viggle_anim import parse_glb_animation
import numpy as np

def extract_key_bone_angles(filepath):
    parsed = parse_glb_animation(filepath)
    key_bones = [
        "mixamorig:Hips",
        "mixamorig:Spine",
        "mixamorig:LeftArm",
        "mixamorig:RightArm",
        "mixamorig:LeftUpLeg",
        "mixamorig:RightUpLeg",
        "mixamorig:LeftLeg",
        "mixamorig:RightLeg"
    ]
    print(f"\n--- Key Bones in {filepath} ---")
    for b in key_bones:
        if b in parsed and "rotation" in parsed[b]:
            vals = np.array(parsed[b]["rotation"]["values"])
            print(f"  {b}: {len(vals)} keys, min_rot={vals.min(axis=0)}, max_rot={vals.max(axis=0)}")

if __name__ == "__main__":
    extract_key_bone_angles("game/assets/animations/michael_walk_mixamo.glb")
    extract_key_bone_angles("game/assets/animations/guard_hostage_reaction.glb")
    extract_key_bone_angles("game/assets/animations/trooper_shoot_stance.glb")
