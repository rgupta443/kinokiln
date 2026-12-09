"""ACE-Step engine housekeeping against stubs: dropping the duplicate PyTorch decoder and
bringing it back if a generation fails without it. No weights or ACE-Step install needed."""

import sys
import threading
import types
from types import SimpleNamespace

import numpy as np
import pytest

from kinokiln_worker.audio import write_pcm16
from kinokiln_worker.base import RunContext
from kinokiln_worker.engines import acestep_music
from kinokiln_worker.engines.acestep_music import AceStepEngine, _drop_torch_decoder


class Channel:
    def __init__(self):
        self.logs = []

    def send(self, msg_type, **fields):
        pass

    def log(self, message, level="info"):
        self.logs.append(message)


def handler(mlx=True, decoder="torch decoder"):
    return SimpleNamespace(use_mlx_dit=mlx, mlx_decoder="mlx decoder" if mlx else None,
                           model=SimpleNamespace(decoder=decoder, encoder="encoder"))


def test_the_pytorch_decoder_goes_only_when_mlx_has_its_own():
    dit = handler()
    assert _drop_torch_decoder(dit) is True
    assert dit.model.decoder is None and dit.model.encoder == "encoder"
    assert _drop_torch_decoder(dit) is False, "already dropped"

    # ACE-Step fell back to PyTorch for diffusion: its decoder is the only one.
    dit = handler(mlx=False)
    assert _drop_torch_decoder(dit) is False
    assert dit.model.decoder == "torch decoder"
    assert _drop_torch_decoder(SimpleNamespace(use_mlx_dit=True, mlx_decoder=object(), model=None)) is False


@pytest.fixture
def engine(tmp_path, monkeypatch):
    """An engine marked as loaded, with ACE-Step's generate_music replaced by a script."""
    calls = []

    def generate_music(dit, llm, gp, cfg, save_dir, progress):
        calls.append(dit)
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
    stub.generate_music = generate_music
    stub.GenerationParams = lambda **kw: SimpleNamespace(**kw)
    stub.GenerationConfig = lambda **kw: SimpleNamespace(**kw)
    monkeypatch.setitem(sys.modules, "acestep", types.ModuleType("acestep"))
    monkeypatch.setitem(sys.modules, "acestep.inference", stub)

    eng = AceStepEngine({"id": "ace-step-1-5"})
    eng.dit, eng.llm, eng.trimmed = "trimmed model", "lm", True
    reopened = []

    def reopen(ctx):
        reopened.append(True)
        eng.dit, eng.trimmed = "full model", False

    monkeypatch.setattr(eng, "_reopen_with_torch_decoder", reopen)
    channel = Channel()
    ctx = RunContext("j1", tmp_path, channel, threading.Event())
    params = {"prompt": "marimba", "duration_s": 10.0, "seed": 4, "fit": "exact"}
    return SimpleNamespace(eng=eng, ctx=ctx, params=params, script=script, calls=calls, reopened=reopened,
                           channel=channel)


def test_a_normal_generation_keeps_the_trimmed_model(engine):
    engine.script.append(True)
    out = engine.eng.run("music", engine.params, [], engine.ctx)
    assert out[0].path.exists() and out[0].meta["bpm"] == 96
    assert engine.calls == ["trimmed model"] and not engine.reopened


@pytest.mark.parametrize("failure", [False, RuntimeError("'NoneType' object is not callable")])
def test_a_failure_without_the_decoder_reloads_it_and_retries(engine, failure):
    engine.script.extend([failure, True])
    out = engine.eng.run("music", engine.params, [], engine.ctx)
    assert out[0].path.exists()
    assert engine.calls == ["trimmed model", "full model"] and engine.reopened == [True]
    assert any("retrying" in m for m in engine.channel.logs)


def test_with_the_full_model_a_failure_is_reported_not_retried(engine):
    engine.eng.trimmed = False
    engine.script.append(False)
    with pytest.raises(RuntimeError, match="ACE-Step failed: mlx diffusion failed"):
        engine.eng.run("music", engine.params, [], engine.ctx)
    assert len(engine.calls) == 1 and not engine.reopened

    engine.script.append(ValueError("bad lyrics"))
    with pytest.raises(ValueError, match="bad lyrics"):
        engine.eng.run("music", engine.params, [], engine.ctx)


def test_release_is_what_frees_the_dropped_decoder(monkeypatch):
    released = []
    monkeypatch.setattr(acestep_music.memory, "release", lambda: released.append(True))
    assert _drop_torch_decoder(handler()) is True
    assert released == [True]
