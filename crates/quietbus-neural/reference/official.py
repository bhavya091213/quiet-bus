"""Runs the official DPDFNet streaming code, to check the Rust version against it.

Usage: python official.py <DPDFNet>/package/src <file.onnx> <input> <output>
Samples are raw 48 kHz mono 32-bit floats. With `test` as the input it uses the
signal of `tests/models.rs` and writes 0.7 to 0.8 seconds of the result.
Needs numpy, librosa, onnxruntime and filelock.
"""
import sys

import numpy as np

HOP, SECOND = 480, 48_000


def test_signal():
    t = np.arange(SECOND) / SECOND
    turn = 2 * np.pi * t
    pitch = 120.0 * (1.0 + 0.3 * np.sin(0.7 * turn))
    phase = 120.0 * turn - 120.0 * (
        0.3 / 0.7 * np.cos(0.7 * turn) + 0.02 / 5.0 * np.cos(5.0 * turn)
    )
    vowels = (
        (500.0 + 250.0 * np.sin(1.3 * turn), 120.0, 1.0),
        (1500.0 + 600.0 * np.sin(0.9 * turn + 1.0), 160.0, 0.6),
        (2600.0, 220.0, 0.35),
    )
    buzz = np.zeros(SECOND)
    for h in range(1, 40):
        shape = sum(g * np.exp(-(((h * pitch - hz) / w) ** 2)) for hz, w, g in vowels)
        buzz += np.sin(phase * h) / np.sqrt(h) * (shape + 0.01)
    voice = (buzz * 0.12 * np.sqrt(np.maximum(np.sin(3.0 * turn), 0.0))).astype(np.float32)
    seed, noise = 1, np.zeros(SECOND, np.float32)
    for n in range(SECOND):
        seed = (seed * 1_664_525 + 1_013_904_223) % 2**32
        noise[n] = (np.float32(seed) / np.float32(2**32) - np.float32(0.5)) * np.float32(0.06)
    return voice + noise


package, onnx, source, target = sys.argv[1:]
sys.path.insert(0, package)
from dpdfnet.stream import StreamEnhancer  # noqa: E402

audio = test_signal() if source == "test" else np.fromfile(source, "<f4")
enhancer = StreamEnhancer(model="dpdfnet2_48khz_hr", onnx_path=onnx)
# A device stream starts from silence, so its first window is half empty.
whole = np.concatenate([np.zeros(HOP, np.float32), audio[: len(audio) // HOP * HOP]])
cleaned = enhancer.process(whole)
if source == "test":
    cleaned = cleaned[SECOND * 7 // 10 : SECOND * 8 // 10]
cleaned.astype("<f4").tofile(target)
