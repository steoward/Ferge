import os
from inspect_glb_deep import inspect_glb_deep

anims = [
    "michael_walk_mixamo.glb",
    "trevor_combat_advance.glb",
    "brad_snow_march.glb",
    "guard_hostage_reaction.glb",
    "trooper_shoot_stance.glb",
    "michael_snow_sprint.glb"
]

for a in anims:
    path = os.path.join("game/assets/animations", a)
    inspect_glb_deep(path)
