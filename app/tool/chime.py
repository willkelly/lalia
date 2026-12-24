#!/usr/bin/env python3
"""Write sounds/message.wav: two soft sine tones, made here and nowhere else.

Run it from app/ after a change; the same input gives the same bytes. The
Linux runner (linux/runner/notify.cc) relies on this format: 48 kHz, mono,
16 bit, with a header of 44 bytes.
"""
import math
import struct
import wave

RATE = 48000
LENGTH = 0.42
PEAK = 0.12  # About 18 dB below full scale.
TONES = [(0.0, 587.33), (0.11, 880.0)]  # Start in seconds, pitch in Hz.


def level(t):
    if t < 0:
        return 0.0
    return min(t / 0.008, 1.0) * math.exp(-t * 11)


def sample(n):
    t = n / RATE
    fade = min((LENGTH - t) / 0.03, 1.0)
    total = sum(
        level(t - start) * math.sin(2 * math.pi * pitch * (t - start))
        for start, pitch in TONES
    )
    return round(32767 * PEAK * fade * total)


with wave.open("sounds/message.wav", "wb") as out:
    out.setnchannels(1)
    out.setsampwidth(2)
    out.setframerate(RATE)
    count = round(RATE * LENGTH)
    out.writeframes(struct.pack(f"<{count}h", *map(sample, range(count))))
