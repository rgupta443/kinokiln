"""ACE-Step engine housekeeping against stubs: loading each part only while it works, and
retrying ACE-Step's own way if that fails. No weights or ACE-Step install needed."""

import sys
import threading
import types
from types import SimpleNamespace

import numpy as np
import pytest

from kinokiln_worker.audio import write_pcm16
from kinokiln_worker.base import Cancelled, RunContext
from kinokiln_worker.engines.acestep_music import AceStepEngine, _without_decoder


class Channel:
    def __init__(self):
        self.logs = []

    def send(self, msg_type, **fields):
        pass

    def log(self, message, level="info"):
        self.logs.append(message)


def test_the_model_loads_without_its_decoder_and_keeps_its_config(tmp_path):
    (tmp_path / "config.json").write_text('{"num_hidden_layers": 24}')
    asked = {}

    class AutoModel:
        @staticmethod
        def from_pretrained(path, **kwargs):
            asked.update(kwargs)
            return SimpleNamespace(decoder="empty decoder", encoder="encoder",
                                   config=SimpleNamespace(num_hidden_layers=kwargs["num_hidden_layers"]))

    before = AutoModel.from_pretrained
    with _without_decoder(AutoModel):
        model = AutoModel.from_pretrained(str(tmp_path), dtype="float32")
    assert asked == {"num_hidden_layers": 0, "dtype": "float32"}
    assert model.decoder is None and model.encoder == "encoder"
    assert model.config.num_hidden_layers == 24, "the MLX decoder is built from this config"
    assert AutoModel.from_pretrained is before

    with pytest.raises(OSError), _without_decoder(AutoModel):
        raise OSError("no such checkpoint")
    assert AutoModel.from_pretrained is before


def test_the_planner_goes_before_the_music_model_loads(engine):
    llm = engine.eng.llm = SimpleNamespace(_mlx_model="weights", llm_tokenizer="tokenizer")
    seen = []

    class Dit:
        def initialize_service(self, **kwargs):
            seen.append(llm._mlx_model)
            return "ok", True

    engine.eng._open_music_model(Dit(), engine.ctx)
    assert seen == [None] and llm.llm_tokenizer == "tokenizer"

    # The next song brings the weights back and leaves the rest alone.
    llm._load_mlx_model = lambda path: (setattr(llm, "_mlx_model", path) or True, "ok")
    engine.eng._open_planner(engine.ctx)
    assert llm._mlx_model.endswith("acestep-5Hz-lm-1.7B") and engine.eng.llm is llm


@pytest.fixture
def engine(tmp_path, monkeypatch):
    """An engine with its generation replaced by a script."""
    calls = []

    def generate(ctx, gp, cfg, save_dir, progress, frugal=True):
        calls.append("frugal" if frugal else "as ACE-Step does")
        outcome = script.pop(0)
        if isinstance(outcome, Exception):
            raise outcome
        if outcome is False:
            return SimpleNamespace(success=False, audios=[], error="mlx diffusion failed", status_message="")
        path = f"{save_dir}/take{len(calls)}.wav"
        write_pcm16(path, np.full(48000 * 12, 0.2, dtype=np.float32), 48000)
        return SimpleNamespace(success=True, audios=[{"path": path, "params": {"bpm": 96}}], error=None)

    script: list = []
    stub = types.ModuleType("acestep.inference")
    stub.GenerationParams = lambda **kw: SimpleNamespace(**kw)
    stub.GenerationConfig = lambda **kw: SimpleNamespace(**kw)
    monkeypatch.setitem(sys.modules, "acestep", types.ModuleType("acestep"))
    monkeypatch.setitem(sys.modules, "acestep.inference", stub)

    eng = AceStepEngine({"id": "ace-step-1-5"})
    eng.llm = "planner"
    monkeypatch.setattr(eng, "_generate", generate)
    cancel = threading.Event()
    channel = Channel()
    ctx = RunContext("j1", tmp_path, channel, cancel)
    params = {"prompt": "marimba", "duration_s": 10.0, "seed": 4, "fit": "exact"}
    return SimpleNamespace(eng=eng, ctx=ctx, params=params, script=script, calls=calls, cancel=cancel,
                           channel=channel)


def test_a_normal_generation_runs_once(engine):
    engine.script.append(True)
    out = engine.eng.run("music", engine.params, [], engine.ctx)
    assert out[0].path.exists() and out[0].meta["bpm"] == 96
    assert engine.calls == ["frugal"]


@pytest.mark.parametrize("failure", [False, RuntimeError("'NoneType' object is not callable")])
def test_a_failure_is_retried_the_way_ace_step_does_it(engine, failure):
    engine.script.extend([failure, True])
    out = engine.eng.run("music", engine.params, [], engine.ctx)
    assert out[0].path.exists()
    assert engine.calls == ["frugal", "as ACE-Step does"]
    assert any("retrying" in m for m in engine.channel.logs)


def test_a_second_failure_is_reported(engine):
    engine.script.extend([False, False])
    with pytest.raises(RuntimeError, match="ACE-Step failed: mlx diffusion failed"):
        engine.eng.run("music", engine.params, [], engine.ctx)
    engine.script.extend([False, ValueError("bad lyrics")])
    with pytest.raises(ValueError, match="bad lyrics"):
        engine.eng.run("music", engine.params, [], engine.ctx)


def test_a_cancelled_generation_is_not_retried(engine):
    engine.cancel.set()
    engine.script.append(Cancelled("cancelled"))
    with pytest.raises(Cancelled):
        engine.eng.run("music", engine.params, [], engine.ctx)
    assert engine.calls == ["frugal"]
