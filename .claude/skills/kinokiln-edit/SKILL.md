---
name: kinokiln-edit
description: Edit and assemble finished videos locally with Kinokiln's video_assemble tool - clips, stills and title cards in order with cuts or transitions, voice-over, background music (auto-levelled and ducked), burned-in captions and text. Use when the user wants a finished ad, reel, TikTok, UGC video, product video, slideshow, trailer or explainer, to join or trim clips, add a voice-over, music, captions, subtitles, titles or a call to action to a video, or to reframe a video to 9:16, 1:1 or 16:9.
---

# Editing with Kinokiln

`video_assemble(timeline={...}, title=...)` renders an MP4 on this Mac, usually in a few
seconds (about 4 s for a 14 s vertical video). It needs no model and runs in the same
job queue as everything else. The result has:
- a contact sheet (4-9 frames across the video, with their times in `preview`);
- `loudness_lufs` and `true_peak_db`;
- `captions`: how many there are, and the first few chunks;
- `timeline`: where every clip and sound landed, and when the music ducks;
- `warnings`: problems to fix. These include a voice-over running past the end of the
  picture, someone in a clip talking while the voice-over plays (their lips move even when
  muted), and a caption still on screen during a fade to black.

Always read `warnings`, and look at the contact sheet before telling the user it is done.
To check a particular moment (a cut, a transition, a caption), call
`assets_get(asset_id, frames_at=[4.2, 4.5, 9.8])`. It shows the frames at exactly those
times.

## The timeline

```json
{
  "aspect": "9:16",
  "clips": [
    {"asset": "a_clip1"},
    {"asset": "a_still", "duration_s": 2.5, "motion": "zoom_in", "transition": "dissolve"},
    {"asset": "a_clip2", "in_s": 1.0, "out_s": 4.0, "fit": "blur"},
    {"color": "#101820", "duration_s": 2, "transition": "fade"}
  ],
  "audio": [
    {"asset": "a_voiceover", "start_s": 0.5},
    {"asset": "a_music"}
  ],
  "captions": {"style": "bold"},
  "texts": [
    {"text": "NEW", "position": "top", "size": "large", "end_s": 2},
    {"text": "Shop now", "start_s": 11, "style": "box"}
  ],
  "fade_out_s": 0.5
}
```

- **Clips** play one after another. A video plays whole unless `in_s`/`out_s` trim it.
  Images and colour cards last `duration_s` (default 3 s). Images get a slow `zoom_in`
  unless you set `motion` (zoom_out, pan_left, pan_right, pan_up, pan_down or none).
  `speed` 0.25-4 slows down or speeds up a video.
- **Transitions** are set on the clip that arrives: `cut` (default), `dissolve`,
  `fade` (through black), `fade_white`, `wipe_*`, `slide_*` or `zoom`. Each
  transition overlaps two clips, so it shortens the video by its length (default 0.5 s).
  A transition on the first clip fades it in from black.
- **Fit** applies when a clip's shape differs from the output: `cover` crops to fill
  (default), `contain` adds bars in `background`, and `blur` puts the whole clip over a
  blurred copy of itself. Use `blur` to put a 16:9 shot into a 9:16 video.
- **Focus** chooses what a `cover` crop keeps when the subject is off-centre:
  - `left`, `right`, `top`, `bottom` or a corner such as `top_left`;
  - or `"x,y"` from 0 to 1, for example `"0.25,0.5"` for a person left of centre.

  Zooms on images close in on that point. Check the crop in the contact sheet: a person
  cut in half means the focus is wrong.
- **Aspect** defaults to the first clip's shape. The short side is `resolution` (default
  1080). The frame rate defaults to the first video clip's.

## Sound

- `audio` tracks have a `role`: `voice`, `music` or `sfx`. A track from music_generate is
  music; any other track is voice unless you say otherwise.
- Voice and music are levelled to the same loudness. Music drops 12 dB while a voice
  plays (`duck_db`; 0 turns it off) and comes back up after it. A clip's own sound is
  ducked under a voice-over too; use `"mute": true` on a clip to drop its sound.
- The finished mix is set to -14 LUFS (`loudness_lufs`), with peaks kept under -1 dBTP.
  Use `volume_db` on a track only to change its balance against the others.
- Music that is longer than the video fades out at the end. Music that is shorter stops
  early, unless you set `"loop": true`. Better: make the music the right length with
  `music_generate(duration_s=<video length>)`, as an instrumental "with room for a
  voice-over".
- **Talking clips made in parts** (one line split across clips with `soundtrack_in_s`,
  see `kinokiln-video`): mute each clip, cut them end to end, and add the whole line once
  as a `voice` track at `start_s` 0 (or wherever the first clip starts), with `out_s` set
  to the last clip's `soundtrack_out_s` (the silence after it is dropped). The clips cover
  the line exactly, so lips and voice stay in sync.
- **The voice-over sets the length.** Make it first, read its `duration_s`, and plan the
  clips to cover it plus about 1 s. A voice cut off at the end is reported in `warnings`.

## Captions

`captions: {}` transcribes the voice tracks (or, if there are none, the clips' own speech)
and burns in the words. Transcription runs automatically and only once per file.

- `style`:
  - `bold` (default): big outlined capitals, 3 words at a time, with the word being spoken
    in yellow. Use it for social video.
  - `clean`: white text with a soft shadow.
  - `boxed`: white text on a dark box.
- `position`: bottom (default), center or top. Bottom sits above the app buttons on
  vertical video. Also: `size`, `max_words`, `highlight` (a colour, or "none"), `color`,
  `uppercase`.
- Check `captions.first` in the result. Whisper may mishear invented names: fix them
  with `"fix": {"blue lemon": "Lumen"}`.
- `lines`: write the captions yourself (`{text, start_s, end_s}`) when there is no speech,
  for example on-screen text for a silent product video.

## Text

`texts` are titles and calls to action.
- `position`: top, center (default), bottom or a corner.
- `size`: small, medium, large or huge.
- `style`: `title` (heavy and outlined), `box` (on `box_color`) or `plain`.
- Times are in seconds on the timeline; `\n` breaks lines.
- Keep it to a few words. Captions and texts can overlap, so put them in different places.

## A typical ad or reel

1. Write the script (about 2.5 words per second) and a shot list for it.
2. Make the voice: `speech_generate`, or a character's voice. Check it with
   `audio_transcribe`, and note how long it is.
3. Make the shots: stills with `image_generate` (characters keep people consistent), and
   2-3 key moments as clips with `video_generate` (each clip takes minutes). Stills with
   motion fill the rest cheaply.
4. Make the music: `music_generate`, instrumental, as long as the video.
5. Run `video_assemble` with `captions` and a closing text, then read the warnings and the
   contact sheet, and fix anything wrong.
6. Give the user the gallery link to watch and listen.

To change an edit, call `assets_get` on the result. Its `job_params.timeline` is the
timeline that was rendered: change it and run `video_assemble` again. Re-renders are cheap.

## Limits

- At most 10 minutes and 200 clips.
- Text appears and disappears without animation, apart from the highlighted word.
- Fonts come from macOS (Avenir Next). Set `font` in `~/Kinokiln/config.toml` to use another.
- An assembled video is only as commercial-safe as its parts. Its `commercial_ok` and
  `license_conditions` carry over from every clip and sound in it.
