import urllib.request
import json
import time

API_KEY = "sk-KgqS86pW_HcFcVpinxkbMyUHnpBP7J80e8X9wI7HAFNxD"
BASE_URL = "https://apis.viggle.ai/v1"
HEADERS = {"Authorization": f"Bearer {API_KEY}"}

def check_motion(motion_id):
    url = f"{BASE_URL}/motions/{motion_id}"
    req = urllib.request.Request(url, headers=HEADERS)
    with urllib.request.urlopen(req) as resp:
        return json.loads(resp.read().decode('utf-8'))

def export_motion(motion_id):
    url = f"{BASE_URL}/motions/{motion_id}/export?download_type=glb"
    req = urllib.request.Request(url, headers=HEADERS)
    with urllib.request.urlopen(req) as resp:
        return json.loads(resp.read().decode('utf-8'))

if __name__ == "__main__":
    motion_id = "mot_motiongen_51293cb1f6bfd4c9"
    for i in range(12):
        res = check_motion(motion_id)
        print(f"[{i*5}s] Status: {res.get('status')}, GLB status: {res.get('glb', {}).get('status')}, Progress: {res.get('progress')}")
        if res.get('status') == 'ready' or res.get('glb', {}).get('status') == 'ready':
            print("Ready! Exporting...")
            export_res = export_motion(motion_id)
            print("Export:", json.dumps(export_res, indent=2))
            break
        time.sleep(5)
