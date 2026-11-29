# Kinokiln

A local generative media studio (images, characters and video now; audio next) that runs
on this Mac's GPU, with Claude Code as the interface through the `kinokiln` MCP server.

## Using Kinokiln from Claude Code

- Tools are on the `kinokiln` MCP server: `image_generate`, `image_edit`, `image_transform`,
  `video_generate`, `jobs_wait`, `jobs_list`, `jobs_cancel`, `assets_*`, `characters_list`,
  `character_save`, `engines_list`, `presets_list`, `status`.
- Characters (saved people, mascots or products) keep a subject consistent: pass
  `characters: ["<id>"]` to `image_generate` / `image_edit`. See the `kinokiln-characters`
  skill.
- Video clips take minutes: `video_generate` usually returns a job id to follow with
  `jobs_wait`; the preview is a 4-frame contact sheet. See the `kinokiln-video` skill.
- Generation is queued and runs one job at a time. Calls wait up to `wait_s` (default 60 s);
  if a job is still running, call `jobs_wait` with the returned ids instead of resubmitting.
- Pass images as asset ids (`a_...`) or absolute paths; paths are imported automatically.
- Check `commercial_ok` on results before suggesting them for commercial use.
- The user watches results in the gallery at the `gallery` URL in every result.

## Layout

- `crates/kinokiln/` - the Rust binary: daemon (`serve`), MCP server (`mcp`), CLI.
  - `daemon/runner.rs` - queue, worker supervision, memory budget, cancel.
  - `daemon/submit.rs` - request -> job (engine choice, licence gating, params, seed).
  - `daemon/characters.rs` - saving characters; turning them into references + prompt text.
  - `daemon/api.rs` + `daemon/gallery/` - HTTP API and the gallery page (embedded).
  - `mcp/server.rs` - MCP tool definitions; `mcp/render.rs` - result formatting.
  - `library.rs`, `media.rs`, `store.rs` - assets on disk, native image ops, SQLite.
  - `video.rs` - ffprobe/ffmpeg: probing, frame grabs, contact sheets.
- `engines/` - Python (uv, 3.12) model workers. `manifest/*.toml` declares each engine;
  `src/kinokiln_worker/engines/*.py` implements it.
- `presets/<kind>/*.toml` - `style` presets (images) and `camera` moves (video).
- Runtime data lives in `~/Kinokiln` (`KINOKILN_HOME`), never in the repo.

## Adding an engine

1. Write `engines/manifest/<id>.toml` (tasks, features, licence, `commercial_ok`,
   `peak_memory_gb` (measure it; the scheduler budgets with it), weights, defaults,
   `impl = "module:Class"`, and optionally `idle_ttl_s` for engines that hold a lot of
   memory but reload quickly).
2. Implement the class in `engines/src/kinokiln_worker/engines/` subclassing
   `kinokiln_worker.base.Engine`; call `ctx.progress(step, total, stage)` between steps
   (it raises `Cancelled` when the job is cancelled) and write outputs into `ctx.out_dir`.
3. Add its Python dependencies to `engines/pyproject.toml` and run `uv lock`.

## Commands

```bash
cargo build --release                         # the MCP server runs target/release/kinokiln
cargo test                                    # unit + end-to-end (real daemon, fake engine)
cd engines && uv run pytest                   # worker protocol tests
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
