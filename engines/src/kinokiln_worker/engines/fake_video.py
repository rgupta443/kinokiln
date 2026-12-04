"""A model-free video engine for tests: animates a test pattern (or a slow push-in on the
start image) with stepped progress, optionally with a test tone, encoded like a real
engine's output. Exercises video jobs end to end without any weights."""

from __future__ import annotations

import math
import time
from typing import Any

from PIL import Image, ImageDraw, ImageFont, ImageOps

from kinokiln_worker.base import Engine, Input, Output, RunContext
from kinokiln_worker.engines.fake import FakeEngine
from kinokiln_worker.video import VideoWriter, start_frame, write_wav


class FakeVideoEngine(Engine):
    def run(self, task: str, params: dict[str, Any], inputs: list[Input], ctx: RunContext) -> list[Output]:
        if task not in ("t2v", "i2v", "lipsync"):
            raise ValueError(f"fake-video cannot do {task!r}")
        if params.get("fail"):
            raise RuntimeError("fake failure requested")
        if task == "lipsync":
            return [self._lipsync(params, inputs, ctx)]
        width, height = int(params["width"]), int(params["height"])
        fps = float(params.get("fps", 24))
        frames = int(params["frames"])
        steps = int(params.get("steps", 4))
        delay = float(params.get("step_delay", 0.0))
        seed = int(params.get("seed", 0))

        for step in range(1, steps + 1):
            ctx.progress(step, steps + 1, f"denoise {step}/{steps}")
            time.sleep(delay)

        if task == "i2v":
            init = self.first_input(inputs, "init")
            if init is None:
                raise ValueError("i2v needs a start image")
            still = start_frame(init.path, ctx.out_dir)
            base = ImageOps.fit(ImageOps.exif_transpose(Image.open(still)).convert("RGB"), (width, height))
        else:
            base = FakeEngine._pattern(width, height, seed)

        audio = None
        soundtrack = self.first_input(inputs, "soundtrack")
        if soundtrack is not None:
            # Stand-in for a clip made to the audio: the stretch it covers, as its sound.
            import subprocess

            audio = ctx.output_path("soundtrack.wav")
            start = float(params.get("soundtrack_in_s", 0.0))
            subprocess.run(["ffmpeg", "-v", "error", "-y", "-ss", f"{start:.3f}", "-t", f"{frames / fps:.3f}",
                            "-i", str(soundtrack.path), "-vn", "-ac", "1", "-ar", "48000", str(audio)], check=True)
        elif params.get("audio"):
            import numpy as np

            sr = 48000
            t = np.arange(int(sr * frames / fps)) / sr
            audio = ctx.output_path("tone.wav")
            write_wav(audio, 0.2 * np.sin(2 * math.pi * 440 * t), sr)

        out = ctx.output_path(f"{task}-{seed}.mp4")
        font = ImageFont.load_default(size=max(12, width // 30))
        with VideoWriter(out, width, height, fps, audio=audio) as w:
            for i in range(frames):
                if i % 8 == 0:
                    ctx.progress(steps + i / frames, steps + 1, f"encoding frame {i + 1}/{frames}")
                # Slow push-in so motion is visible between contact-sheet frames.
                z = 1.0 + 0.15 * i / max(frames - 1, 1)
                cw, ch = int(width / z), int(height / z)
                x, y = (width - cw) // 2, (height - ch) // 2
                frame = base.crop((x, y, x + cw, y + ch)).resize((width, height))
                draw = ImageDraw.Draw(frame)
                draw.text((10, 10), f"{task} seed {seed}  frame {i + 1}/{frames}", fill=(255, 255, 255),
                          font=font, stroke_width=2, stroke_fill=(0, 0, 0))
                w.write(frame)
        if audio is not None:
            audio.unlink(missing_ok=True)
        meta = {"seed": seed, "frames": frames, "fps": fps, "encoder": w.encoder}
        if soundtrack is not None:
            meta["soundtrack_in_s"] = params.get("soundtrack_in_s", 0.0)
            meta["soundtrack_out_s"] = params.get("soundtrack_out_s")
        return [Output(out, meta)]

    def _lipsync(self, params: dict[str, Any], inputs: list[Input], ctx: RunContext) -> Output:
        """Stand-in for lip-sync: the video (looped if short) at the requested size and
        rate, with the stretch of audio it was asked to say as its sound."""
        import subprocess

        video, audio = self.first_input(inputs, "init"), self.first_input(inputs, "soundtrack")
        if video is None or audio is None:
            raise ValueError("lip-sync needs a video and the audio to say")
        width, height = int(params["width"]), int(params["height"])
        fps, frames = float(params["fps"]), int(params["frames"])
        start = float(params.get("audio_in_s", 0.0))
        ctx.progress(0.5, 1.0, "lip-sync")
        out = ctx.output_path(f"lipsync-{video.path.stem}.mp4")
        subprocess.run([
            "ffmpeg", "-v", "error", "-y", "-stream_loop", "-1", "-i", str(video.path),
            "-ss", f"{start:.3f}", "-i", str(audio.path),
            "-map", "0:v", "-map", "1:a", "-vf", f"fps={fps:g},scale={width}:{height}",
            "-frames:v", str(frames), "-t", f"{frames / fps:.3f}",
            "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", str(out),
        ], check=True)
        return Output(out, {"fps": fps, "frames": frames, "audio_in_s": start,
                            "audio_out_s": params.get("audio_out_s")})
