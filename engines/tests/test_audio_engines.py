"""Qwen3-TTS and Whisper engines against stub models: how requests map onto the model
calls, streaming progress and cancel, and the transcript format. No weights needed."""

import json
import threading
import wave
from pathlib import Path
from types import SimpleNamespace

import numpy as np
import pytest

from kinokiln_worker.audio import to_wav, wav_duration, write_pcm16
from kinokiln_worker.base import Cancelled, Input, RunContext
from kinokiln_worker.engines.qwen3_tts import Qwen3TtsEngine
from kinokiln_worker.engines.whisper_stt import WhisperEngine

TTS_MANIFEST = {
    "id": "qwen3-tts",
    "qwen3_tts": {"preset": "x/CustomVoice", "design": "x/VoiceDesign", "clone": "x/Base"},
}


class Channel:
    def __init__(self):
        self.sent = []

    def send(self, msg_type, **fields):
        self.sent.append((msg_type, fields))

    def log(self, message, level="info"):
        pass


class StubTts:
    sample_rate = 24000

    def __init__(self, chunks=3, cancel_after=None, cancel=None):
        self.calls = []
        self.chunks, self.cancel_after, self.cancel = chunks, cancel_after, cancel

    def get_supported_speakers(self):
        return ["ryan", "aiden"]

    def generate(self, text, stream=False, **kw):
        self.calls.append(dict(text=text, stream=stream, **kw))
        for i in range(self.chunks):
            if self.cancel_after == i:
                self.cancel.set()
            yield SimpleNamespace(audio=np.full(12000, 0.1, dtype=np.float32), samples=12000)


def tts(tmp_path, model, mode):
    eng = Qwen3TtsEngine(TTS_MANIFEST)
    eng.model, eng.loaded_mode = model, mode
    cancel = threading.Event()
    ch = Channel()
    return eng, RunContext("j1", tmp_path, ch, cancel), ch, cancel


def test_preset_voice_with_delivery(tmp_path):
    model = StubTts()
    eng, ctx, ch, _ = tts(tmp_path, model, "preset")
    outs = eng.run("tts", {"mode": "preset", "voice": "aiden", "delivery": "excited", "text": " Hi there. ",
                           "language": "English", "seed": 3}, [], ctx)
    call = model.calls[0]
    assert call["text"] == "Hi there." and call["stream"] is True
    assert (call["voice"], call["instruct"], call["lang_code"]) == ("aiden", "excited", "english")
    assert outs[0].path.name == "speech-preset-3.wav"
    assert outs[0].meta["duration_s"] == 1.5
    with wave.open(str(outs[0].path)) as w:
        assert (w.getframerate(), w.getnchannels()) == (24000, 1)
    stages = [f["stage"] for t, f in ch.sent if t == "progress"]
    assert any(s.startswith("speaking") for s in stages)


def test_designed_voice_folds_delivery_into_the_description(tmp_path):
    model = StubTts()
    eng, ctx, _, _ = tts(tmp_path, model, "design")
    eng.run("tts", {"mode": "design", "voice_description": "a deep calm man.", "delivery": "slow",
                    "text": "Hello", "seed": 1}, [], ctx)
    call = model.calls[0]
    assert call["instruct"] == "a deep calm man. slow"
    assert "voice" not in call


def test_clone_decodes_the_sample_and_passes_its_text(tmp_path):
    sample = tmp_path / "sample.wav"
    write_pcm16(sample, np.zeros(16000, dtype=np.float32), 16000)
    model = StubTts()
    eng, ctx, _, _ = tts(tmp_path, model, "clone")
    eng.run("tts", {"mode": "clone", "voice_sample_text": "this is me", "text": "Hello", "seed": 1},
            [Input(sample, "voice")], ctx)
    call = model.calls[0]
    assert call["ref_text"] == "this is me"
    assert Path(call["ref_audio"]).name == "voice-sample.wav"
    assert wav_duration(Path(call["ref_audio"])) == pytest.approx(1.0, abs=0.01)
    with pytest.raises(ValueError, match="voice sample"):
        eng.run("tts", {"mode": "clone", "text": "x", "seed": 1}, [], ctx)


def test_unknown_preset_voice_and_cancel(tmp_path):
    eng, ctx, _, cancel = tts(tmp_path, StubTts(), "preset")
    with pytest.raises(ValueError, match="unknown voice"):
        eng.run("tts", {"mode": "preset", "voice": "zed", "text": "x", "seed": 1}, [], ctx)
    model = StubTts(chunks=5, cancel_after=2, cancel=cancel)
    eng.model = model
    with pytest.raises(Cancelled):
        eng.run("tts", {"mode": "preset", "voice": "ryan", "text": "x" * 200, "seed": 1}, [], ctx)


