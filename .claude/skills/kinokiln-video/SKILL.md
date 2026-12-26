---
name: kinokiln-video
description: Make short video clips locally with Kinokiln (LTX-2.3 and MuseTalk on this Mac): text-to-video, animating a still or a character, camera moves, synchronized sound, talking clips where a person says a given voice line with matching lips, and dubbing existing video (new words on someone already filmed). Use when the user asks for a video, clip, shot, animation, reel/TikTok/ad footage, b-roll, a talking head, a presenter or spokesperson video, UGC with someone speaking to camera, lip-sync, dubbing, a translated or re-voiced video, changing what someone says in a video, or to animate, "bring to life" or make an image or character talk.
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

## Talking clips (lip-sync)

`video_generate(image=<portrait>, soundtrack=<voice line>, prompt=...)` makes the person
in the still say the line, with lips, jaw, blinks and head movement matched to it. The
clip takes the line's length and keeps the audio exactly as it was (it is not
regenerated). Without `image`, the prompt describes who is speaking.

1. Make the still: a clear, front-facing or three-quarter shot with the face large in
   frame and the mouth visible (no hand, mic or hair over it). For a character, use
   `image_generate(characters=[...])`.
2. Make the line with `speech_generate` (a character's saved voice, or a designed one)
   and check it with `audio_transcribe`. Use the dry voice: no music under it. Music goes
   in later, with `video_assemble`.
3. Call `video_generate(image=..., soundtrack=..., prompt=...)`. The prompt describes the
   delivery and the shot, not the words, and asks for the mouth to move: "She speaks to
   the camera, explaining a tip to a friend. Her lips and jaw move clearly with every
   word, and she smiles between sentences. Small natural head movements and blinks.
   Static camera, soft daylight." Do not ask for a constant expression ("smiling",
   "grinning"): the face holds it and the lips stop following the words, worst when the
   portrait already has a wide smile. Keep the camera still or slow; a talking head
   rarely needs a move.
4. Check the sync. You cannot hear the clip, so check the words that close the lips:
   `audio_transcribe(soundtrack, words=true)`, pick words with m, b or p ("my", "brew",
   "people"), and look at those moments with `assets_get(clip, frames_at=[...])`. The lips
   should be closed or just parting there, and open on open vowels ("hi", "I").

**Longer lines.** A clip holds about 8 s. For a longer line the result has
`soundtrack_note` and `soundtrack_out_s`: the clip ends in a pause in the speech, and the
next clip carries on from there.
- Make the next clip with `soundtrack_in_s=<soundtrack_out_s>` and `image=<the previous
  clip>`. A video passed as `image` starts from its last frame, so the shot continues.
- Join the clips with `video_assemble`: each clip `"mute": true`, cut end to end, and the
  whole line once as a `voice` track at `start_s` 0 with `out_s` = the last clip's
  `soundtrack_out_s`. This keeps the voice seamless and levelled, and lets you add
  captions and music.
- When the rest of the line is only trailing silence, there is no `soundtrack_note`: the
  clip already covers everything said.

Timing at 640x768: an 8 s talking clip takes about 6-7 minutes (about 11 GB peak), a 3 s one
about 2 minutes. A 10 s line in two clips is about 7 minutes, and joining them a few
seconds.

A video passed as `image` also continues an ordinary shot: the new clip starts where the
old one ended.

## Dubbing an existing video (lip-sync)

`video_lipsync(video, audio)` makes the person in a video say new audio: MuseTalk repaints
the mouth and jaw in every frame to match the speech, and the audio becomes the clip's
sound. Everything else (eyes, head movement, background) stays as filmed. It is fast:
about 10 frames a second (a 10 s clip in about 30 s), so try it before regenerating.

Use it to change a line, translate a clip, re-voice a talking clip, or put a voice-over
on a clip of someone talking. For a still image that should talk, use `video_generate`
with `soundtrack` instead (above): that animates the whole face and head.

- **The video:** one clearly visible face, mostly toward the camera, mouth not covered.
  Side profiles, a hand or mic over the mouth, or tiny faces fail or look wrong. Frames
  where no face is found are left as they are (`frames_without_face` in the result).
- **Lengths:** the result is as long as the audio (or `audio_in_s`-`audio_out_s` of it).
  A longer video is cut; a shorter one plays forward then backward, which shows on
  clips with big movements. Read `lipsync_note`; give a video at least as long as the
  line when you can (make it with `video_generate`, `duration_s` a little over the line).
- **The audio:** a dry voice, checked with `audio_transcribe`. Music goes on afterwards in
  `video_assemble`; keep the dubbed clip's own sound, which is the voice.
- **Check it** like a talking clip: words with m, b or p in `audio_transcribe(words=true)`,
  then `assets_get(clip, frames_at=[...])` at those times; lips should close there. Look
  for a ghost of the old mouth or a seam around the chin. Earrings or rings near the nose
  or mouth may look softer.
- To keep the rest of a longer video after the dubbed part, `video_assemble` the dub and
  then the original from `in_s` = the dub's length (the note gives the number).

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
`push-in-close` (medium shot to a close-up), `tilt-up`, `orbit-left`, `orbit-right`,
`crane-up`, `crane-down` (start from an `overhead` or `high-angle` still; can lose the subject), `whip-pan` (ends
in blur: cut there), `tracking`, `handheld`, `fpv-drone`.
LTX does not follow prompts for a tilt down, a sideways slide, a rack focus, a reveal from
behind an object, or walking behind someone (tested 2026-12): make those as a move on a
still (`motion` in `video_assemble`, `K.cam3` in a scene). Fast action such as running at
the camera breaks faces; use a moving still for it.
Pass one as `camera`. It appends a precise camera sentence to the prompt. Use one move
per clip.

## LTX-2.5 (optional)

`engine: "ltx-2-5"`, if `engines_list` shows it installed, takes the same calls and time.
Compared on five shots with one seed each (2026-12):

- **Better at keeping things as the still shows them:** a character walking into bright light
  kept its size and the colour of its clothes, where 2.3 shrank and bleached it. Fabric is
  sharper.
- **Worse at holding still:** the camera creeps in on `static` shots. Starting the prompt with
  "Static camera, fixed shot, no zoom." instead of the preset helps a little; longer
  instructions make it worse.

So stay with the default, and retry a shot on 2.5 when the subject changes or melts.

## Size, length, time

- `aspect`: `9:16` reels/TikTok/stories, `16:9` YouTube/web, `1:1` or `4:5` feeds.
  Without it, an image-to-video clip keeps the start image's shape.
- `duration_s`: default 5 (121 frames at 24 fps). It is snapped to the model's frame rule
  (8n+1 frames) and capped near 8 s. Longer pieces come from several clips joined with
  `video_assemble`.
- Default size is 768 px on the long side.
- Measured on this Mac for 5 s clips with sound: about 2.3 min at 768x448 (16:9) and
  about 3.4 min at 640x768 (4:5). Time grows with pixels x seconds. Other models are
  unloaded while a clip renders (it uses about 10 GB).
- Queue the clips of one film together: the prompts of clips already waiting are encoded
  in one pass, which saves several seconds on each clip after the first.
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
