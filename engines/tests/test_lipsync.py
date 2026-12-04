"""Lip-sync without weights or a real face: the face geometry (crop, mask, paste, smoothing),
the frame order for looping, and MuseTalkEngine end to end with a stub model and a fixed
face, checking the output's length, sound and where it was painted."""

import json
import subprocess
import threading
from pathlib import Path

import numpy as np
import pytest

from kinokiln_worker import face as F
from kinokiln_worker.base import Input, RunContext
from kinokiln_worker.engines import musetalk_lipsync as M


def a_face(cx=80.0, cy=80.0, r=40.0) -> F.Face:
    """A U-shaped jaw (temple, round the chin, other temple) centred on (cx, cy)."""
    angles = np.linspace(np.pi, 0.0, 17)  # left, down round the chin, right
    jaw = np.stack([cx + r * np.cos(angles), cy + r * np.sin(angles)], axis=1)
    jaw[[0, -1], 1] = cy - 0.2 * r  # temples
    return F.Face(jaw, bridge_y=cy - 0.1 * r, nose_bottom_y=cy + 0.28 * r)


def test_frame_order_plays_through_then_back_and_forth():
    assert M.frame_order(5, 12) == [0, 1, 2, 3, 4, 3, 2, 1, 0, 1, 2, 3]
    assert M.frame_order(10, 4) == [0, 1, 2, 3]
    assert M.frame_order(1, 3) == [0, 0, 0]


def test_crop_puts_the_mouth_in_the_lower_half_and_the_mask_covers_only_it():
    f = a_face()
    box = F.crop_box(f, 160, 160)
    x1, y1, x2, y2 = box
    assert x1 <= f.jaw[:, 0].min() + 1 and x2 >= f.jaw[:, 0].max() - 1
    # The bridge is at the middle of the face part of the crop (chin margin below).
    assert abs((f.bridge_y - y1) - (f.jaw[:, 1].max() - f.bridge_y)) < 1.5
    mask = F.mouth_mask(f, box)
    assert mask.shape == (y2 - y1, x2 - x1)
    mouth_y = int((f.nose_bottom_y + f.jaw[:, 1].max()) / 2) - y1
    assert mask[mouth_y, (x2 - x1) // 2] > 0.9
    upper_lip = int(f.nose_bottom_y + 0.05 * f.width) - y1
    assert mask[upper_lip, (x2 - x1) // 2] > 0.9  # the whole mouth, not a ghost of it
    assert mask[: int(f.bridge_y - y1)].max() < 0.05  # nothing above the nose
    assert mask[:, 0].max() < 0.05 and mask[:, -1].max() < 0.05  # fades out at the edges


def test_paste_blends_only_inside_the_mask():
    frame = np.zeros((160, 160, 3), np.uint8)
    f = a_face()
    box = F.crop_box(f, 160, 160)
    out = F.paste(frame, np.full((256, 256, 3), 255, np.uint8), box, F.mouth_mask(f, box))
    assert out[int(f.jaw[:, 1].max()) - 10, 80].mean() > 200
    assert out[10, 10].max() == 0 and out[int(f.bridge_y) - 20, 80].max() < 20
    assert frame.max() == 0  # the input is untouched


def test_smooth_fills_short_gaps_only():
    f = a_face()
    faces = [f, None, f, None, None, None, None, None, None, None, None, f]
    out = F.smooth(faces, max_gap=3)
    assert out[1] is not None
    assert all(o is None for o in out[3:11])
    assert F.smooth([None, None]) == [None, None]


class StubChannel:
    def __init__(self):
        self.sent = []

    def send(self, msg_type, **fields):
        self.sent.append((msg_type, fields))

    def log(self, message, level="info"):
        pass


class StubPipe:
    """Paints the lower half of every face white."""

    def latents(self, crops):
        import mlx.core as mx

        return mx.zeros((len(crops), 8, 32, 32))

    def audio_features(self, samples, fps):
        import mlx.core as mx

        return mx.zeros((int(len(samples) / 16000 * fps), 50, 384))

    def generate(self, latents, audio):
        return np.full((latents.shape[0], 256, 256, 3), 255, np.uint8)


def probe(path: Path) -> dict:
    out = subprocess.check_output(["ffprobe", "-v", "error", "-count_frames", "-show_entries",
                                   "stream=codec_type,nb_read_frames", "-of", "json", str(path)])
    return {s["codec_type"]: s for s in json.loads(out)["streams"]}


def test_engine_loops_a_short_video_and_paints_the_mouth(tmp_path, monkeypatch):
    video, audio = tmp_path / "in.mp4", tmp_path / "voice.wav"
    subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", "color=c=gray:s=160x160:r=25:d=0.4",
                    "-pix_fmt", "yuv420p", str(video)], check=True)
    subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", "sine=f=220:d=3", str(audio)], check=True)
    monkeypatch.setattr(F, "detect", lambda frame, near=None: a_face())
    engine = M.MuseTalkEngine({"id": "musetalk", "musetalk": {"repo": "x/MuseTalk-1.5-fp16"}, "weights": []})
    engine.pipe = StubPipe()
    out_dir = tmp_path / "job"
    out_dir.mkdir()
    ctx = RunContext("j1", out_dir, StubChannel(), threading.Event())
    params = {"width": 160, "height": 160, "fps": 25.0, "frames": 50, "audio_in_s": 1.0, "audio_out_s": 3.0}
    [result] = engine.run("lipsync", params, [Input(video, "init"), Input(audio, "soundtrack")], ctx)

    assert result.meta["frames"] == 50 and result.meta["source_frames"] == 10
    assert result.meta["looped"] is True and result.meta["frames_without_face"] == 0
    streams = probe(result.path)
    assert int(streams["video"]["nb_read_frames"]) == 50
    assert "audio" in streams
    # The mouth area is painted, the top of the frame is not.
    raw = subprocess.check_output(["ffmpeg", "-v", "error", "-i", str(result.path), "-frames:v", "1",
                                   "-f", "rawvideo", "-pix_fmt", "rgb24", "-"])
    frame = np.frombuffer(raw, np.uint8).reshape(160, 160, 3)
    assert frame[110, 80].mean() > 200 and frame[10, 80].mean() < 160
    # Scratch files are cleaned up.
    assert sorted(p.name for p in out_dir.iterdir()) == [result.path.name]


def test_engine_refuses_a_video_without_a_face(tmp_path, monkeypatch):
    video, audio = tmp_path / "in.mp4", tmp_path / "voice.wav"
    subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", "color=c=gray:s=64x64:r=25:d=0.2",
                    "-pix_fmt", "yuv420p", str(video)], check=True)
    subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", "sine=d=1", str(audio)], check=True)
    monkeypatch.setattr(F, "detect", lambda frame, near=None: None)
    engine = M.MuseTalkEngine({"id": "musetalk", "musetalk": {"repo": "x/y"}, "weights": []})
    engine.pipe = StubPipe()
    out_dir = tmp_path / "job"
    out_dir.mkdir()
    ctx = RunContext("j1", out_dir, StubChannel(), threading.Event())
    params = {"width": 64, "height": 64, "fps": 25.0, "frames": 20}
    with pytest.raises(ValueError, match="no face"):
        engine.run("lipsync", params, [Input(video, "init"), Input(audio, "soundtrack")], ctx)
