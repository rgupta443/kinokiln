"""LtxVideoEngine against a stub pipeline: argument mapping, progress through both
denoising stages via the stepwise hook, and cancel unwinding the loop. No weights needed."""

import threading
import time
from pathlib import Path

import pytest

from kinokiln_worker.base import Cancelled, Input, RunContext
from kinokiln_worker.engines.ltx_video import ENCODE_GROUP, ENCODED_MAX, LtxVideoEngine, encode_cached, encode_in_turn

MANIFEST = {
    "id": "ltx-2-3",
    "ltx": {"repo": "dgrauet/ltx-2.3-mlx-q4", "files": ["*.json"], "gemma_repo": "mlx-community/gemma-3-12b-it-4bit"},
    "weights": [],
}


class StubChannel:
    def __init__(self):
        self.sent = []

    def send(self, msg_type, **fields):
        self.sent.append((msg_type, fields))

    def log(self, message, level="info"):
        self.sent.append(("log", {"message": message}))


class StubPipeline:
    """Calls the stepwise hook like DistilledPipeline: 8 stage-1 steps, then 3 stage-2."""

    def __init__(self, cancel_at=None, cancel_event=None):
        self.stepwise = None
        self.generate_audio = True
        self.calls = []
        self.cancel_at = cancel_at
        self.cancel_event = cancel_event

    def generate_and_save(self, prompt, output_path, *, audio_path, height, width, num_frames, **kw):
        """The audio-to-video entry point (a soundtrack)."""
        return self.generate_plain(prompt, output_path, height, width, num_frames, audio_path=audio_path, **kw)

    def generate_plain(self, prompt, output_path, height, width, num_frames, **kw):
        self.calls.append(dict(prompt=prompt, height=height, width=width, num_frames=num_frames,
                               audio=self.generate_audio, **kw))
        n = 0
        for stage, steps in ((1, 8), (2, 3)):
            on_step = self.stepwise.bind(latent_frames=16, latent_height=7, latent_width=12,
                                         decoder_block=None, patchifier=None, stage=stage)
            for i in range(steps):
                n += 1
                if self.cancel_at == n:
                    self.cancel_event.set()
                time.sleep(0.11)  # let the progress throttle through
                on_step(i, steps, None, 0.5)
        Path(output_path).write_bytes(b"mp4")
        return output_path


def make(tmp_path, pipe=None):
    eng = LtxVideoEngine(MANIFEST)
    eng.pipe = pipe or StubPipeline()
    ch = StubChannel()
    cancel = threading.Event()
    ctx = RunContext("j1", tmp_path, ch, cancel)
    return eng, ctx, ch, cancel


PARAMS = {"prompt": "a boat", "width": 768, "height": 448, "frames": 121, "fps": 24.0, "seed": 7}


def test_t2v_maps_params_and_reports_both_stages(tmp_path):
    eng, ctx, ch, _ = make(tmp_path)
    outs = eng.run("t2v", dict(PARAMS, audio=False), [], ctx)
    call = eng.pipe.calls[0]
    assert (call["height"], call["width"], call["num_frames"]) == (448, 768, 121)
    assert call["frame_rate"] == 24.0 and call["seed"] == 7 and "image" not in call
    assert call["audio"] is False
    assert outs[0].path.name == "ltx-t2v-7.mp4" and outs[0].meta["frames"] == 121
    stages = [f["stage"] for t, f in ch.sent if t == "progress"]
    assert any(s.startswith("denoise (half res)") for s in stages)
    assert any(s.startswith("refine (full res) 3/3") for s in stages)
    fractions = [f["step"] for t, f in ch.sent if t == "progress"]
    assert fractions == sorted(fractions), "progress only moves forward"
    assert eng.pipe.stepwise is None, "hook removed after the run"


def test_i2v_passes_the_start_image(tmp_path):
    eng, ctx, _, _ = make(tmp_path)
    img = tmp_path / "start.png"
    img.write_bytes(b"x")
    eng.run("i2v", PARAMS, [Input(img, "init")], ctx)
    assert eng.pipe.calls[0]["image"] == str(img)
    with pytest.raises(ValueError):
        eng.run("i2v", PARAMS, [], ctx)


def test_soundtrack_makes_the_clip_to_the_audio(tmp_path):
    eng, ctx, _, _ = make(tmp_path)
    img, wav = tmp_path / "face.png", tmp_path / "line.wav"
    img.write_bytes(b"x")
    wav.write_bytes(b"x")
    params = dict(PARAMS, frames=89, audio=False, soundtrack_in_s=2.5, soundtrack_out_s=6.208)
    outs = eng.run("i2v", params, [Input(img, "init"), Input(wav, "soundtrack")], ctx)
    call = eng.pipe.calls[0]
    assert call["audio_path"] == str(wav) and call["audio_start_time"] == 2.5
    assert call["image"] == str(img) and call["num_frames"] == 89
    assert call["audio"] is True, "a soundtrack clip always keeps its sound"
    assert outs[0].meta["soundtrack_in_s"] == 2.5 and outs[0].meta["soundtrack_out_s"] == 6.208


