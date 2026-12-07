import urllib.request
import os

mixamo_url = "https://storage.googleapis.com/viggle/3d-editor-assets/text2motion/motiongen_51293cb1f6bfd4c9/mixamo.glb?Expires=1792924336&GoogleAccessId=sam2-api-reader%40viggle-website.iam.gserviceaccount.com&Signature=Fo7DZXrvbfKVNfvV9O%2Bpp9fdpWpQFhmTeW1B1yQ2GU1eKGKNPK2KRK7aohnimZQ%2Bvic2ZqYyFhOtcJjG2dosTjSiDmXjuGICbLc9XstXie%2Bc8jeqBE%2Fen6yKbvuum2hLxoExMJ7XkOYdXLr1jJB%2FAhVq0m1G2P4hIHGc2Tbu65tUlXOI6qfrUEQXTqQkxSzz9vYzyxcofT6fod1gECb07qtRfzGIs9tSipO2zGR2Vrb1O2m5Nw3l2LU0SGPv%2FuPBkDBBiimRtpn%2BOfmxuzgpUwC%2B0Niv83pvXdmYILl8vHibH%2FyCQJx8fpj0zVUqq2PiTUNz2eSIiyTaZxFJ5Qq%2BEg%3D%3D"

os.makedirs("game/assets/animations", exist_ok=True)
out_path = "game/assets/animations/michael_walk_mixamo.glb"
print(f"Downloading GLB from Viggle to {out_path}...")
urllib.request.urlretrieve(mixamo_url, out_path)
print(f"Downloaded: {os.path.getsize(out_path)} bytes")

import trimesh
scene = trimesh.load(out_path)
print("Scene:", scene)
if hasattr(scene, 'geometry'):
    print("Geometries:", len(scene.geometry))
    for name, geom in scene.geometry.items():
        print(f"  Geom '{name}': {len(geom.vertices)} vertices, {len(geom.faces)} faces")
