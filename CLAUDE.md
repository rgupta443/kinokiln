# Kinokiln

A local generative media studio (images, characters, video, speech, music,
transcription and editing) that runs on this Mac's GPU, with Claude Code as the
interface through the `kinokiln` MCP server.

## Using Kinokiln from Claude Code

- Tools are on the `kinokiln` MCP server: `image_generate`, `image_edit`, `image_transform`,
  `video_generate`, `video_lipsync`, `speech_generate`, `music_generate`, `audio_transcribe`,
  `video_assemble`, `video_motion`, `jobs_wait`,
  `jobs_list`, `jobs_cancel`, `assets_*`, `characters_list`, `character_save`,
  `projects_list`, `project_update`,
  `engines_list`, `presets_list`, `status`.
- Characters (saved people, mascots or products) keep a subject consistent: pass
  `characters: ["<id>"]` to `image_generate` / `image_edit`. See the `kinokiln-characters`
  skill.
- Video clips take minutes: `video_generate` usually returns a job id to follow with
  `jobs_wait`; the preview is a 4-frame contact sheet. With `soundtrack` (a voice line)
  the person in the start image says it, lips in sync. `video_lipsync` makes someone in
  an existing video say new audio (dubbing), in seconds. See the `kinokiln-video` skill.
- Audio previews are waveforms; Claude cannot hear. Check spoken words with
  `audio_transcribe`. Characters can carry a saved voice for `speech_generate`. See the
  `kinokiln-audio` skill.
- Finished videos (ads, reels, slideshows) come from `video_assemble`: a timeline of clips
  plus voice-over, music, captions and titles, rendered by the daemon with ffmpeg in
  seconds. Read the result's `warnings`. Pass `project` to keep an edit as a draft and
  revise it later with a JSON `patch` (`projects_list`, `project_update`; every render is
  a version). See the `kinokiln-edit` skill.
- Motion graphics (product demos, launch films, animated titles and UI) come from
  `video_motion`: a film written as an HTML scene and rendered by headless Chrome, silent;
  `stills_at` returns chosen moments at once for checking a scene. Music and voice-over
  are added with `video_assemble`. See the `kinokiln-motion` skill.
- A finished film of about a minute (script, stills, 15 generated clips, titles, voice, music)
  in 30-40 minutes of machine time: see the `kinokiln-minute` skill.
- Generation is queued and runs one job at a time. Calls wait up to `wait_s` (default 50 s);
  if a job is still running, call `jobs_wait` with the returned ids instead of resubmitting.
- Pass files as asset ids (`a_...`) or absolute paths; paths are imported automatically.
- Check `commercial_ok` on results before suggesting them for commercial use.
- The user watches results in the gallery at the `gallery` URL in every result.

## Layout

