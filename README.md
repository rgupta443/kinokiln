<p align="center"><img src="assets/icon.svg" width="96" height="96" alt="Kinokiln"></p>

# Kinokiln

A local AI film studio for Macs with Apple Silicon, driven by the AI you choose. Ask for images,
video clips, voice-overs, music or a finished film in plain words: the AI plans the work, and
Kinokiln makes everything on your Mac's GPU and keeps it in a searchable library with a live
gallery.

Use it with whichever AI you like:

| Your AI | How |
|---|---|
| **A coding agent**: Claude Code, Codex, VS Code (Copilot), Cursor and others | Kinokiln is a standard MCP server: [connect your agent](#other-ai-agents) |
| **Claude or OpenAI, with an API key** | The [chat in the studio page](#chat-in-the-studio); no agent needed |
| **A local model**: LM Studio, Ollama | The same chat, with no key and no cost |

```
Your AI agent ──stdio MCP──▶ kinokiln mcp ──HTTP──▶ kinokiln serve (daemon) ──NDJSON──▶ Python model workers (MLX)
                                                     │
Chat in the studio page ─────────────────────────────┤
                                                     ├─ job queue + SQLite (~/Kinokiln/kinokiln.db)
                                                     ├─ asset library (~/Kinokiln/assets)
                                                     └─ gallery  http://127.0.0.1:7788/
```

- **Rust** (`crates/kinokiln`): the MCP server, daemon, scheduler, worker supervisor, asset
  library, native image ops (SIMD resize, thumbnails, crop), video assembly (ffmpeg
  graphs, caption and title drawing) and the gallery.
- **Python** (`engines/`): one worker process per loaded model, so memory is returned to
  macOS when a model unloads and a crash only fails one job.

## Samples

Made with Kinokiln on one Mac. GitHub starts videos muted: press play, then the speaker for sound.

<table>
<tr>
<td rowspan="2" width="36%">

**Reel**: 30 Minutes or It's Free, 19 s

https://github.com/user-attachments/assets/91ef54c7-83c4-4b4f-bc51-8bd949a5ef24

</td>
<td width="64%">

**Ad**: Ember & Rind, a made-up soda, 18 s

https://github.com/user-attachments/assets/e5056564-c827-4a21-a76b-a7f3155248de

</td>
</tr>
<tr>
<td>

**Product demo**: Kinokiln itself, 20 s

https://github.com/user-attachments/assets/22ec693b-8158-4870-9266-d1014d699aa7

</td>
</tr>
</table>

The pictures, clips, voices and music are AI-generated. The product demo is motion graphics: it
redraws the studio page and shortens the waiting. The reel took 36 minutes of machine time.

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

**Audio.** The AI cannot hear, so audio results come with a waveform preview and a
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

**Motion graphics.** `video_motion(scene)` renders a film written as an HTML page: a
product demo, a launch video, animated titles, charts or interface, with exact text and the
product's own fonts and colours, which video models cannot do. The page draws any moment
from the time alone (a small kit, `K`, supplies easing, springs, word reveals, pointer
paths, camera moves and scenes; ready-made blocks, `B`, supply titles, charts, captions,
phone and browser frames, transitions and endings in the film's look), and headless Chrome captures every frame on four pages at
once; six captures across each frame's shutter are averaged into motion blur, and frames
where nothing moves are captured twice instead. A 42 s film at 1080p takes about 2.5
minutes. `stills_at` returns chosen moments as one sheet in two or three seconds, which
is how a scene is checked while it is written, and a `<video>` in the page is stepped
frame by frame, so a screen recording can sit inside a designed scene. It needs Chrome,
Chromium, Edge or Brave; the browser runs on a throwaway profile and talks to the daemon
over a pipe, not a port. The `kinokiln-motion` skill carries the method, from reading a
product's brand to a finished film with music.

**Drafts.** Pass `project` to `video_assemble` and the edit is saved as a draft. Later
changes are sent as JSON Patch operations on the saved timeline ("swap clip 3", "new
closing line") instead of the whole timeline, every render is kept as a numbered version,
and any version can be put back. The gallery lists drafts in its sidebar; click one to
see its renders.

**Gallery.** The page at the daemon's address is where you look at, sort out and clean up
what was made:

- It opens on **Films**: the newest version of each project, and edits and motion graphics
  made outside one. (With no films yet, it opens on all media.) The buttons above them (one-minute
  film, picture, talking person, music and so on) start a request for you to finish in words.
- **A film starts with a plan.** Its page shows the idea, the script shot by shot, the
  characters, the look, the voice and music, and where the facts come from. Change any words,
  colours or fonts right there, press **Ask for changes**, or press **Approve**. Until you do, only
  a few sample pictures can be made for it. Then the page shows how far the pictures, clips,
  voice, music and film are. In a terminal the agent shows you the same plan, and you answer it
  there. Single pictures and clips need no approval.
- **Learn from a reel.** Paste the link of a reel or video in the box at the bottom, or drop its
  file on the page (in a terminal, give the agent the link or the file). Kinokiln measures its
  shots, pace and words on this Mac, and the plan borrows how it is built, with a new story and new
  characters. Links need `brew install yt-dlp`, and private posts do not work; a file always does.
- If an agent in a terminal wrote the plan and you approve it on the page, tell that agent to go
  on: a page cannot wake it. Or press **Make it here in the chat**.
- A project starts as a **draft** in the sidebar with the first thing made for it, and its page
  fills up with every image, clip, voice line and song as they are made.
- A finished project shows its **film**: a player with every version to choose from, and a
  download. Turn off "Hide ingredients" to see its **shots in order** and everything made for it.
  Click a shot to jump to it, then "Change this shot" to say in the chat what should be
  different, or "Copy for your agent" to paste the request into Claude Code or another agent.
- The sidebar is the way around: films, all media or one kind, what you starred, each project
  (draft), each character, your own tags, and the Trash, with a count beside each. The
  Mac's memory, pressure level and loaded models sit at the bottom.
- The library is grouped by day in rows that keep every picture's shape, newest first (or
  oldest, or best rated), at the thumbnail size you choose. A finished video is assembled
  from pieces (start frames, short clips, voice lines, music), and each piece is kept so
  the edit can be revised. "Hide ingredients", on unless you turn it off, leaves only
  results: it hides whatever a later result was made from, everything made for a project that
  has a film (used in it or not), other takes, and older versions of a film. What you starred
  and did not use stays. The pieces are one click away under "Made from" in the result's details, and a search, a tag or a
  character always shows everything.
- Click a tile's circle (or shift-click for a range, or "Select" beside a day) to act on
  many at once: star, tag, or move to the Trash. Deleting can be undone, and the Trash
  keeps the files so anything can be put back.
- "Empty Trash" (or "Delete permanently" on a selection in the Trash) deletes the files
  from disk and says first how much space that frees. It cannot be undone, and it is only
  in the gallery: the MCP tools can move things to the Trash but never empty it. Anything
  a draft, a character or a waiting job still uses stays in the Trash and is named, so
  emptying it cannot break a later render; a finished result just stops listing a deleted
  piece under "Made from".
- Rest the pointer on a clip to see it move, and press play on a sound to hear it.
- A tile opens the details: play it, download it, start the next step (animate a picture, change
  it, use it in a film), give it a title, rate it, add or remove tags, see what
  it was made from and what used it, and step through the library with the arrow keys.
- The job in progress shows above the library with its progress and a Cancel button;
  "Activity" opens the history, with failures and their errors.

| Engine | Task | Licence | Download | Measured on M4 Max (36 GB) |
|---|---|---|---|---|
| `z-image-turbo` (8-bit) | text to image | Apache-2.0 | 32.8 GB | ~50 s per 1024x1024 image (9 steps), 10.5-12.2 GB peak, 0.5 GB held idle |
| `flux2-klein-4b` (8-bit) | edit, reference images, text to image | Apache-2.0 | 16.0 GB | ~45 s per 1024x1024 edit (4 steps), ~60 s with a reference, 10-10.5 GB peak (12.8 GB with four input images), 0.4 GB held idle |
| `seedvr2-3b` (8-bit) | upscale (output capped at ~4.2 MP) | Apache-2.0 | 7.3 GB | ~50 s for 1024 to 2048, 14.7-16.2 GB peak |
| `birefnet` | background removal (CPU) | MIT | 1.0 GB | ~4 s per image, up to 15 GB RSS; unloads after 30 s idle |
| `ltx-2-3` (4-bit, distilled) | text/image to video with sound | LTX-2 Community (free under US$10M revenue) | 28.6 GB | 5 s clip: ~135 s at 768x448, ~204 s at 640x768; 8 s talking clip at 640x768: ~6-7 min; ~10 GB peak (~11 GB for the longest talking clips), 0.3 GB held idle |
| `ltx-2-5` (4-bit, distilled), optional | the same; ask for it with `engine` | LTX-2.x Community (free under US$10M revenue); gated on Hugging Face | 28.7 GB | 4 s clip at 704x384: ~91 s, 9.2-9.9 GB peak (12.2 GB when it reads several prompts) |
| `qwen3-tts` (1.7B, 8-bit) | speech: 9 preset voices, designed voices, cloning | Apache-2.0 | 9.3 GB | 10 s of speech in 1.5-4.3 s (12 s first load), 4.9-5.5 GB peak, 3.5 GB held idle |
| `ace-step-1-5` (turbo) | music: instrumentals and songs with lyrics | MIT | 10.1 GB | 30 s of music in 17-20 s (12 s first load), 10.5 GB peak (12.9 GB for 4 minutes), 3.7 GB held idle |
| `musetalk` (1.5, fp16) | lip-sync existing video to new audio | MIT | 1.9 GB | ~10 frames/s (9 s of 640x768 in 27 s, 3.8 s of 1080x1296 in 13 s), 6.6 GB peak |
| `whisper-turbo` (large-v3-turbo) | transcription with word timings | MIT | 1.6 GB | 5 s clip in 0.7 s, 2.5 GB peak |

Peaks for Z-Image, FLUX.2 klein, LTX-2.3, Qwen3-TTS and ACE-Step are the worker's whole footprint as
macOS counts it (what a job's `peak_memory_gb` reports); the others are still MLX's own
count, which runs a few GB lower. Models load from their saved 8-bit copies in about 2 s. bf16 is slower here (9.8 s per
Z-Image step, 33.6 GB peak) and 4-bit is slower still, so 8-bit is the default.
`kinokiln pull <engine>` (or `engines_pull` from your agent) installs an engine.
ACE-Step pins an older `transformers`, so it runs in its own Python environment
(`engines/envs/acestep`), created when it is first installed.

## Memory

On Apple Silicon the GPU has no memory of its own: model weights and GPU buffers are the
Mac's unified memory, so a loaded model competes with every other app. (Nothing here uses
the Neural Engine; MLX and PyTorch run on the GPU.) Kinokiln keeps `memory_reserve_gb` free
for the rest of the Mac instead of filling a fixed budget:

- **The budget follows the machine.** Before each job the daemon reads what macOS can
  give without compressing or swapping other apps (free memory plus file cache), and
  unloads least-recently-used models until the job's expected peak fits beside the
  reserve. `memory_budget_gb` is only the ceiling.
- **Measured, not estimated.** A worker counts for its real footprint, GPU buffers
  included (what Activity Monitor shows), and an engine's expected peak rises to what its
  recent jobs used.
- **Idle models hold only their weights.** Workers return cached GPU buffers to macOS
  after every job, and cap MLX's buffer cache at `mlx_cache_gb` while running.
- **Music goes through one part at a time.** ACE-Step's song planner, prompt encoders,
  diffusion decoder and VAE are each loaded for their step and dropped after it, and the
  decoder keeps the 16-bit weights it ships with. The music is the same: 10.5 GB peak
  instead of 28 GB, 3.7 GB idle instead of 19 GB.
- **Image models hold a part only while it is needed.** Z-Image Turbo and FLUX.2 klein
  (`low_memory = true` in their manifests) open the model for each job, drop the text
  encoder once the prompt is encoded and the transformer before the image is decoded, and
  keep nothing between jobs. With the cache cap, Z-Image Turbo peaks at 10.5-12.2 GB
  instead of 17-18 GB and holds 0.5 GB idle instead of 16 GB; FLUX.2 klein peaks at
  10 GB instead of 13.3 GB. The pixels are the same, and opening the model from its saved
  copy adds about 2 s per image.
- **Pressure gives memory back.** While macOS reports memory pressure, idle models unload
  after `pressure_idle_ttl_s` instead of `idle_ttl_s` (at once when it is critical), and a
  running job unloads the models it is not using. They reload when next needed.

A model that does not fit even alone still runs, with macOS compressing or swapping; close
other apps to speed it up. `status` (and `kinokiln doctor`) show the Mac's available memory,
its pressure level and the budget in force.

## Unattended renders

While there are jobs, Kinokiln keeps the Mac from idling to sleep, on battery too, and lets go
when the queue is empty (`keeping_awake` in `status`). The display may still turn off.
Closing the lid still puts the Mac to sleep; the job continues when it wakes.

## Install

Eight steps. Run them in Terminal, in order; each says what you should see before you go on.
The program takes a few minutes. The models are the long part: about 98 GB to download for the whole
suggested set, which took 40 to 55 minutes on the Mac Kinokiln is developed on. They take
64 GB once installed, because some are saved in a smaller form.

You need a Mac with Apple Silicon (M1 or later), macOS 14 or later, and 110 GB of free disk
space for the whole suggested set. What to expect from its memory:

| Memory | What to expect |
|---|---|
| 36 GB | What Kinokiln is developed and measured on |
| 24 GB | Every model should fit; not tested yet |
| 16 GB | Images and video should run with other apps closed; upscaling needs more. Not tested yet |
| 8 GB | Speech and transcription only |

### Step 1. Apple's command line tools

```bash
xcode-select --install
```

A window opens; choose Install and wait for it to finish. If it says the tools are already
installed, go on.

### Step 2. Homebrew

```bash
/bin/bash -c "$(curl -fsSL https://raw.githubusercontent.com/Homebrew/install/HEAD/install.sh)"
```

At the end it prints "Next steps" with commands to copy and run. Do that, then check:

```bash
brew --version
```

You should see `Homebrew` and a version number.

### Step 3. uv and ffmpeg

uv manages Python for Kinokiln; ffmpeg reads and writes video and sound.

```bash
brew install uv ffmpeg
uv --version
ffmpeg -version | head -1
```

You should see a version of each.

### Step 4. Your AI

Choose what will drive Kinokiln. You can use more than one, and change your mind later.

- **Claude Code:** install it now, as below; step 5 then connects it for you.
- **Codex, Cursor, VS Code, LM Studio or another agent:** go on to step 5, and connect it after
  step 7, as in [Other AI agents](#other-ai-agents).
- **No agent:** go on to step 5. The [chat in the studio page](#chat-in-the-studio) works with a
  Claude or OpenAI key, or a local model.

For Claude Code: install [Claude Code](https://claude.com/claude-code) and sign in, then check:

```bash
claude --version
```

[Google Chrome](https://www.google.com/chrome/) is optional: Kinokiln uses it, in the
background, to render motion graphics.

### Step 5. Kinokiln

This installs the ready-made program. To build it yourself instead, follow
[Build from source](#build-from-source), then come back to step 6.

```bash
curl -fsSL https://github.com/rgupta443/kinokiln/releases/latest/download/install.sh | bash
```

This downloads the program into `~/Kinokiln/app`, creates its Python environment, and adds the
`kinokiln` command and the skills: guides that teach your AI to make good pictures and films. You
should see `Command ready`, or `Command linked` with a line to run.

What happens next depends on your AI:

| Your AI | Connecting it |
|---|---|
| Codex, VS Code (Copilot), Cursor, LM Studio or another agent | One command or setting, after step 7: see [Other AI agents](#other-ai-agents) |
| Claude Code | Done for you: you should see `Claude Code connected` |
| The chat in the studio page | Nothing to connect; choose a service or a local model when you [first open it](#chat-in-the-studio) |

Setup mentions Claude Code even if you use something else. A note that it was not found is fine.

### Step 6. The models

Setup then lists every model with its size, marks the ones suggested for your Mac's
memory, and asks:

```
Download the suggested ones now? [yes / no / names from the list]
```

- `yes` downloads the suggested set: pictures and edits, video, voices, music and transcription.
  It leaves out four optional models, for dubbing, background removal, upscaling and a newer video
  model. You can add those at any time: see [More models](#more-models).
- Names, such as `z-image-turbo qwen3-tts`, download only those.
- `no`, or just Return, downloads nothing. Run `kinokiln setup` later to be asked again.

Watch the progress at <http://127.0.0.1:7788/>. That page is the studio, where your films,
images and sounds appear; it runs on your Mac only. When you see `Kinokiln is installed`,
go on. (From source, that line does not appear: go on when setup ends and the prompt is back.)

### Step 7. Check it

```bash
kinokiln doctor
```

The checks should start with `ok`, and the models you chose should be under `Models installed`.
Those under `Optional, not installed` are extras you can add later (see
[More models](#more-models)). A `note` is information, not a problem. If the command is not found,
run this and open a new Terminal window:

```bash
echo 'export PATH="$HOME/.local/bin:$PATH"' >> ~/.zprofile
```

### Step 8. Make something

Open your AI: a **new** session in Claude Code, Codex or your other agent (one that was already
open does not have the tools), or the studio page at <http://127.0.0.1:7788/>, where you write in the
box at the bottom (see [Chat in the studio](#chat-in-the-studio)).

Ask for a picture first:

> Use Kinokiln to make a picture of a red fox in the snow.

It should appear in the studio in about a minute. Then try a clip:

> Animate that picture: the fox turns its head and snow starts to fall.

### More models

These are optional and not in the suggested set, so `kinokiln doctor` lists them as not installed
until you add them. Install one with its name, or ask your AI to:

```bash
kinokiln pull musetalk
```

| Name | What it adds | Size |
|---|---|---|
| `musetalk` | Dubbing: new words for someone already filmed | 1.9 GB |
| `birefnet` | Background removal | 1 GB |
| `seedvr2-3b` | Upscaling | 7.3 GB |
| `ltx-2-5` | A newer video model | 28.7 GB |

`ltx-2-5` needs a free [Hugging Face](https://huggingface.co) account:

1. Sign in, open <https://huggingface.co/dgrauet/ltx-2.5-mlx-q4> and accept its terms.
2. Create a token with read access at <https://huggingface.co/settings/tokens>.
3. Save it on your Mac, then install the model:

   ```bash
   uvx --from huggingface_hub hf auth login
   kinokiln stop
   kinokiln pull ltx-2-5
   ```

### Update or remove

To update, run the command of step 5 again; your films and models stay. To remove the program:

```bash
bash ~/Kinokiln/app/install.sh --uninstall
```

If you built from source, see [Build from source](#build-from-source) for both.

That leaves your films, projects and models in `~/Kinokiln`. Delete that folder to remove them too.

## Chat in the studio

The studio page has its own assistant, for people who do not use a coding agent. Open
<http://127.0.0.1:7788/> and write in the box at the bottom, "What would you like to make?", or
choose **Chat** at the top. The first time, it asks which service should do the
thinking:

| Service | What you need | Cost |
|---|---|---|
| Claude | An [Anthropic API key](https://platform.claude.com/settings/keys) | Anthropic bills your account for what the chat reads and writes |
| OpenAI | An [OpenAI API key](https://platform.openai.com/api-keys) | OpenAI bills your account in the same way |
| Local or other | The address of a service that speaks OpenAI's format, such as LM Studio (`http://127.0.0.1:1234/v1`), Ollama (`http://127.0.0.1:11434/v1`) or OpenRouter | Free on your own Mac |

Pictures, video and sound are always made on your Mac and cost nothing. With Claude or OpenAI, the
thinking happens on their servers, so the chat needs a key even though Kinokiln runs on your Mac.
For no key and no cost, use a local model.

**To get a Claude key:**

1. Open the [API keys page](https://platform.claude.com/settings/keys) and choose **Create key**.
2. When it asks where your code runs, choose **Somewhere else** ("Use an API key, including with
   tools that require one"). "Your own machine" signs in with Anthropic's `ant` command-line tool
   instead, which the chat does not support yet.
3. Copy the key when it is shown, and paste it in the chat's settings in the studio, nowhere else.

Creating a key is free. What the chat uses comes off the credit on your Anthropic account, which
you can see and top up on its [billing page](https://platform.claude.com/spending/billing).

If the page does not open, for example after restarting the Mac, start the studio with
`kinokiln start` (a coding agent does this by itself).

- Say what you want in plain words. Results appear in the chat and in the library, with the
  progress of whatever is being made. The chat can do everything a coding agent can do with Kinokiln.
- It goes on working if you close the page. **Stop** ends the reply and cancels what it is making.
- To start from something you made, open it and choose **Change it** or another
  next step. To use a file from
  elsewhere on the Mac, drop it on the page or add it with the **+** button.
- **Choose the AI** from the menu in the box at the bottom, or at the top of the chat. It lists the
  models of every service you have connected, so you can move between Claude, OpenAI and a local
  model in one click, without pasting a key again. "Settings" beside it is for keys and credit.
- Claude starts with Opus 5.6, OpenAI with the newest chat model your account has, and a local
  service with the first one it lists. Another model of the same service answers from the next
  message on. Another service starts a new chat: earlier ones stay under **History** and go on
  only with the service they began with.
- The line under the chat shows about what it has cost, and the credit left. Click it for more: see
  "Spending and credit" below. Each new chat starts by reading about 13,000 tokens of instructions; a one-minute film takes many
  steps and reads far more.

**The web.** With Claude and OpenAI the chat can search the web and read pages, mostly to research
a film's plan, and lists its sources under the reply. Both charge about one cent a search, which
the chat counts. Turn it off in the chat's settings. A local model plans without the web.

**Your key** is kept in `~/Kinokiln/chat.json`, which only your user account can read. It is sent
only to the service it belongs to, and never shown again in the page; "Remove key" in the chat's
settings deletes it. What you write, and small previews of the results if the model can look at
pictures, go to the service you chose. Chats are saved in `~/Kinokiln/chats`.

**Spending and credit.** Anthropic and OpenAI do not let an app read the credit on your account. So
the chat adds up what its own replies cost, from the published prices, and you can enter the credit
you have now (say $100) to have it count down. These are estimates: replies you stop halfway,
models whose price Kinokiln does not know, and anything else that uses your account are not
counted. The settings link to the exact balance. With OpenRouter you see its own figures.

**Local models** need to be able to call tools and to have a context of 32,000 tokens or more
(LM Studio and Ollama use less unless you raise it). They share the Mac's memory with Kinokiln's
models, and small ones make more mistakes.

## Other AI agents

Finish steps 1 to 7 first. Every agent below starts the same program, `kinokiln mcp`, and shares
the same models, films and studio page. The agent must run on this Mac: a chat website or a cloud
agent cannot reach Kinokiln.

**Codex**

```bash
codex mcp add kinokiln -- "$HOME/.local/bin/kinokiln" mcp
mkdir -p ~/.agents/skills
ln -sfn ~/.claude/skills/kinokiln-* ~/.agents/skills/
```

The last two lines give Codex Kinokiln's skills, the guides for making good pictures and films.
Codex gives up on a tool after 60 seconds. To let it wait for a clip in one go, open
`~/.codex/config.toml` and add the last line here:

```toml
[mcp_servers.kinokiln]
command = "/Users/you/.local/bin/kinokiln"
args = ["mcp"]
tool_timeout_sec = 660
```

Check with `codex mcp list`, then start a new Codex session.

**VS Code (Copilot)**

```bash
code --add-mcp "{\"name\":\"kinokiln\",\"command\":\"$HOME/.local/bin/kinokiln\",\"args\":[\"mcp\"]}"
```

**Cursor, Claude Desktop and LM Studio**

Print the settings with your own folder filled in:

```bash
cat <<END
{
  "mcpServers": {
    "kinokiln": { "command": "$HOME/.local/bin/kinokiln", "args": ["mcp"] }
  }
}
END
```

Put them in the agent's settings file, then restart it. If the file already has `mcpServers`, add
only the `kinokiln` line inside it.

| Agent | Settings file |
|---|---|
| Cursor | `~/.cursor/mcp.json` |
| Claude Desktop | `~/Library/Application Support/Claude/claude_desktop_config.json` |
| LM Studio | In the app: Program tab, Install, Edit mcp.json |

Most other agents that support local (stdio) MCP servers take the same command and arguments.

**Local models** (LM Studio and others). Choose a model that can call tools. The list of
Kinokiln's tools alone takes about 10,000 tokens, so give it a context of 32,000 or more. The
model also shares the Mac's memory with Kinokiln's: on 36 GB, use a small one.

**What has been tried.** Kinokiln is developed with Claude Code. Codex connects and finds all the
tools and skills, and the VS Code command writes the right settings; making a film from start to
finish has only been done with Claude Code. The others follow those agents' own documentation.

To disconnect Codex: `codex mcp remove kinokiln && rm ~/.agents/skills/kinokiln-*`. For the others,
delete the `kinokiln` entry.

## Build from source

Do steps 1 to 4 of the [install](#install) first. You also need [Rust](https://rustup.rs) 1.94.1 or
later (`rustc --version` shows yours). Then, in place of step 5:

```bash
git clone https://github.com/rgupta443/kinokiln.git
cd kinokiln
cargo build --release
target/release/kinokiln setup --claude   # Python environment, `kinokiln` command, skills, models
```

Use `--claude` whichever AI you have: it adds the command and the skills, and connects Claude Code
only if it is installed. Setup asks which models to download, as in step 6. Go on from there. `kinokiln smoke` makes a test
image without any model, to check the program alone.

Keep the folder: the program runs from it. If `kinokiln` is not found, run the line that setup
printed, or use `target/release/kinokiln` from this folder.

To update, or after changing the code:

```bash
git pull
cargo build --release
target/release/kinokiln setup --claude
```

To remove the program:

```bash
kinokiln stop
claude mcp remove --scope user kinokiln   # only if you use Claude Code
rm ~/.claude/skills/kinokiln-* ~/.local/bin/kinokiln
```

Then delete the source folder. Your films, projects and models stay in `~/Kinokiln`.

`scripts/package.sh` builds the archive that `install.sh` downloads. A release carries that
archive, its `.sha256` and `install.sh`.

## Configuration

`~/Kinokiln/config.toml` is created on first run:

| Key | Default | Meaning |
|---|---|---|
| `port` | 7788 | Daemon port (127.0.0.1 only) |
| `memory_budget_gb` | 70% of RAM | Ceiling on the unified memory workers may hold (see [Memory](#memory)) |
| `memory_reserve_gb` | 3 | Memory kept available for macOS and other apps; workers use what is free beyond it |
| `idle_ttl_s` | 600 | Unload a model after this long unused |
| `pressure_idle_ttl_s` | 60 | The same while macOS is under memory pressure (0 s when it is critical) |
| `mlx_cache_gb` | 4 | Cap on each worker's cache of freed GPU buffers; lower saves a little memory and costs speed |
| `allow_noncommercial` | false | Enable engines whose licence forbids commercial use (outputs are labelled) |
| `cancel_grace_s` | 3 | How long a cancelled job may take to stop before its worker is killed |
| `font` | (Avenir Next) | Font file for captions and titles in assembled videos |

## Licence

Kinokiln's code is under the [Apache License 2.0](LICENSE), copyright 2026 Rahul Gupta.

The AI models are not part of it. Each is downloaded from its makers and keeps its own licence,
shown in the table above. LTX-2.3 and LTX-2.5 are not open source: commercial use is free only
for organisations with less than US$10M a year in revenue, and their licences do not allow
products that compete with Lightricks. Read a model's licence before you use what it makes
commercially.
