import urllib.request
import json
import time

API_KEY = "sk-KgqS86pW_HcFcVpinxkbMyUHnpBP7J80e8X9wI7HAFNxD"
BASE_URL = "https://apis.viggle.ai/v1"

def create_text_motion(prompt, name="test_motion", duration=4):
    url = f"{BASE_URL}/motions"
    payload = {
        "text": prompt,
        "duration_seconds": duration,
        "guidance_scale": 7.5,
        "smooth": True,
        "name": name
    }
    data = json.dumps(payload).encode('utf-8')
    req = urllib.request.Request(
        url,
        data=data,
        headers={
            "Authorization": f"Bearer {API_KEY}",
            "Content-Type": "application/json"
        },
        method="POST"
    )
    try:
        with urllib.request.urlopen(req) as resp:
            res_body = json.loads(resp.read().decode('utf-8'))
            print("Motion Created:", res_body)
            return res_body
    except urllib.error.HTTPError as e:
        print(f"HTTPError {e.code}:", e.read().decode('utf-8'))
    except Exception as e:
        print("Error:", e)

if __name__ == "__main__":
    create_text_motion(
        prompt="a tactical bank robber in heavy winter coat walking forward holding an assault rifle with both hands",
        name="michael_tactical_walk",
        duration=4
    )
