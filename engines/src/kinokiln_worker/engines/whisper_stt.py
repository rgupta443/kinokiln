"""Whisper large-v3-turbo (OpenAI, MIT) transcription on MLX via mlx-audio: text, language
and segment and word timings for any audio file or video soundtrack.

Used to check generated speech (Claude cannot listen) and, later, for captions.

Manifest ``[whisper]`` table:
    repo = "mlx-community/whisper-large-v3-turbo-asr-fp16"
"""

from __future__ import annotations

import json
import time
from pathlib import Path
from typing import Any

from kinokiln_worker.audio import to_wav, wav_duration
from kinokiln_worker.base import Engine, Input, LoadContext, Output, RunContext
from kinokiln_worker.download import is_complete, models_dir, pull_repos


class WhisperEngine(Engine):
    def __init__(self, manifest: dict[str, Any]) -> None:
        super().__init__(manifest)
        self.repo: str = manifest.get("whisper", {})["repo"]
        self.model = None

    @property
    def folder(self) -> Path:
        return models_dir("whisper", self.repo.split("/")[-1])

    def load(self, ctx: LoadContext) -> None:
        if is_complete(self.folder):
            self._open()

    def _open(self) -> None:
        from mlx_audio.stt.utils import load_model

        self.model = load_model(str(self.folder))

    def run(self, task: str, params: dict[str, Any], inputs: list[Input], ctx: RunContext) -> list[Output]:
        if task == "pull":
            expected = sum(float(w.get("size_gb", 0)) for w in self.manifest.get("weights", []))
            pull_repos(ctx, [(self.repo, self.folder, None)], expected)
            self._open()
            return []
        if task != "transcribe":
            raise ValueError(f"{self.id} cannot do {task!r}")
        if self.model is None:
            if not is_complete(self.folder):
                raise RuntimeError(f"{self.id} is not installed; run engines_pull first")
            self._open()
        src = self.first_input(inputs, "init")
        if src is None:
            raise ValueError("transcription needs an audio or video file")

        ctx.progress(0.05, 1.0, "decoding audio")
        wav = to_wav(src.path, ctx.output_path("input.wav"), 16000)
        duration = wav_duration(wav)
        ctx.progress(0.15, 1.0, f"transcribing {duration:.0f} s")
        started = time.monotonic()
        kwargs: dict[str, Any] = {"word_timestamps": True}
        if params.get("language"):
            kwargs["language"] = str(params["language"])
        r = self.model.generate(str(wav), **kwargs)
        ctx.check_cancelled()
        wav.unlink(missing_ok=True)

        segments = []
        for s in r.segments or []:
            seg = {"start": round(float(s["start"]), 2), "end": round(float(s["end"]), 2),
                   "text": str(s["text"]).strip()}
            words = [{"word": str(w["word"]).strip(), "start": round(float(w["start"]), 2),
                      "end": round(float(w["end"]), 2)} for w in s.get("words") or []]
            if words:
                seg["words"] = words
            segments.append(seg)
        result = {
            "text": str(r.text).strip(),
            "language": getattr(r, "language", None),
            "duration_s": round(duration, 2),
            "segments": segments,
        }
        out = ctx.output_path("transcript.json")
        out.write_text(json.dumps(result, ensure_ascii=False))
        ctx.progress(0.99, 1.0, "saving")
        return [Output(out, {"engine": self.id, "transcribe_s": round(time.monotonic() - started, 1)})]
