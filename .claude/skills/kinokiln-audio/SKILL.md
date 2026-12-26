---
name: kinokiln-audio
description: Make voice-overs, character voices, music and transcripts locally with Kinokiln (Qwen3-TTS, ACE-Step 1.5 and Whisper on this Mac). Use when the user asks for narration, a voice-over, dialogue, a spoken line, a voice for a character, a cloned voice, a jingle, a song, background music, a soundtrack, or to transcribe or check what is said in audio or video.
---

# Audio with Kinokiln

| Tool | Does | Time on this Mac |
|---|---|---|
| `speech_generate` | Speaks text: a preset voice, a designed voice, a cloned voice, or a character's voice | 10 s of speech in 2-4 s, plus ~12 s to load |
| `music_generate` | Instrumentals, or songs with sung lyrics, 10-240 s, 48 kHz stereo | 30 s of music in 17-20 s, plus ~12 s to load; 10.5 GB (13 GB for 4 minutes) |
| `audio_transcribe` | Text and timings of the speech in any audio or video file | Under 1 s for a short clip |

**You cannot hear audio.** The result's preview is a waveform image. It shows length,
silences and sections. Results also give `loudness_lufs` (about -14 is typical for
music on streaming platforms; under -20 is quiet) and `true_peak_db`. So:
- After `speech_generate`, run `audio_transcribe` on the result whenever the wording
  matters (names, numbers, a script), and compare the text with what you asked for. If a
  word is wrong, regenerate with a new `seed` or respell the word the way it sounds.
- For dialogue in a video clip, `audio_transcribe` the clip to check what was said.
- For music and for how a voice sounds, the user must listen. Give them the gallery link.

## Speech

Choose the voice in one of four ways:
1. **Preset**: `voice` is one of `ryan`, `aiden` (native English), `vivian`, `serena`,
   `uncle_fu`, `dylan`, `eric` (native Chinese), `ono_anna` (Japanese) or `sohee` (Korean).
   Every voice speaks all supported languages; native ones sound most natural.
2. **Designed**: `voice_description` describes a new voice (age, gender, timbre, accent,
   energy): "a warm, slightly husky woman in her forties, calm and reassuring". The same
   description and `seed` give the same voice. Save it on a character to reuse it.
3. **Cloned**: `voice_sample` is a 5-15 s recording of clean speech (audio, or a video
   with sound), with `voice_sample_text` saying exactly what it says. Only clone the
   user's own voice or a voice whose owner agreed. Never clone a real public figure or
   anyone else without consent, and say so if asked.
4. **Character**: `character: "<id>"` uses the voice saved on that character (see below).

`delivery` sets emotion and pace ("excited and fast", "whispering", "calm newsreader").

Writing the text:
- Write it as it should be heard: "twenty twenty-six" or "2026" both work, but spell out
  anything ambiguous (units, abbreviations, model numbers) and brand names that are not
  ordinary words.
- Line breaks split the text into parts spoken one after another. Use them for pauses
  between sentences or paragraphs.
- Keep one take under about a minute (around 900 characters). For longer narration make
  several takes and join them in editing.
- `language` defaults to `auto`. Set it (e.g. `english`, `spanish`) for short or mixed text.

### A character's voice

Save a voice on a character so it sounds the same every time:
`character_save(id="maya", voice={"description": "...", "delivery": "warm"})`. The voice
can also be `{"preset": "serena"}` or `{"sample": "<audio>", "sample_text": "..."}`. Then
`speech_generate(text=..., character="maya")`. A voice given in the request (voice,
voice_description or voice_sample) overrides the saved one for that take. Results are
tagged `character:<id>`.

A designed voice is invented afresh from its description each time, so it can vary a
little between takes. For a voice that must match exactly across a campaign, design it
once, pick the take the user likes, and save that take as the character's voice
`sample` (with its text as `sample_text`). Later takes then clone it.

## Music

- `prompt`: genre, mood, instruments, tempo feel, production and, for songs, the kind of
  voice: "upbeat indie pop, jangly guitars, handclaps, bright female vocals, summer
  feeling". About 1-3 sentences; avoid naming real artists or songs.
- `lyrics`: omit for an instrumental. For a song, put each section tag on its own line:
  `[verse]`, `[chorus]`, `[bridge]`, `[outro]`. Short lines sing best. A 30 s clip fits
  about one verse and one chorus.
- `duration_s` (default 30). Ads and reels: 15-30 s. Background beds: 60-120 s.
- `fit`: instrumentals are cut to exactly `duration_s` with a 1.5 s fade-out (`exact`).
  Songs keep their own ending (`natural`), which is often a few seconds shorter, so they
  do not stop mid-line. The result reports `trimmed_end_silence_s` and `faded_out_s`.
- Check sung lyrics with `audio_transcribe`. Ordinary words come through well. Invented
  brand names may be sung or heard unclearly ("Lumen" came back as "blue lemon"), so
  spell them as they sound, or let the voice-over carry the name instead.
- `bpm` and `key` are optional. Leave them out and the model's planner picks them, then
  reports them in the result's meta. Set `bpm` to match a video's cut rhythm.
- `seed`: the same request and seed give the same track. Make 2-3 seeds when the user is
  choosing.
- Background music for a voice-over should be an instrumental, and you should say it was
  made to sit under speech ("sparse, low-key, leaves room for a voice-over").
- To put voice-over and music under clips, with levels, ducking and captions, use
  `video_assemble` (see the `kinokiln-edit` skill). Do not try to balance levels by hand.

## Licences

Qwen3-TTS (Apache-2.0), ACE-Step 1.5 (MIT) and Whisper (MIT) outputs are commercial-safe.
The user is still responsible for what is said, for consent to clone a voice, and for
lyrics they supply. Disclose AI voices where the platform or law requires it.
