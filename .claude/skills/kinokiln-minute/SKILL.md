---
name: kinokiln-minute
description: Make a finished film of about one minute locally with Kinokiln - a story, narrated explainer or character film with one recurring character, in which every shot is generated video, with voice-over, music, titles and captions. Takes about 30-40 minutes of machine time. Use when the user asks for a one-minute video, a short film, a narrated story, a 45-75 second reel or explainer with a consistent character, or a complete video from one idea, rather than a single clip.
---

# A one-minute film

A film is **15 generated shots of 4 s**, cut to a narration. Expect 30-40 minutes of machine
time: about 5 minutes for voice, music and stills, 25-30 for the clips (100-120 s each), and
seconds to assemble. Tell the user that before starting.

Do not swap shots for moving stills to save time unless the user asks for a faster, cheaper
film: a mix of four 3 s shots, seven moving stills and animated titles takes about ten
minutes.

Other skills hold the detail: `kinokiln-characters`, `kinokiln-video`, `kinokiln-motion`,
`kinokiln-edit`, `kinokiln-audio`.

## 1. Write it (no GPU)

- Script: 55-75 words in 7 lines, so there is room between lines.
- Shot list: 15 shots. For each: `angle`, action, light and place, and how it moves. Change
  the shot size or the angle at every cut.
- One LOOK sentence (medium, palette, light) starts every still's prompt, word for word. If
  the light changes in the story (sun to rain), write a second LOOK for that part: a sunny
  LOOK overrides "rain" in the shot's prompt.
- Repeat clothes and place in every prompt. For interiors add "fully indoors, walls and
  ceiling around, no sky", or some shots come out in a courtyard.
- Small, slow action: a look, a breath, a slow walk, a smile. Fast action breaks faces.
- Show the user the script and shot list if they have not already settled them.

## 2. Voice, music and all the stills

Queue them together with `wait_s: 0`, then `jobs_wait`:
- `speech_generate` for each line, one voice; `music_generate` a little longer than the
  film. Check each line's `duration_s`: some seeds read far too slowly. Redo those with a
  new seed or a shorter line.
- `image_generate(characters=[id], angle=..., width=1024, height=576,
  params={"reference_side": 560})` for every shot. Never start a shot from the previous
  clip: errors add up and the character drifts.
- Leave `characters` out for a shot without the character (a loaf, an empty street), or the
  character is drawn into it. Add "exactly one <character> in the picture" to wide shots,
  which tend to draw two.

**Stop here and show the user all the stills.** Check each against the character's
reference: face, hair, clothes, number of people, hands, and objects that float. A flaw in
the still stays in the clip. A still costs about 15 s, a clip about 110 s.

## 3. Clips

Before queuing, check that the Mac is on its charger (`pmset -g batt`): 15 clips used about
half a battery. Kinokiln keeps it from idling to sleep while there are jobs; the lid must stay
open.

Queue all together, so the video model loads once and the prompts are encoded in one pass:
`video_generate(image=<still>, width=704, height=384, duration_s=4, audio=false,
camera=...)` with only the movement in the prompt. Use `static` for most shots and
`push-in-close` or `dolly-in` for a few. `crane-down` can leave the character and end on
rooftops: avoid it when the shot must stay on someone.

Look at several frames of every clip, the last second included, with
`assets_get(frames_at=[...])`: objects that do not belong tend to appear late, when the
character turns. If the first part is clean, use it with `out_s` and `speed: 0.5`;
otherwise render again with a new seed or `static`.

## 4. Assemble

`video_assemble(project=..., timeline=...)`, 1080p, 24 fps:
- Every clip `mute: true`, 4 s, hard cuts.
- Voice lines at their `start_s`, placed on the shot they describe, with no line starting
  before the last one ends. Music with a `fade_out_s`; captions `clean`, `small`,
  `max_words: 9`.
- Title and closing line as `texts`, clear of faces (`top_left` and `bottom` worked). For an
  animated title use a `video_motion` scene (`example/title.html` in `kinokiln-motion`).
- Read `warnings`, and read every caption against the script: names and homophones are often
  misheard (`fix` corrects them).

Then look at a frame every two seconds of the finished film.

## Report

Give the user the film's path, how long it took, and any flaw you saw, by shot: one shot can
be redone in about two minutes. You cannot hear it: say that the voice and music need their
ear. LTX-2.3's licence conditions apply (see `kinokiln-video`).
