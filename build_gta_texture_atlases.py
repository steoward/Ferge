from PIL import Image
from pathlib import Path

def create_character_atlas(uppr_p, head_p, lowr_p, hand_p, out_path):
    atlas = Image.new("RGBA", (2048, 2048), (50, 50, 50, 255))
    
    if uppr_p and Path(uppr_p).exists():
        img = Image.open(uppr_p).resize((1024, 1024), Image.Resampling.LANCZOS)
        atlas.paste(img, (0, 0))
    if head_p and Path(head_p).exists():
        img = Image.open(head_p).resize((1024, 1024), Image.Resampling.LANCZOS)
        atlas.paste(img, (1024, 0))
    if lowr_p and Path(lowr_p).exists():
        img = Image.open(lowr_p).resize((1024, 1024), Image.Resampling.LANCZOS)
        atlas.paste(img, (0, 1024))
    if hand_p and Path(hand_p).exists():
        img = Image.open(hand_p).resize((1024, 1024), Image.Resampling.LANCZOS)
        atlas.paste(img, (1024, 1024))
        
    Path(out_path).parent.mkdir(parents=True, exist_ok=True)
    atlas.convert("RGB").save(out_path, "BMP")
    print(f"[OK] Created Character Atlas: {out_path} (2048x2048)")

def create_vehicle_atlas(liveries_p, lights_p, badges_p, tires_p, out_path):
    atlas = Image.new("RGBA", (2048, 2048), (30, 30, 32, 255))
    
    # 1. State Trooper Liveries
    if liveries_p and Path(liveries_p).exists():
        img = Image.open(liveries_p).resize((1024, 1024), Image.Resampling.LANCZOS)
        atlas.paste(img, (0, 0))
    # 2. Lights & Lightbars
    if lights_p and Path(lights_p).exists():
        img = Image.open(lights_p).resize((1024, 1024), Image.Resampling.LANCZOS)
        atlas.paste(img, (1024, 0))
    # 3. Badges, Chrome Grilles & Emblems
    if badges_p and Path(badges_p).exists():
        img = Image.open(badges_p).resize((1024, 1024), Image.Resampling.LANCZOS)
        atlas.paste(img, (0, 1024))
    # 4. Tires & Snow treads
    if tires_p and Path(tires_p).exists():
        img = Image.open(tires_p).resize((1024, 1024), Image.Resampling.LANCZOS)
        atlas.paste(img, (1024, 1024))
        
    Path(out_path).parent.mkdir(parents=True, exist_ok=True)
    atlas.convert("RGB").save(out_path, "BMP")
    print(f"[OK] Created Vehicle Atlas: {out_path} (2048x2048)")

if __name__ == "__main__":
    out_dir = Path("game/assets/textures")
    
    # Michael Townley Atlas
    create_character_atlas(
        "game/assets/textures/michael_png/uppr_diff_000_a_uni.png",
        "game/assets/textures/michael_png/head_diff_000_a_whi.png",
        "game/assets/textures/michael_png/lowr_diff_000_a_uni.png",
        "game/assets/textures/cutspeds_png/hand_diff_000_a_whi.png",
        out_dir / "michael_atlas_2048.bmp"
    )
    
    # North Yankton State Trooper Atlas
    create_character_atlas(
        "game/assets/textures/snowcop_png/uppr_diff_000_a_uni.png",
        "game/assets/textures/snowcop_png/head_diff_000_a_whi.png",
        "game/assets/textures/snowcop_png/lowr_diff_000_a_uni.png",
        "game/assets/textures/snowcop_png/accs_diff_000_a_uni.png",
        out_dir / "police_trooper_atlas_2048.bmp"
    )
    
    # Brad Snider Atlas
    create_character_atlas(
        "game/assets/textures/cutspeds_png/uppr_diff_000_a_uni.png",
        "game/assets/textures/cutspeds_png/head_diff_000_a_whi.png",
        "game/assets/textures/cutspeds_png/lowr_diff_000_a_uni.png",
        "game/assets/textures/cutspeds_png/hand_diff_000_a_whi.png",
        out_dir / "brad_atlas_2048.bmp"
    )
    
    # North Yankton Police & SUV Vehicle Atlas
    create_vehicle_atlas(
        "game/assets/textures/policeold1_png/strooper_liveries.png",
        "game/assets/textures/policeold1_png/generic_lightbar_glass.png",
        "game/assets/textures/rancherxl_png/rancher_badges.png",
        "game/assets/textures/policeold1_png/vehicle_generic_tyre_snow.png",
        out_dir / "north_yankton_vehicles_2048.bmp"
    )
    
    # Carbine M4A1 Rifle Texture
    if Path("game/assets/textures/carbine_png/w_ar_carbinerifle.png").exists():
        carbine_img = Image.open("game/assets/textures/carbine_png/w_ar_carbinerifle.png").resize((2048, 2048), Image.Resampling.LANCZOS)
        carbine_img.convert("RGB").save(out_dir / "carbine_m4a1_2048.bmp", "BMP")
        print(f"[OK] Saved Carbine M4A1 2048x2048 texture: {out_dir / 'carbine_m4a1_2048.bmp'}")
