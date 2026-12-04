"""Encode frames to MP4 with ffmpeg: Apple's hardware H.264 encoder (VideoToolbox), falling
back to libx264. Frames are piped as raw RGB, so nothing is written to disk per frame.

    with VideoWriter(path, width, height, fps, audio=wav_path) as w:
        for frame in frames:          # PIL images or HxWx3 uint8 arrays
            w.write(frame)
"""

from __future__ import annotations

import shutil
import subprocess
from pathlib import Path
from typing import Any


def ffmpeg_path() -> str:
    found = shutil.which("ffmpeg")
    if found:
        return found
    for p in ("/opt/homebrew/bin/ffmpeg", "/usr/local/bin/ffmpeg"):
        if Path(p).is_file():
            return p
    raise RuntimeError("ffmpeg not found; install it with `brew install ffmpeg`")


VIDEO_SUFFIXES = {".mp4", ".mov", ".m4v", ".webm", ".mkv"}


def start_frame(path: Path, out_dir: Path) -> Path:
    """The image to start a clip from: an image as it is, or a video's last frame (to
    continue that shot), written as a PNG into ``out_dir``."""
    path = Path(path)
    if path.suffix.lower() not in VIDEO_SUFFIXES:
        return path
    out = Path(out_dir) / f"{path.stem}-last.png"
    # Decode the final half second and keep overwriting one file: the last frame wins.
    subprocess.run([ffmpeg_path(), "-v", "error", "-y", "-sseof", "-0.5", "-i", str(path), "-an",
                    "-update", "1", str(out)], check=True)
    if not out.exists():
        raise ValueError(f"could not read a frame from {path.name}")
    return out


class VideoWriter:
    def __init__(
        self,
        path: Path,
        width: int,
        height: int,
        fps: float,
        audio: Path | None = None,
        hardware: bool = True,
    ) -> None:
        if width % 2 or height % 2:
            raise ValueError(f"video size must be even, got {width}x{height}")
        self.path = Path(path)
        self.width, self.height, self.fps = width, height, fps
        self.audio = audio
        self.hardware = hardware
        self.frames = 0
        self._proc: subprocess.Popen | None = None

    def _cmd(self, hardware: bool) -> list[str]:
        cmd = [
            ffmpeg_path(), "-v", "error", "-y",
            "-f", "rawvideo", "-pix_fmt", "rgb24",
            "-s", f"{self.width}x{self.height}", "-r", f"{self.fps:g}", "-i", "-",
        ]
        if self.audio is not None:
            cmd += ["-i", str(self.audio)]
        if hardware:
            # Constant-quality mode of the Apple Silicon encoder (higher is better).
            cmd += ["-c:v", "h264_videotoolbox", "-q:v", "70", "-allow_sw", "1"]
        else:
            cmd += ["-c:v", "libx264", "-preset", "medium", "-crf", "17"]
        cmd += ["-pix_fmt", "yuv420p", "-movflags", "+faststart"]
        if self.audio is not None:
            # The picture sets the length: pad the sound with silence rather than let
            # -shortest drop the last frame when the two end together.
            cmd += ["-af", "apad", "-c:a", "aac", "-b:a", "192k", "-shortest"]
        return cmd + [str(self.path)]

    def __enter__(self) -> "VideoWriter":
        # VideoToolbox can refuse some sizes; find out with a two-frame trial instead of
        # buffering the whole clip for a software re-encode.
        hardware = self.hardware and _hardware_ok(self.width, self.height)
        self.encoder = "h264_videotoolbox" if hardware else "libx264"
        self._proc = subprocess.Popen(self._cmd(hardware), stdin=subprocess.PIPE, stderr=subprocess.PIPE)
        return self

    def write(self, frame: Any) -> None:
        assert self._proc is not None and self._proc.stdin is not None
        self._proc.stdin.write(_rgb_bytes(frame, self.width, self.height))
        self.frames += 1

    def __exit__(self, exc_type, *_exc) -> None:
        proc = self._proc
        assert proc is not None and proc.stdin is not None
        try:
            proc.stdin.close()
        except BrokenPipeError:
            pass
        err = proc.stderr.read().decode(errors="replace") if proc.stderr else ""
        code = proc.wait()
        if exc_type is not None:
            self.path.unlink(missing_ok=True)
            return
        if code != 0:
            raise RuntimeError(f"ffmpeg failed encoding {self.path.name}: {err.strip()[-500:]}")


_HW_CACHE: dict[tuple[int, int], bool] = {}


def _hardware_ok(width: int, height: int) -> bool:
    key = (width, height)
    if key not in _HW_CACHE:
        cmd = [ffmpeg_path(), "-v", "error", "-f", "rawvideo", "-pix_fmt", "rgb24",
               "-s", f"{width}x{height}", "-r", "24", "-i", "-",
               "-c:v", "h264_videotoolbox", "-q:v", "70", "-pix_fmt", "yuv420p", "-f", "null", "-"]
        try:
            r = subprocess.run(cmd, input=bytes(width * height * 3 * 2), capture_output=True, timeout=30)
            _HW_CACHE[key] = r.returncode == 0
        except (OSError, subprocess.TimeoutExpired):
            _HW_CACHE[key] = False
    return _HW_CACHE[key]


def _rgb_bytes(frame: Any, width: int, height: int) -> bytes:
    if hasattr(frame, "convert"):  # PIL image
        img = frame.convert("RGB")
        if img.size != (width, height):
            img = img.resize((width, height))
        return img.tobytes()
    import numpy as np

    arr = np.asarray(frame)
    if arr.dtype != np.uint8:
        arr = (np.clip(arr, 0.0, 1.0) * 255).round().astype(np.uint8) if arr.dtype.kind == "f" else arr.astype(np.uint8)
    if arr.shape != (height, width, 3):
        raise ValueError(f"frame shape {arr.shape} != {(height, width, 3)}")
    return np.ascontiguousarray(arr).tobytes()


def write_wav(path: Path, samples: Any, sample_rate: int) -> None:
    """Mono or (n, channels) float samples in [-1, 1] to 16-bit PCM WAV."""
    import wave

    import numpy as np

    a = np.asarray(samples, dtype=np.float32)
    if a.ndim == 1:
        a = a[:, None]
    pcm = (np.clip(a, -1.0, 1.0) * 32767).astype("<i2")
    with wave.open(str(path), "wb") as w:
        w.setnchannels(pcm.shape[1])
        w.setsampwidth(2)
        w.setframerate(sample_rate)
        w.writeframes(pcm.tobytes())
