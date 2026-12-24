#!/usr/bin/env python3
"""Makes the notification sounds, notification.oga and critical.oga, next to this file.

They're made from nothing but the notes below, so they're under bento's own licence. Run it after
changing one; it needs ffmpeg with libvorbis.
"""

import array
import math
import pathlib
import subprocess

RATE = 48000

# Each partial of a note, as on a small mallet: its frequency times the note's, how loud it is, and
# how many seconds it takes to fade to 1/e. The higher ones go sooner, which is what sounds struck.
SOFT = [(1.0, 1.0, 0.16), (2.0, 0.22, 0.09), (4.0, 0.12, 0.035)]
BRIGHT = [(1.0, 1.0, 0.13), (2.0, 0.45, 0.10), (3.0, 0.28, 0.07), (4.0, 0.16, 0.04)]

E5, A5, B5, E6 = 659.26, 880.0, 987.77, 1318.51

# Each sound: its loudest sample, its length in seconds, its partials, and its notes as when each
# starts, its frequency and how loud it is.
SOUNDS = {
    # Two notes going up, soft and over in a moment.
    "notification": (0.20, 0.85, SOFT, [(0.0, E5, 0.8), (0.11, B5, 1.0)]),
    # Two notes going down, higher, louder, struck harder and said twice, so that it's told apart
    # without looking.
    "critical": (
        0.36,
        1.15,
        BRIGHT,
        [(0.0, E6, 1.0), (0.11, A5, 0.9), (0.34, E6, 1.0), (0.45, A5, 0.9)],
    ),
}

# A note rises over this long, so that it doesn't click, and the sound's end fades over the other.
ATTACK = 0.004
RELEASE = 0.05


def samples(peak, length, partials, notes):
    out = [0.0] * int(length * RATE)
    for start, frequency, loudness in notes:
        first = int(start * RATE)
        for i in range(first, len(out)):
            t = (i - first) / RATE
            rise = min(1.0, t / ATTACK)
            for times, level, fade in partials:
                wave = math.sin(2 * math.pi * frequency * times * t)
                out[i] += loudness * level * rise * math.exp(-t / fade) * wave
    release = int(RELEASE * RATE)
    for i in range(release):
        out[len(out) - 1 - i] *= i / release
    loudest = max(abs(sample) for sample in out)
    return array.array("h", (round(32767 * peak * sample / loudest) for sample in out))


for name, sound in SOUNDS.items():
    path = pathlib.Path(__file__).parent / f"{name}.oga"
    subprocess.run(
        ["ffmpeg", "-y", "-loglevel", "error", "-f", "s16le", "-ar", str(RATE), "-ac", "1"]
        + ["-i", "-", "-c:a", "libvorbis", "-q:a", "5", "-bitexact", "-f", "ogg", str(path)],
        input=samples(*sound).tobytes(),
        check=True,
    )