- `crates/kinokiln/` - the Rust binary: daemon (`serve`), MCP server (`mcp`), CLI.
  - `daemon/runner.rs` - queue, worker supervision, cancel; makes room before each job
    and gives idle models back under memory pressure.
  - `daemon/awake.rs` - keeps the Mac from idling to sleep while there are jobs.
  - `daemon/memory.rs` - the memory policy (budget from what macOS has available, which
    workers to unload, idle TTL under pressure). Pure functions, unit tested.
  - `sysmem.rs` - readings from macOS: available memory, pressure level, a process's
    real footprint (`Probe`; `Scripted` in tests).
  - `daemon/submit.rs` - request -> job (engine choice, licence gating, params, seed).
  - `daemon/characters.rs` - saving characters; turning them into references + prompt text.
  - `daemon/study.rs` - `video.study` jobs (`video_study`): fetching a link with yt-dlp, cuts and
    movement with ffmpeg; the words come from an `audio.transcribe` job queued after it. Asking
    again for the same video returns what is known.
  - `plan.rs` - a film's plan (the MCP schema of `project_update(plan=...)`). `daemon/projects.rs`
    holds the rule: a project whose plan is not approved gets only a few sample pictures
    (`may_make`, called from `submit`), and changing what the plan says asks again. The page's
    chat cannot approve a plan the person has not answered (`Plans` in `daemon/chat/mod.rs`).
  - `daemon/projects.rs` - drafts: saved assembly timelines, JSON Patch edits, versions. A
    draft starts with the first job that names it (`NewJob.project`); an asset's `project` is
    what it is a render of, `piece_of` what it was made for (hiding rules in `store.rs`).
  - `daemon/trash.rs` - emptying the Trash: deletes trashed assets and their files for
    good, keeping what a draft, a character or a waiting job still uses. Gallery only
    (`POST /api/trash/purge`); there is deliberately no MCP tool for it.
  - `daemon/assemble.rs` - `video.assemble` jobs: validation, auto-transcription for
    captions, rendering (no model worker).
  - `daemon/motion.rs` - `video.motion` jobs (no model worker) and the stills endpoint
    (`POST /api/motion/stills`, outside the queue).
  - `daemon/chat/` - the studio page's chat, on the person's own API key or a local model:
    the conversations and the agent loop (`mod.rs`), keys and settings (`settings.rs`; a
    key must never reach the page, a log or a saved chat), the providers (`llm.rs`,
    `claude.rs` with the `anthropic` SDK, `openai.rs`), costs (`spending.rs`: a price
    table to extend when a provider adds a model), and its tools (`tools.rs`: the MCP
    server run in-process, plus `read_guide` for the skills and `write_scene`). A new MCP
    tool shows up there by itself; give it a name in `gallery/chat.js` (`TOOL_NAMES`).
    Saved history is only ever added to: a model's signed reasoning is refused otherwise.
  - `daemon/api.rs` + `daemon/gallery/` - HTTP API and the gallery page: plain HTML, CSS and
    JS (`app.js` the library, `plan.js` a project's plan, `film.js` a project's player and shots, `chat.js` the chat; they
    load in that order), plus `logo.svg` (the mark, also the favicon; `assets/icon.svg` is its app-icon
    form). Release builds embed them; a debug build reads them from the source tree on
    every request, so `cargo run -- serve` shows page edits on reload.
  - `setup.rs` - `kinokiln setup`: which models to suggest for this Mac's memory, and asking
    which AI apps to connect. `agents.rs` - finding those apps and editing their settings (only
    Kinokiln's own entry; a file that cannot be parsed is left alone). `install.sh` runs setup; `scripts/package.sh` builds the
    archive that `install.sh` downloads.
  - `mcp/server.rs` - MCP tool definitions; `mcp/render.rs` - result formatting.
  - `library.rs`, `media.rs`, `store.rs` - assets on disk, native image ops, SQLite.
  - `video.rs`, `audio.rs` - ffprobe/ffmpeg: probing, frame grabs, contact sheets, waveforms.
  - `edit/` - assembly: timeline types (`timeline.rs`, the MCP schema), layout
    (`plan.rs`), ffmpeg graphs (`ffmpeg.rs`), caption chunking, text drawing and the text
    layer (`captions.rs`, `text.rs`, `overlay.rs`). Pure apart from ffmpeg, and unit tested.
  - `motion/` - rendering a scene page to video: `chrome.rs` starts headless Chrome on a
    throwaway profile and speaks the DevTools protocol over a pipe; `mod.rs` captures
    frames on several pages, averages captures into motion blur and feeds ffmpeg;
    `kit.js` is the helper library (`K`) injected into every scene, and is documented in
    the `kinokiln-motion` skill; `blocks.js` is the ready-made blocks (`B`: titles, charts,
    captions, frames, transitions) on top of it: change them and the skill together.
- `engines/` - Python (uv, 3.12) model workers. `manifest/*.toml` declares each engine;
  `src/kinokiln_worker/engines/*.py` implements it. Engines whose dependencies clash with
  the shared environment get their own uv project in `engines/envs/<name>` (manifest
  `env = "<name>"`; today only ACE-Step, which pins transformers 4.x).
- `presets/<kind>/*.toml` - `style` presets and `angle` (shot size, camera angle) for
  images, `camera` moves for video.
- Runtime data lives in `~/Kinokiln` (`KINOKILN_HOME`), never in the repo.

## Adding an engine

1. Write `engines/manifest/<id>.toml` (tasks, features, licence, `commercial_ok`,
   `peak_memory_gb` (the worker's footprint during a job, as a job's `peak_memory_gb`
   reports it; the scheduler budgets with it and raises it to what recent jobs used),
   weights, defaults, `impl = "module:Class"`, and optionally `idle_ttl_s` for engines
   that hold a lot of memory but reload quickly, or `mlx_cache_gb` if the engine is
   measurably slower with the global MLX cache cap).
2. Implement the class in `engines/src/kinokiln_worker/engines/` subclassing
   `kinokiln_worker.base.Engine`; call `ctx.progress(step, total, stage)` between steps
   (it raises `Cancelled` when the job is cancelled) and write outputs into `ctx.out_dir`.
   The worker loop returns cached MLX and MPS buffers to macOS after every job
   (`kinokiln_worker/memory.py`); engines do not need to.
3. Add its Python dependencies to `engines/pyproject.toml` and run `uv lock`. If they
   conflict with the shared environment, create `engines/envs/<name>/pyproject.toml`
   instead (dependencies only; `kinokiln_worker` is put on its `PYTHONPATH`) and set
   `env = "<name>"` in the manifest.
4. Download weights with `kinokiln_worker.download.pull_repos` into `~/Kinokiln/models/...`
   in the engine's `pull` task, and load only from there.

## Commands

```bash
cargo build --release                         # the MCP server runs target/release/kinokiln
cargo test                                    # unit + end-to-end (real daemon, fake engine)
cd engines && uv run pytest                   # worker and engine tests (stub models)
target/release/kinokiln doctor                  # check the installation
target/release/kinokiln smoke                   # one image end to end via the fake engine
target/release/kinokiln stop                    # stop the daemon (restarts on next tool call)
```

After changing Rust code, rebuild with `cargo build --release`; the MCP server restarts a
daemon from an older build automatically when it is idle.

## Conventions

- stdout of `kinokiln mcp` and of workers is a protocol channel: log to stderr only.
- Workers never receive large data over the pipe; they read and write files.
- Keep the MCP tool surface small; multi-step workflows belong in skills, not new tools.
