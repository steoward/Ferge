"""Generate the mission's sound effects as 16-bit mono WAV files.

Everything here is synthesised from first principles with the standard library,
so the repository ships a complete soundtrack without a single third-party or
game-derived audio file. The engine's audio backend (``winmm`` ``PlaySoundW``)
plays these directly.

Each effect is a short deterministic recipe of noise bursts, damped sine tones
and envelopes. Randomness is seeded per effect so rebuilding produces identical
bytes and the ``--check`` stamp in ``build_assets.py`` stays stable.
"""

from __future__ import annotations

import math
import random
import struct
import wave
from pathlib import Path

RATE = 22050


def _write(path: Path, samples: list[float]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    clipped = [max(-1.0, min(1.0, s)) for s in samples]
    with wave.open(str(path), "wb") as fh:
        fh.setnchannels(1)
        fh.setsampwidth(2)
        fh.setframerate(RATE)
        fh.writeframes(struct.pack(f"<{len(clipped)}h", *(int(s * 32000) for s in clipped)))


def _env(t: float, attack: float, decay: float) -> float:
    if t < attack:
        return t / attack if attack > 0 else 1.0
    return math.exp(-(t - attack) / decay)


def pistol() -> list[float]:
    rng = random.Random(11)
    n = int(RATE * 0.30)
    out = []
    for i in range(n):
        t = i / RATE
        noise = rng.uniform(-1.0, 1.0)
        body = math.sin(2 * math.pi * (180 - 120 * t) * t)
        out.append((noise * 0.55 + body * 0.45) * _env(t, 0.001, 0.055))
    return out


def rifle() -> list[float]:
    rng = random.Random(23)
    n = int(RATE * 0.42)
    out = []
    for i in range(n):
        t = i / RATE
        noise = rng.uniform(-1.0, 1.0)
        crack = math.sin(2 * math.pi * (420 - 300 * t) * t)
        out.append((noise * 0.62 + crack * 0.38) * _env(t, 0.0005, 0.075))
    return out


def explosion() -> list[float]:
    rng = random.Random(37)
    n = int(RATE * 2.2)
    out = []
    for i in range(n):
        t = i / RATE
        noise = rng.uniform(-1.0, 1.0)
        # Low-frequency thump that sweeps down as the blast expands.
        thump = math.sin(2 * math.pi * (90 - 55 * min(t, 1.0)) * t)
        crackle = 1.0 if rng.random() < 0.02 else 0.0
        out.append((noise * 0.5 + thump * 0.5 + crackle * 0.3) * _env(t, 0.004, 0.55))
    return out


def siren() -> list[float]:
    """Two-second loop: a rising and falling wail."""
    n = int(RATE * 2.0)
    out = []
    for i in range(n):
        t = i / RATE
        f = 700 + 420 * math.sin(2 * math.pi * 0.5 * t)
        # Square-ish tone through a soft clip, with a gentle tremolo.
        s = math.sin(2 * math.pi * f * t)
        s = math.tanh(s * 2.2)
        out.append(s * 0.42 * (0.75 + 0.25 * math.sin(2 * math.pi * 3.0 * t)))
    return out


def wind() -> list[float]:
    """Four-second loop of filtered noise with slow gusts."""
    rng = random.Random(53)
    n = int(RATE * 4.0)
    out = []
    low = 0.0
    for i in range(n):
        t = i / RATE
        low = low * 0.92 + rng.uniform(-1.0, 1.0) * 0.08
        gust = 0.55 + 0.45 * math.sin(2 * math.pi * 0.25 * t)
        out.append(low * gust * 2.4)
    # Cross-fade the ends so looping does not click.
    fade = int(RATE * 0.25)
    for i in range(fade):
        g = i / fade
        out[i] *= g
        out[-1 - i] *= g
    return out


def cash() -> list[float]:
    """Paper rustle plus a bright metallic tick."""
    rng = random.Random(71)
    n = int(RATE * 0.45)
    out = []
    for i in range(n):
        t = i / RATE
        noise = rng.uniform(-1.0, 1.0) * 0.5
        tick = math.sin(2 * math.pi * 2400 * t) * 0.5
        out.append((noise + tick) * _env(t, 0.01, 0.12))
    return out


def impact() -> list[float]:
    """Metal-on-metal crash for the train collision."""
    rng = random.Random(89)
    n = int(RATE * 1.6)
    out = []
    for i in range(n):
        t = i / RATE
        noise = rng.uniform(-1.0, 1.0)
        ring = math.sin(2 * math.pi * 310 * t) + 0.5 * math.sin(2 * math.pi * 780 * t)
        out.append((noise * 0.45 + ring * 0.55) * _env(t, 0.002, 0.35))
    return out


def train_horn() -> list[float]:
    n = int(RATE * 1.8)
    out = []
    for i in range(n):
        t = i / RATE
        s = (
            math.sin(2 * math.pi * 233 * t)
            + math.sin(2 * math.pi * 311 * t) * 0.8
            + math.sin(2 * math.pi * 466 * t) * 0.4
        )
        out.append(math.tanh(s * 1.4) * 0.4 * _env(t, 0.08, 0.9))
    return out


def alarm() -> list[float]:
    """Two-second loop: the bank's vault alarm, a harsh two-tone chirp."""
    n = int(RATE * 2.0)
    out = []
    for i in range(n):
        t = i / RATE
        f = 1040.0 if (t % 0.5) < 0.25 else 780.0
        s = math.tanh(math.sin(2 * math.pi * f * t) * 3.0)
        # Soft gate so the tone changes do not click.
        gate = min(1.0, min(t % 0.5, 0.25 - (t % 0.5) % 0.25) * 80.0)
        out.append(s * 0.30 * max(0.0, gate))
    fade = int(RATE * 0.05)
    for i in range(fade):
        g = i / fade
        out[i] *= g
        out[-1 - i] *= g
    return out


def train_crash() -> list[float]:
    """The finale: a long, low, grinding collision."""
    rng = random.Random(97)
    n = int(RATE * 3.0)
    out = []
    for i in range(n):
        t = i / RATE
        noise = rng.uniform(-1.0, 1.0)
        # Grinding scrape: noise amplitude-modulated by a slow wobble.
        scrape = noise * (0.5 + 0.5 * math.sin(2 * math.pi * 7.0 * t))
        boom = math.sin(2 * math.pi * (65 - 30 * min(t, 1.5)) * t)
        metal = math.sin(2 * math.pi * 190 * t) * math.exp(-t * 2.0)
        out.append((scrape * 0.42 + boom * 0.42 + metal * 0.16) * _env(t, 0.005, 0.9))
    return out


#: Output file name -> generator.
EFFECTS = {
    "pistol.wav": pistol,
    "rifle.wav": rifle,
    "explosion.wav": explosion,
    "alarm.wav": alarm,
    "siren.wav": siren,
    "wind.wav": wind,
    "cash.wav": cash,
    "impact.wav": impact,
    "train_horn.wav": train_horn,
    "train_crash.wav": train_crash,
}


def generate_all(out_dir: Path) -> int:
    out_dir.mkdir(parents=True, exist_ok=True)
    written = 0
    for name, fn in EFFECTS.items():
        path = out_dir / name
        _write(path, fn())
        written += 1
        print(f"[sfx] {path} ({path.stat().st_size // 1024} KiB)")
    return written


if __name__ == "__main__":
    import argparse

    ap = argparse.ArgumentParser(description="Generate the prologue's procedural WAV effects")
    ap.add_argument("--out-dir", default="prologue/assets/audio")
    args = ap.parse_args()
    n = generate_all(Path(args.out_dir))
    print(f"[gen_sfx] {n} effects written")
