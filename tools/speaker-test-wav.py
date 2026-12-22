#!/usr/bin/env python3
import hashlib
import math
import os
import struct
import sys

RATE = 96000
TONE_HZ = 1000
PERIOD = RATE // TONE_HZ
LEAD = RATE // 2
BODY = 2 * RATE
FADE = RATE // 20
SILENCE_FRAMES = 5 * RATE


def peak_for(db):
    return round(32768 * 10 ** (db / 20))


def tone_samples(db):
    peak = peak_for(db)
    out = [0] * LEAD
    for n in range(BODY):
        env = 1.0
        if n < FADE:
            env = 0.5 * (1 - math.cos(math.pi * n / FADE))
        elif n >= BODY - FADE:
            env = 0.5 * (1 - math.cos(math.pi * (BODY - 1 - n) / FADE))
        value = round(peak * env * math.sin(2 * math.pi * (n % PERIOD) / PERIOD))
        out.append(max(-peak, min(peak, value)))
    out.extend([0] * LEAD)
    return out


def wav_bytes(left, right):
    frames = len(left)
    data = bytearray()
    for i in range(frames):
        data += struct.pack("<hh", left[i], right[i])
    header = b"RIFF" + struct.pack("<I", 36 + len(data)) + b"WAVE"
    header += b"fmt " + struct.pack("<IHHIIHH", 16, 1, 2, RATE, RATE * 4, 4, 16)
    header += b"data" + struct.pack("<I", len(data))
    return header + bytes(data)


def build_files():
    zeros = [0] * SILENCE_FRAMES
    t48 = tone_samples(-48)
    t36 = tone_samples(-36)
    z36 = [0] * len(t36)
    return {
        "silence.wav": wav_bytes(zeros, zeros),
        "tone-48.wav": wav_bytes(t48, t48),
        "tone-36.wav": wav_bytes(t36, t36),
        "left-36.wav": wav_bytes(t36, z36),
        "right-36.wav": wav_bytes(z36, t36),
    }


def main(argv):
    if len(argv) != 2:
        print("usage: speaker-test-wav.py OUTDIR", file=sys.stderr)
        return 1
    outdir = argv[1]
    if os.path.exists(outdir) or os.path.islink(outdir):
        print("refuse: %s already exists" % outdir, file=sys.stderr)
        return 1
    files = build_files()
    os.makedirs(outdir)
    lines = []
    for name in sorted(files):
        with open(os.path.join(outdir, name), "xb") as handle:
            handle.write(files[name])
        lines.append("%s  %s\n" % (hashlib.sha256(files[name]).hexdigest(), name))
    with open(os.path.join(outdir, "SHA256SUMS"), "x") as handle:
        handle.write("".join(lines))
    sys.stdout.write("".join(lines))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
