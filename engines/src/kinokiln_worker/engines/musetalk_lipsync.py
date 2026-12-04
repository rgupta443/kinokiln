"""MuseTalk 1.5 (TMElyralab, MIT) lip-sync on MLX: makes the person in an existing video
say new audio by regenerating the lower half of their face in every frame.

Per frame: Apple Vision finds the face (jaw outline and nose), the face is cropped the way
MuseTalk was trained (mouth in the lower half) to 256x256, the UNet repaints the masked
lower half from Whisper features of the audio around that frame in one step, and the new
mouth is blended back inside a feathered jaw mask. Everything else in the frame is kept.

When the audio is longer than the video, the video plays forward then backward to cover
it. Frames where no face is found are left as they are.

Manifest ``[musetalk]`` table:
    repo = "mlx-community/MuseTalk-1.5-fp16"
"""

from __future__ import annotations

import subprocess
from pathlib import Path
from typing import Any

import numpy as np

from kinokiln_worker import face as F
from kinokiln_worker.audio import to_wav
from kinokiln_worker.base import Engine, Input, LoadContext, Output, RunContext
from kinokiln_worker.download import is_complete, models_dir, pull_repos
from kinokiln_worker.video import VideoWriter, ffmpeg_path

BATCH = 8


def frame_order(source_frames: int, frames: int) -> list[int]:
    """Which source frame each output frame shows: straight through, then back and forth
    (no jump) when the output is longer than the source."""
    if source_frames <= 1:
        return [0] * frames
    period = 2 * (source_frames - 1)
    out = []
    for i in range(frames):
        j = i % period
        out.append(j if j < source_frames else period - j)
    return out


def decode_frames(src: Path, dst: Path, width: int, height: int, fps: float, frames: int) -> np.ndarray:
    """Decode up to ``frames`` frames at ``width``x``height`` and ``fps`` into a raw file,
    memory-mapped (long clips do not have to fit in memory)."""
    cmd = [ffmpeg_path(), "-v", "error", "-y", "-i", str(src), "-an",
           "-vf", f"fps={fps:g},scale={width}:{height}:flags=bicubic",
           "-frames:v", str(frames), "-f", "rawvideo", "-pix_fmt", "rgb24", str(dst)]
    proc = subprocess.run(cmd, capture_output=True, text=True)
    if proc.returncode != 0:
        raise RuntimeError(f"could not decode {src.name}: {proc.stderr.strip()[-400:]}")
    n = dst.stat().st_size // (width * height * 3)
    if n == 0:
        raise ValueError(f"no frames could be read from {src.name}")
    return np.memmap(dst, dtype=np.uint8, mode="r", shape=(n, height, width, 3))


