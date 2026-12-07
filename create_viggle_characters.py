from PIL import Image
import os
import io
import urllib.request
import json

API_KEY = "sk-KgqS86pW_HcFcVpinxkbMyUHnpBP7J80e8X9wI7HAFNxD"
BASE_URL = "https://apis.viggle.ai/v1"

def create_character_card(head_path, uppr_path, lowr_path, out_path, bg_color=(45, 55, 72)):
    # Create a 512x1024 character portrait
    canvas = Image.new("RGBA", (512, 1024), bg_color + (255,))
    
    # Load textures
    if os.path.exists(head_path):
        head = Image.open(head_path).convert("RGBA")
        head_cropped = head.crop((100, 100, head.width - 100, head.height // 2))
        head_resized = head_cropped.resize((220, 260))
        canvas.paste(head_resized, (146, 50), head_resized)
        
    if os.path.exists(uppr_path):
        uppr = Image.open(uppr_path).convert("RGBA")
        uppr_resized = uppr.resize((360, 420))
        canvas.paste(uppr_resized, (76, 290), uppr_resized)
        
    if os.path.exists(lowr_path):
        lowr = Image.open(lowr_path).convert("RGBA")
        lowr_resized = lowr.resize((300, 320))
        canvas.paste(lowr_resized, (106, 680), lowr_resized)
        
    canvas.save(out_path, "PNG")
    print(f"Created character portrait: {out_path}")
    return out_path

def upload_character_to_viggle(img_path, name, char_type="render"):
    url = f"{BASE_URL}/characters"
    
    boundary = "----ViggleFormBoundary7MA4YWxkTrZu0gW"
    body = bytearray()
    
    # Field: name
    body.extend(f"--{boundary}\r\n".encode('utf-8'))
    body.extend(f'Content-Disposition: form-data; name="name"\r\n\r\n{name}\r\n'.encode('utf-8'))
    
    # Field: type
    body.extend(f"--{boundary}\r\n".encode('utf-8'))
    body.extend(f'Content-Disposition: form-data; name="type"\r\n\r\n{char_type}\r\n'.encode('utf-8'))
    
    # Field: image
    filename = os.path.basename(img_path)
    body.extend(f"--{boundary}\r\n".encode('utf-8'))
    body.extend(f'Content-Disposition: form-data; name="image"; filename="{filename}"\r\n'.encode('utf-8'))
    body.extend(b'Content-Type: image/png\r\n\r\n')
    with open(img_path, "rb") as f:
        body.extend(f.read())
    body.extend(b"\r\n")
    
    body.extend(f"--{boundary}--\r\n".encode('utf-8'))
    
    req = urllib.request.Request(
        url,
        data=bytes(body),
        headers={
            "Authorization": f"Bearer {API_KEY}",
            "Content-Type": f"multipart/form-data; boundary={boundary}"
        },
        method="POST"
    )
    
    try:
        with urllib.request.urlopen(req) as resp:
            data = json.loads(resp.read().decode('utf-8'))
            print(f"Uploaded {name} -> ID: {data.get('id')}, Status: {data.get('status')}")
            return data
    except urllib.error.HTTPError as e:
        print(f"HTTP Error {e.code} for {name}: {e.read().decode('utf-8')}")
    except Exception as e:
        print(f"Error for {name}: {e}")

if __name__ == "__main__":
    os.makedirs("game/assets/viggle/portraits", exist_ok=True)
    
    # 1. Michael Townley
    m_img = create_character_card(
        "game/assets/textures/michael_png/head_diff_000_a_whi.png",
        "game/assets/textures/michael_png/uppr_diff_000_a_uni.png",
        "game/assets/textures/michael_png/lowr_diff_000_a_uni.png",
        "game/assets/viggle/portraits/michael_townley.png"
    )
    upload_character_to_viggle(m_img, "Michael Townley", "render")
    
    # 2. State Police Trooper
    cop_img = create_character_card(
        "game/assets/textures/snowcop_png/head_diff_000_a_whi.png",
        "game/assets/textures/snowcop_png/uppr_diff_000_a_uni.png",
        "game/assets/textures/snowcop_png/lowr_diff_000_a_uni.png",
        "game/assets/viggle/portraits/snow_trooper.png"
    )
    upload_character_to_viggle(cop_img, "North Yankton State Trooper", "render")
