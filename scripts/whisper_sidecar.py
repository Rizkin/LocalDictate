"""LocalDictate Whisper sidecar. One JSON object per line on stdin and stdout.

  {"cmd": "load", "model_dir": "...", "device": "auto"}  ->  {"ready": true, "device": "cuda"}
  {"cmd": "transcribe", "wav": "x.wav"}                    ->  {"text": "..."}
  {"cmd": "quit"}

The wav is 16 kHz mono 16-bit PCM. Anything that is not a JSON line goes to stderr.
"""
import importlib.util
import json
import os
import sys
import wave

import numpy as np

_real_stdout = sys.stdout
sys.stdout = sys.stderr


def reply(obj):
    _real_stdout.write(json.dumps(obj) + "\n")
    _real_stdout.flush()


def add_cuda_dlls():
    """ctranslate2 needs cublas/cudnn. torch bundles them; find its lib dir without importing it."""
    spec = importlib.util.find_spec("torch")
    if spec and spec.submodule_search_locations:
        lib = os.path.join(list(spec.submodule_search_locations)[0], "lib")
        if os.path.isdir(lib):
            os.environ["PATH"] = lib + os.pathsep + os.environ["PATH"]
            os.add_dll_directory(lib)


def load(model_dir, device):
    from faster_whisper import WhisperModel

    if device in ("auto", "cuda"):
        try:
            add_cuda_dlls()
            m = WhisperModel(model_dir, device="cuda", compute_type="int8_float16")
            return m, "cuda"
        except Exception as exc:
            print(f"cuda load failed, using cpu: {exc}", file=sys.stderr)
    return WhisperModel(model_dir, device="cpu", compute_type="int8", cpu_threads=8), "cpu"


def read_wav(path):
    with wave.open(path, "rb") as w:
        if w.getframerate() != 16000 or w.getnchannels() != 1 or w.getsampwidth() != 2:
            raise ValueError("expected 16 kHz mono 16-bit PCM")
        raw = w.readframes(w.getnframes())
    return np.frombuffer(raw, dtype=np.int16).astype(np.float32) / 32768.0


def main():
    model = None
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        try:
            msg = json.loads(line)
            cmd = msg.get("cmd")
            if cmd == "load":
                model, device = load(msg["model_dir"], msg.get("device", "auto"))
                reply({"ready": True, "device": device})
            elif cmd == "transcribe":
                if model is None:
                    raise RuntimeError("model not loaded")
                audio = read_wav(msg["wav"])
                segs, _ = model.transcribe(
                    audio, language="en", beam_size=1, vad_filter=True, condition_on_previous_text=False
                )
                reply({"text": " ".join(s.text.strip() for s in segs).strip()})
            elif cmd == "quit":
                return
            else:
                reply({"error": f"unknown cmd {cmd!r}"})
        except Exception as exc:
            reply({"error": f"{type(exc).__name__}: {exc}"})


if __name__ == "__main__":
    main()