def test_cancel_unwinds_mid_denoise(tmp_path):
    eng, ctx, _, cancel = make(tmp_path)
    eng.pipe = StubPipeline(cancel_at=4, cancel_event=cancel)
    with pytest.raises(Cancelled):
        eng.run("t2v", PARAMS, [], ctx)
    assert not (tmp_path / "ltx-t2v-7.mp4").exists()
    assert eng.pipe.stepwise is None


def test_not_installed_is_a_clear_error(tmp_path, monkeypatch):
    monkeypatch.setenv("KINOKILN_HOME", str(tmp_path))
    eng = LtxVideoEngine(MANIFEST)
    ctx = RunContext("j1", tmp_path, StubChannel(), threading.Event())
    with pytest.raises(RuntimeError, match="not installed"):
        eng.run("t2v", PARAMS, [], ctx)


def test_queued_prompts_are_encoded_in_one_pass(tmp_path):
    cache, seen = {}, []

    def encode(texts):
        seen.extend(texts)
        return [t.upper() for t in texts]

    assert encode_cached(cache, "a", ("b", "a", "c"), encode) == "A"
    assert seen == ["a", "b", "c"]
    assert encode_cached(cache, "b", ("c",), encode) == "B" and len(seen) == 3, "already encoded"
    for i in range(ENCODED_MAX + 5):
        assert encode_cached(cache, f"p{i}", (), encode) == f"P{i}"
    assert len(cache) == ENCODED_MAX and "a" not in cache, "oldest go first"

    eng, ctx, _, _ = make(tmp_path)
    eng.run("t2v", dict(PARAMS, _upcoming_prompts=["next"]), [], ctx)
    assert eng.pipe.upcoming == ("next",)


class StubEncoder:
    """The package's PromptEncoder: ``load`` fills in whichever half is None."""

    def __init__(self, fail_on=None):
        self._text_encoder = self._feature_extractor = None
        self.loads, self.fail_on = [], fail_on

    def load(self):
        if self._text_encoder is None:
            self._text_encoder = self
            self.loads.append("gemma")
        if self._feature_extractor is None:
            self._feature_extractor = lambda layers, attention_mask: (layers, attention_mask)
            self.loads.append("connector")
        assert not (self._text_encoder is self and callable(self._feature_extractor)), "both in memory"

    def free(self):
        self._text_encoder = self._feature_extractor = None

    def encode_all_layers(self, prompt, max_length):
        if prompt == self.fail_on:
            raise RuntimeError("no")
        return f"layers {prompt}", max_length


def test_text_encoder_and_connector_are_never_loaded_together():
    enc = StubEncoder()
    prompts = [f"p{i}" for i in range(ENCODE_GROUP + 1)]
    assert encode_in_turn(enc, prompts) == [(f"layers {p}", 1024) for p in prompts]
    assert enc.loads == ["gemma", "connector"] * 2, "one round per group"
    assert enc._text_encoder is None and enc._feature_extractor is None

    enc = StubEncoder(fail_on="bad")
    with pytest.raises(RuntimeError):
        encode_in_turn(enc, ["bad"])
    assert enc._text_encoder is None and enc._feature_extractor is None, "freed after a failure"


def test_a_pack_with_its_own_text_encoder_is_the_only_download(tmp_path, monkeypatch):
    monkeypatch.setenv("KINOKILN_HOME", str(tmp_path))
    pulled = []
    monkeypatch.setattr("kinokiln_worker.engines.ltx_video.pull_repos", lambda ctx, targets, gb: pulled.extend(targets))
    monkeypatch.setattr(LtxVideoEngine, "_open", lambda self: None)
    ctx = RunContext("j1", tmp_path, StubChannel(), threading.Event())
    LtxVideoEngine(MANIFEST).run("pull", {}, [], ctx)
    assert [repo for repo, *_ in pulled] == ["dgrauet/ltx-2.3-mlx-q4", "mlx-community/gemma-3-12b-it-4bit"]

    pulled.clear()
    eng = LtxVideoEngine({"id": "ltx-2-5", "ltx": {"repo": "dgrauet/ltx-2.5-mlx-q4", "files": ["*.json"]}})
    eng.run("pull", {}, [], ctx)
    assert [repo for repo, *_ in pulled] == ["dgrauet/ltx-2.5-mlx-q4"]
    assert not eng._installed()
    eng.model_dir.mkdir(parents=True)
    (eng.model_dir / ".complete").write_text("")
    assert eng._installed()
