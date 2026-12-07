import os
from create_viggle_characters import create_character_card, upload_character_to_viggle

if __name__ == "__main__":
    os.makedirs("game/assets/viggle/portraits", exist_ok=True)
    
    # Trevor
    t_img = create_character_card(
        "game/assets/textures/cutspeds_png/head_diff_000_a_whi.png",
        "game/assets/textures/cutspeds_png/uppr_diff_000_a_uni.png",
        "game/assets/textures/cutspeds_png/lowr_diff_000_a_uni.png",
        "game/assets/viggle/portraits/trevor_philips.png",
        bg_color=(60, 45, 40)
    )
    upload_character_to_viggle(t_img, "Trevor Philips", "render")
    
    # Brad
    b_img = create_character_card(
        "game/assets/textures/cutspeds_png/head_diff_000_a_whi.png",
        "game/assets/textures/cutspeds_png/task_diff_001_a_uni.png",
        "game/assets/textures/cutspeds_png/lowr_diff_000_a_uni.png",
        "game/assets/viggle/portraits/brad_snider.png",
        bg_color=(50, 50, 40)
    )
    upload_character_to_viggle(b_img, "Brad Snider", "render")
    
    # Guard
    g_img = create_character_card(
        "game/assets/textures/cutspeds_png/head_diff_000_a_whi.png",
        "game/assets/textures/cutspeds_png/accs_diff_000_a_uni.png",
        "game/assets/textures/cutspeds_png/lowr_diff_000_a_uni.png",
        "game/assets/viggle/portraits/bobcat_guard.png",
        bg_color=(35, 45, 60)
    )
    upload_character_to_viggle(g_img, "Bobcat Security Guard", "render")