def test_tts_not_installed(tmp_path, monkeypatch):
    monkeypatch.setenv("KINOKILN_HOME", str(tmp_path))
    eng = Qwen3TtsEngine(TTS_MANIFEST)
    ctx = RunContext("j1", tmp_path, Channel(), threading.Event())
    with pytest.raises(RuntimeError, match="not installed"):
        eng.run("tts", {"mode": "preset", "voice": "ryan", "text": "x", "seed": 1}, [], ctx)


class StubWhisper:
    def __init__(self):
        self.calls = []

    def generate(self, path, **kw):
        self.calls.append(dict(path=path, **kw))
        return SimpleNamespace(
            text=" Hello there. ",
            language="en",
            segments=[{"start": 0.0, "end": 1.234, "text": " Hello there.",
                       "words": [{"word": " Hello", "start": 0.0, "end": 0.5, "probability": 0.9},
                                 {"word": " there.", "start": 0.5, "end": 1.234, "probability": 0.9}]}],
        )


def test_whisper_transcript_format(tmp_path):
    src = tmp_path / "speech.wav"
    write_pcm16(src, np.zeros(24000 * 2, dtype=np.float32), 24000)
    eng = WhisperEngine({"id": "whisper-turbo", "whisper": {"repo": "x/whisper"}})
    eng.model = StubWhisper()
    ctx = RunContext("j1", tmp_path, Channel(), threading.Event())
    outs = eng.run("transcribe", {"language": "en"}, [Input(src, "init")], ctx)
    call = eng.model.calls[0]
    assert call["word_timestamps"] is True and call["language"] == "en"
    assert call["path"].endswith("input.wav")
    assert not Path(call["path"]).exists(), "the decoded copy is cleaned up"
    t = json.loads(outs[0].path.read_text())
    assert t["text"] == "Hello there." and t["language"] == "en"
    assert t["duration_s"] == pytest.approx(2.0, abs=0.01)
    seg = t["segments"][0]
    assert seg == {"start": 0.0, "end": 1.23, "text": "Hello there.",
                   "words": [{"word": "Hello", "start": 0.0, "end": 0.5},
                             {"word": "there.", "start": 0.5, "end": 1.23}]}


def test_to_wav_reads_a_video_soundtrack(tmp_path):
    from kinokiln_worker.video import VideoWriter
    from PIL import Image

    tone = tmp_path / "tone.wav"
    write_pcm16(tone, 0.2 * np.sin(np.arange(48000) / 48000 * 2 * np.pi * 440), 48000)
    clip = tmp_path / "clip.mp4"
    with VideoWriter(clip, 64, 64, 24, audio=tone) as w:
        for _ in range(24):
            w.write(Image.new("RGB", (64, 64)))
    out = to_wav(clip, tmp_path / "out.wav", 16000)
    assert wav_duration(out) == pytest.approx(1.0, abs=0.1)


def test_trailing_silence_is_trimmed_with_a_short_tail(tmp_path):
    from kinokiln_worker.audio import trim_trailing_silence

    sr = 8000
    sound = 0.3 * np.sin(np.arange(sr * 2) / sr * 2 * np.pi * 220)
    stereo = np.stack([np.concatenate([sound, np.zeros(sr * 3)])] * 2, axis=1)
    f = tmp_path / "m.wav"
    write_pcm16(f, stereo, sr)
    assert trim_trailing_silence(f) == pytest.approx(2.7, abs=0.01)
    assert wav_duration(f) == pytest.approx(2.3, abs=0.01)
    with wave.open(str(f)) as w:
        assert w.getnchannels() == 2
    assert trim_trailing_silence(f) == 0.0, "a short tail is left alone"


def test_fit_length_cuts_with_a_fade_and_never_clicks(tmp_path):
    from kinokiln_worker.audio import fit_length

    sr = 8000
    loud = 0.5 * np.ones((sr * 5, 2))
    f = tmp_path / "m.wav"
    write_pcm16(f, loud, sr)
    assert fit_length(f, 3.0, fade_s=1.0) == {"faded_out_s": 1.0}
    assert wav_duration(f) == pytest.approx(3.0, abs=0.001)
    with wave.open(str(f)) as w:
        pcm = np.frombuffer(w.readframes(w.getnframes()), dtype="<i2").reshape(-1, 2)
    assert abs(int(pcm[-1, 0])) < 50, "ends at silence"
    assert abs(int(pcm[sr, 0]) - 16383) < 50, "untouched before the fade"
    # Shorter than asked: left as is apart from the anti-click fade.
    g = tmp_path / "n.wav"
    write_pcm16(g, loud[:sr], sr)
    assert fit_length(g, 3.0) == {}
    assert wav_duration(g) == pytest.approx(1.0, abs=0.001)
