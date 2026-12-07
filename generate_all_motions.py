import urllib.request
import json
import time
import os

API_KEY = "sk-KgqS86pW_HcFcVpinxkbMyUHnpBP7J80e8X9wI7HAFNxD"
BASE_URL = "https://apis.viggle.ai/v1"
HEADERS = {
    "Authorization": f"Bearer {API_KEY}",
    "Content-Type": "application/json"
}

MOTIONS = [
    {
        "name": "trevor_combat_advance",
        "text": "an aggressive bank robber holding an assault rifle advancing forward cautiously and scanning the room",
        "duration_seconds": 4,
    },
    {
        "name": "brad_snow_march",
        "text": "a bank robber with heavy winter clothes holding a carbine walking steadily forward through snow",
        "duration_seconds": 4,
    },
    {
        "name": "guard_hostage_reaction",
        "text": "a security guard raising both hands in terror surrendering nervously and trembling",
        "duration_seconds": 4,
    },
    {
        "name": "trooper_shoot_stance",
        "text": "a police officer standing in combat stance firing a handgun with visible two-handed recoil",
        "duration_seconds": 4,
    },
    {
        "name": "michael_snow_sprint",
        "text": "an athletic man in a heavy winter parka sprinting aggressively forward through snow",
        "duration_seconds": 4,
    }
]

def submit_motion(m):
    url = f"{BASE_URL}/motions"
    payload = {
        "text": m["text"],
        "duration_seconds": m["duration_seconds"],
        "guidance_scale": 7.5,
        "smooth": True,
        "name": m["name"]
    }
    req = urllib.request.Request(url, data=json.dumps(payload).encode('utf-8'), headers=HEADERS, method="POST")
    try:
        with urllib.request.urlopen(req) as resp:
            data = json.loads(resp.read().decode('utf-8'))
            print(f"Submitted {m['name']} -> ID: {data.get('id')}")
            return data.get('id')
    except Exception as e:
        print(f"Error submitting {m['name']}: {e}")
        return None

def check_motion(motion_id):
    url = f"{BASE_URL}/motions/{motion_id}"
    req = urllib.request.Request(url, headers={"Authorization": f"Bearer {API_KEY}"})
    try:
        with urllib.request.urlopen(req) as resp:
            return json.loads(resp.read().decode('utf-8'))
    except Exception as e:
        return {"status": "error", "error": str(e)}

def export_motion(motion_id):
    url = f"{BASE_URL}/motions/{motion_id}/export?download_type=glb"
    req = urllib.request.Request(url, headers={"Authorization": f"Bearer {API_KEY}"})
    try:
        with urllib.request.urlopen(req) as resp:
            return json.loads(resp.read().decode('utf-8'))
    except Exception as e:
        return None

def run_batch():
    os.makedirs("game/assets/animations", exist_ok=True)
    active = {}
    for m in MOTIONS:
        mid = submit_motion(m)
        if mid:
            active[m["name"]] = mid
        time.sleep(1) # respectful spacing
        
    print(f"\nAll {len(active)} motions submitted. Monitoring processing...")
    
    completed = set()
    start_time = time.time()
    
    while len(completed) < len(active) and (time.time() - start_time) < 180:
        for name, mid in active.items():
            if name in completed:
                continue
            st = check_motion(mid)
            status = st.get('status')
            glb_status = st.get('glb', {}).get('status') if isinstance(st.get('glb'), dict) else None
            
            if status == 'ready' or glb_status == 'ready':
                print(f"[{name}] is READY! Exporting GLB...")
                exp = export_motion(mid)
                if exp and exp.get('mixamo_url'):
                    url = exp['mixamo_url']
                    out_file = f"game/assets/animations/{name}.glb"
                    urllib.request.urlretrieve(url, out_file)
                    print(f"  -> Saved {out_file} ({os.path.getsize(out_file)} bytes)")
                    completed.add(name)
                elif exp and exp.get('metahuman_url'):
                    url = exp['metahuman_url']
                    out_file = f"game/assets/animations/{name}.glb"
                    urllib.request.urlretrieve(url, out_file)
                    print(f"  -> Saved {out_file} ({os.path.getsize(out_file)} bytes)")
                    completed.add(name)
            elif status == 'failed':
                print(f"[{name}] FAILED: {st.get('error')}")
                completed.add(name)
            else:
                print(f"[{name}] status: {status} (glb: {glb_status})")
        
        if len(completed) < len(active):
            time.sleep(6)
            
    print(f"\nFinished! Downloaded {len(completed)} / {len(active)} motions.")

if __name__ == "__main__":
    run_batch()
