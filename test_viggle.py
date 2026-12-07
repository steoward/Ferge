import urllib.request
import json

API_KEY = "sk-KgqS86pW_HcFcVpinxkbMyUHnpBP7J80e8X9wI7HAFNxD"
HEADERS = {
    "Authorization": f"Bearer {API_KEY}",
    "Content-Type": "application/json"
}

def check_endpoint(url):
    print(f"Testing {url}...")
    req = urllib.request.Request(url, headers=HEADERS)
    try:
        with urllib.request.urlopen(req) as resp:
            print("Status:", resp.status)
            body = resp.read().decode('utf-8')
            print("Response:", body[:500])
            return json.loads(body)
    except urllib.error.HTTPError as e:
        print(f"HTTPError {e.code}:", e.read().decode('utf-8'))
    except Exception as e:
        print("Error:", e)

if __name__ == "__main__":
    check_endpoint("https://apis.viggle.ai/v1/motions")
    check_endpoint("https://apis.viggle.ai/v1/characters")
