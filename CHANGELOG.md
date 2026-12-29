# Changelog

What was added, and when.

## 0.1.1, not released yet

- **Setup connects the AI apps you use**, not only Claude Code: it finds Codex, VS Code, Cursor,
  Claude Desktop and LM Studio too, and asks which to connect. `kinokiln setup --connect` asks
  again, `--disconnect` undoes it, and `kinokiln doctor` shows what is connected. Now nothing is
  connected without asking, Claude Code included; what was connected before stays so.

## 0.1.0, 30 December 2026

The first public release. How it came together:

### 30 December 2026
- Three sample films in the README: a reel, an ad and a product demo.

### 28 December 2026
- **A plan to approve before a film is made**: the agent researches, writes the script shot by
  shot and saves it with the look, sources and sample pictures. You read and edit it on the
  project's page, colours and fonts included, and press Approve, or say so in the terminal.
  Until then Kinokiln makes only a few sample pictures for it; afterwards it makes the whole film
  without asking again, and the page shows how far each step is.
- **Learn from a reel or video**: paste a link, or drop a file on the page. Kinokiln finds the
  cuts, the pace, the movement and the words, the agent says why it works, and plans a new film
  with that structure: a new story and new characters, never a copy. Links need `yt-dlp`.
- Files can be dropped anywhere on the page, or added with the + button, to use them in the chat.
- **The chat can search the web** with Claude and OpenAI, to research a film. It shows its
  sources, counts the cost, and can be turned off in its settings.
- **Ready-made blocks for motion graphics**: titles, lower thirds, bar, line and ring charts, big
  numbers, steps, captions, phone and browser frames, transitions and logo endings, for
  wide, square and vertical films. Four looks to start from; every font, colour, size and corner
  can be changed, for the film or for one block.
- **Chat in the studio page**, for people without a coding agent: with your own Claude or OpenAI
  API key, a local model, or any service that speaks OpenAI's format. It shows about what it has
  cost, and counts down the credit you enter.
- A project starts as a draft with the first thing made for it (`project` on every tool that
  makes something) and collects its pieces. "Hide ingredients" then hides everything made for a
  finished film, used or not, and its older versions.
- **A film page for each project**: a player with every version, and the film's shots in order to
  jump to, change one by one in the chat, or hand to a coding agent.
- The studio page is easier to start with and get around: starting points for the usual things to
  make, clips that move under the pointer, sounds that play in place, downloads, next steps for
  whatever is open, and a Back button that works.
- The box at the bottom and the chat name the AI and model in use, with a menu to move between
  every connected service and its models. The chat asks before it removes a key.
- Fixed: browsers could not jump to a moment in a video, because files were only sent whole.
- Building from source needs Rust 1.94.1 or later.
- The README says how to connect Codex, VS Code, Cursor, Claude Desktop and LM Studio.
- Tools wait 50 seconds by default instead of 60, so agents that stop a call after a minute get an
  answer.

### 27 December 2026
- Kinokiln is licensed under Apache-2.0.
- The README has every install step, with what each one should show.
- `kinokiln doctor` lists optional models apart from the installed ones, no longer as `missing`.
- Fixed: building from source did not create the `kinokiln` command. `kinokiln setup --claude`
  now does, and the README has the full steps.
- Fixed: a hangup signal ended the studio with nothing in its log. In the background it now keeps
  running.
- The studio page says so while models are downloading.
- Fixed: the full-size originals of Z-Image Turbo and FLUX.2 klein stayed on disk after their
  smaller copies were saved, about 48 GB.
- Downloads are set to hold about 1 GB in memory at most.

### 26 December 2026
- **Installer**: one command installs, updates or removes Kinokiln. `kinokiln setup` suggests the
  models that fit the Mac's memory.
- **LTX-2.5** as an optional video engine. LTX-2.3 stays the default.
- Music needs 10.5 GB of memory instead of 28 GB, and the same seed gives the same song.
- Static video shots no longer show a tripod.

### 25 December 2026
- Video clips need about 9 to 10 GB of memory instead of 16 to 19 GB.
- The studio opens on finished films and hides unused takes.

### 23 December 2026
- **One-minute films**: a guided process from an idea to a finished film with a recurring
  character, in which every shot is generated video.
- Camera angles for stills, and new camera moves for video.
- The Mac stays awake while there are jobs.

### 14 December 2026
- **Motion graphics**: product demos, titles and animated UI from an HTML scene
  (`video_motion`).

### 10 December 2026
- The studio page rebuilt: navigation, selection, tags, search and a Trash that can be emptied.
- A logo.
- Fixed: FLUX.2 klein could not make an image without a reference image.

### 9 December 2026
- Kinokiln follows the Mac's memory: it unloads models when other apps need the room.
- Image models need less memory, and keep almost none between jobs.

### 8 December 2026
- **Drafts**: edits are saved as projects, can be revised, and keep every version.

### 4 December 2026
- **Dubbing**: someone in an existing video says new audio, with matching lips
  (`video_lipsync`).

### 3 December 2026
- **Talking clips**: a portrait says a voice line, with matching lips.

### 2 December 2026
- **Video editing**: clips, transitions, voice-over, music, captions and titles put together
  into a finished video (`video_assemble`).

### 30 November 2026
- **Video** from text or from a still image, with LTX-2.3.
- **Voices, music and transcription**, with Qwen3-TTS, ACE-Step 1.5 and Whisper.

### 29 November 2026
- **First version**: images made, edited, upscaled and cut out on the Mac, through an MCP
  server, with a studio page in the browser.
- **Characters** that stay the same from image to image.
