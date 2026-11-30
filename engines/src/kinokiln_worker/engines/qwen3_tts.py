"""Qwen3-TTS 1.7B (Alibaba, Apache-2.0) speech on MLX via mlx-audio, in three modes that
each use their own checkpoint:

- ``preset``: one of the CustomVoice model's speakers, with an optional ``delivery``
  instruction ("excited, fast-paced", "whispering").
- ``design``: the VoiceDesign model invents a voice from ``voice_description``.
- ``clone``: the Base model copies the voice in a short sample (input role ``voice``),
  more faithfully when ``voice_sample_text`` (what the sample says) is given.

Only one checkpoint is held at a time; switching modes swaps it (a few seconds).

Manifest ``[qwen3_tts]`` table:
    preset = "mlx-community/Qwen3-TTS-12Hz-1.7B-CustomVoice-8bit"
    design = "mlx-community/Qwen3-TTS-12Hz-1.7B-VoiceDesign-8bit"
    clone  = "mlx-community/Qwen3-TTS-12Hz-1.7B-Base-8bit"
"""

from __future__ import annotations

import time
from pathlib import Path
from typing import Any

from kinokiln_worker.audio import to_wav, write_pcm16
from kinokiln_worker.base import Engine, Input, Output, RunContext
from kinokiln_worker.download import is_complete, models_dir, pull_repos

MODES = ("preset", "design", "clone")
# Rough speaking rate, only for the progress bar (generation length is not known ahead).
CHARS_PER_SECOND = 15.0


class Qwen3TtsEngine(Engine):
    def __init__(self, manifest: dict[str, Any]) -> None:
        super().__init__(manifest)
        cfg = manifest.get("qwen3_tts", {})
        self.repos: dict[str, str] = {m: cfg[m] for m in MODES}
        self.model = None
        self.loaded_mode: str | None = None

    def folder(self, mode: str) -> Path:
        return models_dir("qwen3-tts", self.repos[mode].split("/")[-1])

    def _model(self, mode: str, ctx: RunContext):
        if self.loaded_mode == mode and self.model is not None:
            return self.model
        if not is_complete(self.folder(mode)):
            raise RuntimeError(f"{self.id} is not installed; run engines_pull first")
        self.model = None
        import mlx.core as mx
        from mlx_audio.tts.utils import load_model

        mx.clear_cache()
        ctx.progress(0.02, 1.0, f"loading the {mode} voice model")
        self.model = load_model(str(self.folder(mode)))
        self.loaded_mode = mode
        return self.model

    def pull(self, ctx: RunContext) -> list[Output]:
        expected = sum(float(w.get("size_gb", 0)) for w in self.manifest.get("weights", []))
        pull_repos(ctx, [(self.repos[m], self.folder(m), None) for m in MODES], expected)
        return []

    def run(self, task: str, params: dict[str, Any], inputs: list[Input], ctx: RunContext) -> list[Output]:
        if task == "pull":
            return self.pull(ctx)
        if task != "tts":
            raise ValueError(f"{self.id} cannot do {task!r}")
        import mlx.core as mx
        import numpy as np

        mode = params.get("mode", "preset")
        if mode not in MODES:
            raise ValueError(f"unknown speech mode {mode!r}")
        text = str(params["text"]).strip()
        seed = int(params.get("seed", 0))
        language = str(params.get("language") or "auto").lower()

        kwargs: dict[str, Any] = {"lang_code": language}
        for k in ("temperature", "top_p", "top_k", "repetition_penalty"):
            if params.get(k) is not None:
                kwargs[k] = params[k]
        if mode == "preset":
            kwargs["voice"] = params["voice"]
            if params.get("delivery"):
                kwargs["instruct"] = str(params["delivery"])
        elif mode == "design":
            desc = str(params["voice_description"])
            if params.get("delivery"):
                desc = f"{desc.rstrip('. ')}. {params['delivery']}"
            kwargs["instruct"] = desc
        else:
            sample = self.first_input(inputs, "voice")
            if sample is None:
                raise ValueError("cloning needs a voice sample")
            # Any audio or video file: decode to the model's rate first.
            ref = to_wav(sample.path, ctx.output_path("voice-sample.wav"), 24000)
            kwargs["ref_audio"] = str(ref)
            if params.get("voice_sample_text"):
                kwargs["ref_text"] = str(params["voice_sample_text"])

        model = self._model(mode, ctx)
        if mode == "preset":
            known = [s.lower() for s in (model.get_supported_speakers() or [])]
            if known and kwargs["voice"].lower() not in known:
                raise ValueError(f"unknown voice {kwargs['voice']!r}; this model has {known}")

        mx.random.seed(seed)
        expected_s = max(len(text) / CHARS_PER_SECOND, 1.0)
        chunks: list[Any] = []
        got_s = 0.0
        started = time.monotonic()
        ctx.progress(0.05, 1.0, "speaking")
        for r in model.generate(text=text, stream=True, streaming_interval=1.0, **kwargs):
            chunks.append(np.array(r.audio, dtype=np.float32))
            got_s += r.samples / model.sample_rate
            ctx.progress(min(0.05 + 0.9 * got_s / expected_s, 0.95), 1.0, f"speaking {got_s:.1f} s")
        if not chunks:
            raise RuntimeError("the model produced no audio")
        audio = np.concatenate(chunks)
        out = ctx.output_path(f"speech-{mode}-{seed}.wav")
        write_pcm16(out, audio, model.sample_rate)
        meta = {
            "seed": seed,
            "mode": mode,
            "voice": params.get("voice"),
            "language": language,
            "duration_s": round(len(audio) / model.sample_rate, 2),
            "generate_s": round(time.monotonic() - started, 1),
        }
        return [Output(out, {k: v for k, v in meta.items() if v is not None})]
