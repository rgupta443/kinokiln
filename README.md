# Kinokiln

A local generative media studio for Apple Silicon, driven by Claude Code. You ask Claude
for images, video clips, voice-overs and music, and finished edits made from them; Kinokiln
runs the models on your Mac's GPU and keeps everything in a searchable library with a live
gallery.

```
Claude Code ──stdio MCP──▶ kinokiln mcp ──HTTP──▶ kinokiln serve (daemon) ──NDJSON──▶ Python model workers (MLX)
                                                   │
                                                   ├─ job queue + SQLite (~/Kinokiln/kinokiln.db)
                                                   ├─ asset library (~/Kinokiln/assets)
                                                   └─ gallery  http://127.0.0.1:7788/
```

- **Rust** (`crates/kinokiln`): the MCP server, daemon, scheduler, worker supervisor, asset
  library, native image ops (SIMD resize, thumbnails, crop), video assembly (ffmpeg
  graphs, caption and title drawing) and the gallery.
- **Python** (`engines/`): one worker process per loaded model, so memory is returned to
  macOS when a model unloads and a crash only fails one job.

## Status

Image generation, editing, upscaling, background removal (milestones 0 and 1),
consistent characters (milestone 1.5), video clips with sound (milestone 2), speech,
music and transcription (milestone 3), assembling finished videos, and talking clips
(a portrait says a voice line, lips in sync) and dubbing existing video work end to end.

**Characters.** Save a person, mascot or product once (name, appearance, reference images)
and pass `characters: ["maya"]` when generating or editing. Kinokiln adds the references and a
line saying who is who, picks an engine that takes references, and tags the results so the
gallery can show every image of that character. Up to two or three characters per image.
A character can also have a saved voice (a preset, a described voice or a recorded
sample) that `speech_generate` uses.

**Audio.** Claude cannot hear, so audio results come with a waveform preview and a
loudness measurement, and `audio_transcribe` (Whisper) lets it check what was actually
said or sung, in generated speech or in a video clip's soundtrack.

**Talking clips.** `video_generate(image=portrait, soundtrack=voice_line)` makes the
person say the line: LTX-2.3's audio-to-video mode holds the voice fixed while it generates
the picture, so lips, jaw, blinks and head movement follow the speech, and the clip keeps
the original audio. A clip holds about 8 s; a longer line is split at a pause, and the next
clip continues from the previous clip's last frame (a video passed as `image`). A 10 s line
in two clips takes about 7 minutes at 640x768.

**Dubbing.** `video_lipsync(video, audio)` makes someone in an existing video say new
audio. MuseTalk 1.5 repaints the mouth and jaw in each frame from the speech; Apple's
Vision framework finds the face (on device, no extra model), and the new mouth is blended
back inside a feathered jaw mask, so the rest of the frame is untouched. About 10 frames a
second at up to 1080p.

**Editing.** `video_assemble` puts clips, stills and colour cards together with cuts or
transitions, and adds voice-over, music and sound effects. Every sound is levelled, music
ducks under the voice, and the mix is set to -14 LUFS. It also burns in captions (Whisper
word timings, the spoken word highlighted) and titles. It renders in the daemon with ffmpeg
and VideoToolbox: a 14 s 1080x1920 video with five clips, voice, music, captions and titles
takes about 4 s. Text is drawn in Rust with the macOS fonts, so any ffmpeg build works.

**Drafts.** Pass `project` to `video_assemble` and the edit is saved as a draft. Later
changes are sent as JSON Patch operations on the saved timeline ("swap clip 3", "new
closing line") instead of the whole timeline, every render is kept as a numbered version,
and any version can be put back. The gallery lists drafts above the library; click one to
see its renders.

| Engine | Task | Licence | Download | Measured on M4 Max (36 GB) |
|---|---|---|---|---|
| `z-image-turbo` (8-bit) | text to image | Apache-2.0 | 32.8 GB | ~50 s per 1024x1024 image (9 steps), 11.8 GB peak |
| `flux2-klein-4b` (8-bit) | edit, reference images, text to image | Apache-2.0 | 16.0 GB | ~45 s per 1024x1024 edit (4 steps), ~60 s with a reference, 10.1 GB peak |
| `seedvr2-3b` (8-bit) | upscale (output capped at ~4.2 MP) | Apache-2.0 | 7.3 GB | ~50 s for 1024 to 2048, 14.7-16.2 GB peak |
| `birefnet` | background removal (CPU) | MIT | 1.0 GB | ~4 s per image, up to 15 GB RSS; unloads after 30 s idle |
| `ltx-2-3` (4-bit, distilled) | text/image to video with sound | LTX-2 Community (free under US$10M revenue) | 28.6 GB | 5 s clip: ~135 s at 768x448, ~204 s at 640x768; 8 s talking clip at 640x768: ~5-6 min; 17-19 GB peak |
| `qwen3-tts` (1.7B, 8-bit) | speech: 9 preset voices, designed voices, cloning | Apache-2.0 | 9.3 GB | 10 s of speech in 1.5-4.3 s (12 s first load), 4.2-4.7 GB peak |
| `ace-step-1-5` (turbo) | music: instrumentals and songs with lyrics | MIT | 10.1 GB | 30 s of music in 15-30 s (20 s first load), 16-18 GB peak |
| `musetalk` (1.5, fp16) | lip-sync existing video to new audio | MIT | 1.9 GB | ~10 frames/s (9 s of 640x768 in 27 s, 3.8 s of 1080x1296 in 13 s), 6.6 GB peak |
| `whisper-turbo` (large-v3-turbo) | transcription with word timings | MIT | 1.6 GB | 5 s clip in 0.7 s, 2.5 GB peak |

Models load from their saved 8-bit copies in about 2 s. bf16 is slower here (9.8 s per
Z-Image step, 33.6 GB peak) and 4-bit is slower still, so 8-bit is the default.
`kinokiln pull <engine>` (or `engines_pull` from Claude Code) installs an engine.
ACE-Step pins an older `transformers`, so it runs in its own Python environment
(`engines/envs/acestep`), created when it is first installed.

## Setup

Requires Rust, [uv](https://docs.astral.sh/uv/) and ffmpeg.

```bash
cargo build --release
target/release/kinokiln setup      # creates the Python worker environments
target/release/kinokiln doctor
target/release/kinokiln smoke      # generates a test image and prints the gallery URL
```

Open this folder in Claude Code and approve the `kinokiln` MCP server when asked. The daemon
starts on the first tool call.

## Configuration

`~/Kinokiln/config.toml` is created on first run:

| Key | Default | Meaning |
|---|---|---|
| `port` | 7788 | Daemon port (127.0.0.1 only) |
| `memory_budget_gb` | 26 | Unified memory workers may use; least-recently-used models are unloaded to fit |
| `idle_ttl_s` | 600 | Unload a model after this long unused |
| `allow_noncommercial` | false | Enable engines whose licence forbids commercial use (outputs are labelled) |
| `cancel_grace_s` | 3 | How long a cancelled job may take to stop before its worker is killed |
| `font` | (Avenir Next) | Font file for captions and titles in assembled videos |
