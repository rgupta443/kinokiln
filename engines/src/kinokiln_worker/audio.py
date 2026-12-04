"""Audio file helpers built on ffmpeg (decoding any audio or video file to WAV) and the
standard library (writing WAV), so they work in every worker environment."""

from __future__ import annotations

import subprocess
import wave
from pathlib import Path
from typing import Any

from kinokiln_worker.video import ffmpeg_path


def to_wav(
    src: Path,
    dst: Path,
    sample_rate: int,
    mono: bool = True,
    start: float | None = None,
    duration: float | None = None,
) -> Path:
    """Decode ``src`` (any audio, or a video's soundtrack) to 16-bit PCM WAV, optionally
    only ``duration`` seconds from ``start``."""
    cmd = [ffmpeg_path(), "-v", "error", "-y"]
    if start:
        cmd += ["-ss", f"{start:.3f}"]
    if duration is not None:
        cmd += ["-t", f"{duration:.3f}"]
    cmd += ["-i", str(src), "-vn", "-ar", str(sample_rate)]
    if mono:
        cmd += ["-ac", "1"]
    cmd += ["-c:a", "pcm_s16le", str(dst)]
    proc = subprocess.run(cmd, capture_output=True, text=True)
    if proc.returncode != 0:
        raise RuntimeError(f"could not decode {src.name}: {proc.stderr.strip()[-400:]}")
    return dst


def wav_duration(path: Path) -> float:
    with wave.open(str(path), "rb") as w:
        return w.getnframes() / float(w.getframerate())


def write_pcm16(path: Path, samples: Any, sample_rate: int) -> None:
    """Write float samples in [-1, 1] (mono 1-D, or frames x channels) as 16-bit WAV."""
    import numpy as np

    a = np.asarray(samples, dtype=np.float32)
    if a.ndim == 1:
        a = a[:, None]
    pcm = (np.clip(a, -1.0, 1.0) * 32767.0).astype("<i2")
    with wave.open(str(path), "wb") as w:
        w.setnchannels(pcm.shape[1])
        w.setsampwidth(2)
        w.setframerate(sample_rate)
        w.writeframes(pcm.tobytes())


def trim_trailing_silence(path: Path, threshold_db: float = -50.0, keep_s: float = 0.3) -> float:
    """Cut silence off the end of a 16-bit WAV in place, keeping ``keep_s`` of tail.
    Returns the seconds removed."""
    import numpy as np

    with wave.open(str(path), "rb") as w:
        params = w.getparams()
        if params.sampwidth != 2:
            return 0.0
        pcm = np.frombuffer(w.readframes(params.nframes), dtype="<i2").reshape(-1, params.nchannels)
    level = np.abs(pcm.astype(np.float32)).max(axis=1) / 32768.0
    loud = np.nonzero(level > 10 ** (threshold_db / 20.0))[0]
    if len(loud) == 0:
        return 0.0
    end = min(len(pcm), int(loud[-1]) + 1 + int(keep_s * params.framerate))
    removed = (len(pcm) - end) / params.framerate
    if removed < 0.5:
        return 0.0
    with wave.open(str(path), "wb") as w:
        w.setparams(params)
        w.writeframes(pcm[:end].tobytes())
    return round(removed, 2)


def fit_length(path: Path, seconds: float, fade_s: float = 1.5) -> dict:
    """Make a 16-bit WAV exactly ``seconds`` long when it is longer: cut it with a fade-out
    of ``fade_s``. Every ending gets a few milliseconds of fade so it cannot click.
    Returns what was done."""
    import numpy as np

    with wave.open(str(path), "rb") as w:
        params = w.getparams()
        pcm = np.frombuffer(w.readframes(params.nframes), dtype="<i2").reshape(-1, params.nchannels)
    sr = params.framerate
    target = int(round(seconds * sr))
    done: dict = {}
    audio = pcm.astype(np.float32)
    if len(audio) > target + int(0.05 * sr):
        audio = audio[:target]
        n = min(int(fade_s * sr), len(audio))
        audio[-n:] *= np.cos(np.linspace(0.0, np.pi / 2, n))[:, None] ** 2
        done["faded_out_s"] = round(fade_s, 2)
    n = min(int(0.02 * sr), len(audio))
    audio[-n:] *= np.linspace(1.0, 0.0, n)[:, None]
    with wave.open(str(path), "wb") as w:
        w.setparams(params)
        w.writeframes(np.clip(audio, -32768, 32767).astype("<i2").tobytes())
    return done
