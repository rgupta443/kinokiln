# Kinokiln

A local generative media studio for Apple Silicon, driven by Claude Code. You ask Claude
for images (and, in later milestones, video, voice and music); Kinokiln runs the models on
your Mac's GPU and keeps everything in a searchable library with a live gallery.

```
Claude Code ──stdio MCP──▶ kinokiln mcp ──HTTP──▶ kinokiln serve (daemon) ──NDJSON──▶ Python model workers (MLX)
                                                   │
                                                   ├─ job queue + SQLite (~/Kinokiln/kinokiln.db)
                                                   ├─ asset library (~/Kinokiln/assets)
                                                   └─ gallery  http://127.0.0.1:7788/
```

- **Rust** (`crates/kinokiln`): the MCP server, daemon, scheduler, worker supervisor, asset
  library, native image ops (SIMD resize, thumbnails, crop) and the gallery.
- **Python** (`engines/`): one worker process per loaded model, so memory is returned to
  macOS when a model unloads and a crash only fails one job.

## Status

Image generation, editing, upscaling, background removal (milestones 0 and 1),
consistent characters (milestone 1.5) and video clips with sound (milestone 2) work end to
end. Audio (voice, music) and editing clips together are next.

**Characters.** Save a person, mascot or product once (name, appearance, reference images)
and pass `characters: ["maya"]` when generating or editing. Kinokiln adds the references and a
line saying who is who, picks an engine that takes references, and tags the results so the
gallery can show every image of that character. Up to two or three characters per image.

| Engine | Task | Licence | Download | Measured on M4 Max (36 GB) |
|---|---|---|---|---|
| `z-image-turbo` (8-bit) | text to image | Apache-2.0 | 32.8 GB | ~50 s per 1024x1024 image (9 steps), 11.8 GB peak |
| `flux2-klein-4b` (8-bit) | edit, reference images, text to image | Apache-2.0 | 16.0 GB | ~45 s per 1024x1024 edit (4 steps), ~60 s with a reference, 10.1 GB peak |
| `seedvr2-3b` (8-bit) | upscale (output capped at ~4.2 MP) | Apache-2.0 | 7.3 GB | ~50 s for 1024 to 2048, 14.7-16.2 GB peak |
| `birefnet` | background removal (CPU) | MIT | 1.0 GB | ~4 s per image, up to 15 GB RSS; unloads after 30 s idle |
| `ltx-2-3` (4-bit, distilled) | text/image to video with sound | LTX-2 Community (free under US$10M revenue) | 28.6 GB | 5 s clip: ~135 s at 768x448, ~204 s at 640x768; 17-19 GB peak |

Models load from their saved 8-bit copies in about 2 s. bf16 is slower here (9.8 s per
Z-Image step, 33.6 GB peak) and 4-bit is slower still, so 8-bit is the default.
`kinokiln pull <engine>` (or `engines_pull` from Claude Code) installs an engine.

## Setup

Requires Rust, [uv](https://docs.astral.sh/uv/) and ffmpeg.

```bash
cargo build --release
target/release/kinokiln setup      # creates the Python worker environment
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
