---
name: kinokiln-video
description: Make short video clips locally with Kinokiln (LTX-2.3 on this Mac): text-to-video, animating a still or a character, camera moves, synchronized sound. Use when the user asks for a video, clip, shot, animation, reel/TikTok/ad footage, b-roll, or to animate or "bring to life" an image or character.
---

# Making video with Kinokiln

`video_generate` makes one clip (up to about 8 s) with a synchronized soundtrack, on this
Mac's GPU, with LTX-2.3. A clip takes minutes, so the call usually returns a job id. Tell
the user it is running and roughly how long it will take, then call `jobs_wait` with that
id (`timeout_s` up to 600). Do not resubmit.

The result's preview is a **contact sheet**: 4 frames taken across the clip, left to right
then top to bottom. Use it to judge motion, consistency and artifacts. You cannot watch
the clip itself; the user can, in the gallery.

## Text to video or image to video

- **Image to video is the default for anything that matters.** Make or pick the still
  first (`image_generate` or an existing asset), get the user's OK, then animate it with
  `video_generate(image=...)`. A still is cheap to iterate on; a clip is not.
- **Characters:** video does not take `characters` directly. Make a still with
  `image_generate(characters=[...])` (see `kinokiln-characters`), then animate that still.
- Text to video (no `image`) is fine for quick ideas, b-roll and atmosphere.

## Writing the prompt

Write one flowing paragraph of about 3 to 6 sentences, in the order things happen:
1. The main action in the first sentence ("A woman turns toward the window and smiles").
2. Specific movement and gestures, and what changes over the shot.
3. Appearance and setting. With a start image, keep this brief and describe what *moves*.
   Do not re-describe the image.
4. Camera: angle and movement, or pass a `camera` preset instead.
5. Light, colour and mood.
6. Sound: ambience, effects, music mood, and any speech in quotes with who says it
   ("she says softly, \"we made it\""). Pass `audio: false` for a silent clip.

Keep one continuous shot per clip; cuts belong in editing (`video_assemble`, see the
`kinokiln-edit` skill). Avoid on-screen text, which usually comes out garbled: add titles and
captions when assembling instead. Use plain, physical description rather than adjectives like "epic".

## Camera presets

`presets_list(kind="camera")`: `static`, `dolly-in`, `dolly-out`, `pan-left`, `pan-right`,
`tilt-up`, `orbit-left`, `orbit-right`, `crane-up`, `tracking`, `handheld`, `fpv-drone`.
Pass one as `camera`. It appends a precise camera sentence to the prompt. Use one move
per clip.

## Size, length, time

- `aspect`: `9:16` reels/TikTok/stories, `16:9` YouTube/web, `1:1` or `4:5` feeds.
  Without it, an image-to-video clip keeps the start image's shape.
- `duration_s`: default 5 (121 frames at 24 fps). It is snapped to the model's frame rule
  (8n+1 frames) and capped near 8 s. Longer pieces come from several clips joined with
  `video_assemble`.
- Default size is 768 px on the long side.
- Measured on this Mac for 5 s clips with sound: about 2.3 min at 768x448 (16:9) and
  about 3.4 min at 640x768 (4:5). Time grows with pixels x seconds. Other models are
  unloaded while a clip renders (it uses about 17-19 GB).
- Camera moves can overshoot: a `dolly-in` may end tighter than you want. Say where the
  move should end ("ending on a medium close-up of her face").

## Before handing it over

- Look at the contact sheet. Say honestly if something is off (warping hands or faces,
  a subject that melts or changes identity, motion that stalls), then offer to retry with
  a new `seed` or a more concrete motion description.
- Give the file path and gallery link. The user should watch it there, because the
  soundtrack is only in the file.
- **Licence:** LTX-2.3 outputs carry `license_conditions`. Commercial use is free only for
  organisations under US$10M annual revenue, and published content should be disclosed
  as AI-generated. Mention this when the user's purpose is commercial.
