"""A model-free audio engine for tests: tones for speech and music, and a transcript built
from the file's length. Exercises audio jobs end to end without any weights."""

from __future__ import annotations

import json
import math
import time
from typing import Any

from kinokiln_worker.audio import to_wav, wav_duration, write_pcm16
from kinokiln_worker.base import Engine, Input, Output, RunContext


class FakeAudioEngine(Engine):
    def run(self, task: str, params: dict[str, Any], inputs: list[Input], ctx: RunContext) -> list[Output]:
        import numpy as np

        if params.get("fail"):
            raise RuntimeError("fake failure requested")
        delay = float(params.get("step_delay", 0.0))
        for step in range(1, 4):
            ctx.progress(step, 4, f"step {step}/3")
            time.sleep(delay)
        seed = int(params.get("seed", 0))

        if task == "transcribe":
            src = self.first_input(inputs, "init")
            wav = to_wav(src.path, ctx.output_path("in.wav"), 16000)
            d = wav_duration(wav)
            words = [{"word": f"word{i}", "start": i * 0.5, "end": i * 0.5 + 0.4} for i in range(int(d / 0.5))]
            out = ctx.output_path("transcript.json")
            out.write_text(json.dumps({
                "text": " ".join(w["word"] for w in words),
                "language": "en",
                "duration_s": round(d, 2),
                "segments": [{"start": 0.0, "end": round(d, 2), "text": "fake", "words": words}],
            }))
            return [Output(out, {})]

        sr = 24000 if task == "tts" else 44100
        if task == "tts":
            seconds = max(len(str(params["text"])) / 15.0, 0.5)
            freq = 220.0 if params.get("mode") == "preset" else 330.0
        elif task == "music":
            seconds = float(params["duration_s"])
            freq = 110.0 * (1 + seed % 4)
        else:
            raise ValueError(f"fake-audio cannot do {task!r}")
        t = np.arange(int(sr * seconds)) / sr
        tone = 0.2 * np.sin(2 * math.pi * freq * t) * (0.6 + 0.4 * np.sin(2 * math.pi * 0.5 * t))
        if task == "music":
            tone = np.stack([tone, np.roll(tone, 200)], axis=1)
        out = ctx.output_path(f"{task}-{seed}.wav")
        write_pcm16(out, tone, sr)
        return [Output(out, {"seed": seed, "duration_s": round(seconds, 2), "mode": params.get("mode")})]