class MuseTalkEngine(Engine):
    def __init__(self, manifest: dict[str, Any]) -> None:
        super().__init__(manifest)
        self.repo: str = manifest.get("musetalk", {})["repo"]
        self.pipe = None

    @property
    def folder(self) -> Path:
        return models_dir("musetalk", self.repo.split("/")[-1])

    def load(self, ctx: LoadContext) -> None:
        if is_complete(self.folder):
            self._open()

    def _open(self) -> None:
        from kinokiln_worker.vendor.musetalk_mlx.pipeline_mlx import MuseTalkPipeline

        self.pipe = MuseTalkPipeline.from_pretrained_mlx(self.folder)

    def run(self, task: str, params: dict[str, Any], inputs: list[Input], ctx: RunContext) -> list[Output]:
        if task == "pull":
            expected = sum(float(w.get("size_gb", 0)) for w in self.manifest.get("weights", []))
            pull_repos(ctx, [(self.repo, self.folder, None)], expected)
            self._open()
            return []
        if task != "lipsync":
            raise ValueError(f"{self.id} cannot do {task!r}")
        if self.pipe is None:
            if not is_complete(self.folder):
                raise RuntimeError(f"{self.id} is not installed; run engines_pull first")
            self._open()
        video = self.first_input(inputs, "init")
        audio = self.first_input(inputs, "soundtrack")
        if video is None or audio is None:
            raise ValueError("lip-sync needs a video and the audio to say")

        import mlx.core as mx
        import soundfile as sf

        width, height = int(params["width"]), int(params["height"])
        fps = float(params["fps"])
        frames = int(params["frames"])
        start = float(params.get("audio_in_s", 0.0))
        length = frames / fps

        ctx.progress(0.01, 1.0, "reading the video")
        raw = ctx.output_path("frames.rgb")
        source = decode_frames(video.path, raw, width, height, fps, frames)
        n_src = source.shape[0]

        faces: list[F.Face | None] = []
        prev = None
        for i in range(n_src):
            if i % 8 == 0:
                ctx.progress(0.02 + 0.18 * i / n_src, 1.0, f"finding the face {i + 1}/{n_src}")
            f = F.detect(np.asarray(source[i]), prev)
            faces.append(f)
            prev = f or prev
        faces = F.smooth(faces)
        found = sum(f is not None for f in faces)
        if found == 0:
            raise ValueError("no face found in the video; lip-sync needs a clearly visible face")
        boxes: list[tuple[int, int, int, int] | None] = []
        for f in faces:
            try:
                boxes.append(F.crop_box(f, width, height) if f is not None else None)
            except ValueError:
                boxes.append(None)

        ctx.progress(0.21, 1.0, "listening to the audio")
        wav16 = to_wav(audio.path, ctx.output_path("voice16k.wav"), 16000, start=start, duration=length)
        samples, _sr = sf.read(str(wav16), dtype="float32")
        features = self.pipe.audio_features(samples, fps)
        if features.shape[0] < frames:  # the audio ended a frame early: hold the last
            pad = mx.repeat(features[-1:], frames - features.shape[0], axis=0)
            features = mx.concatenate([features, pad])
        voice = to_wav(audio.path, ctx.output_path("voice.wav"), 48000, mono=False, start=start, duration=length)

        order = frame_order(n_src, frames)
        latents: dict[int, Any] = {}
        masks: dict[int, np.ndarray] = {}
        out = ctx.output_path(f"lipsync-{video.path.stem}.mp4")
        with VideoWriter(out, width, height, fps, audio=voice) as writer:
            for s in range(0, frames, BATCH):
                ctx.progress(0.22 + 0.76 * s / frames, 1.0, f"lip-sync frame {s + 1}/{frames}")
                idx = order[s : s + BATCH]
                todo = [j for j in dict.fromkeys(idx) if boxes[j] is not None and j not in latents]
                if todo:
                    crops = np.stack([F.crop(np.asarray(source[j]), boxes[j]) for j in todo])
                    z = self.pipe.latents(crops)
                    mx.eval(z)
                    for k, j in enumerate(todo):
                        latents[j] = z[k]
                with_face = [k for k, j in enumerate(idx) if boxes[j] is not None]
                generated = {}
                if with_face:
                    z = mx.stack([latents[idx[k]] for k in with_face])
                    a = features[mx.array([s + k for k in with_face])]
                    for k, img in zip(with_face, self.pipe.generate(z, a)):
                        generated[k] = img
                for k, j in enumerate(idx):
                    frame = np.asarray(source[j])
                    if k in generated:
                        if j not in masks:
                            masks[j] = F.mouth_mask(faces[j], boxes[j])
                        frame = F.paste(frame, generated[k], boxes[j], masks[j])
                    writer.write(frame)
        del source
        raw.unlink(missing_ok=True)
        wav16.unlink(missing_ok=True)
        voice.unlink(missing_ok=True)
        ctx.progress(1.0, 1.0, "done")
        return [Output(out, {
            "fps": fps,
            "frames": frames,
            "source_frames": n_src,
            "looped": frames > n_src,
            "frames_without_face": sum(boxes[j] is None for j in order),
            "audio_in_s": start,
            "audio_out_s": round(start + length, 3),
            "encoder": writer.encoder,
        })]
