---
name: kinokiln-minute
description: Make a finished film of about one minute locally with Kinokiln - a story, narrated explainer or character film with one recurring character, in which every shot is generated video, with voice-over, music, titles and captions. Takes about 30-40 minutes of machine time. Use when the user asks for a one-minute video, a short film, a narrated story, a 45-75 second reel or explainer with a consistent character, a complete video from one idea, or a new film built like a reel or video they give (a link or a file), rather than a single clip.
---

# A one-minute film

A film is **13-17 generated shots of 2-6 s** that tell one story. Expect 30-40 minutes of
machine time: about 5 minutes for voice, music and stills, 25-30 for the clips (about 90 s
for 4 s), and seconds to assemble.

**The user decides once: they approve a plan.** Steps 1 and 2 end with that plan. Until it is
approved Kinokiln makes only sample pictures for the project; after it, make everything through
to the finished film without asking again, and stop only for a failure you cannot fix.

Do not swap shots for moving stills to save time unless the user asks for a faster, cheaper
film: a mix of four 3 s shots, seven moving stills and animated titles takes about ten
minutes.

Other skills hold the detail: `kinokiln-characters`, `kinokiln-video`, `kinokiln-motion`,
`kinokiln-edit`, `kinokiln-audio`.

## 0. When there is a reel or video to learn from

`video_study(video=<link or file>)` returns every shot with its length, movement and words, and
frames to look at. If a link cannot be fetched (private, or a sign-in is needed), ask for the
file. Then work out:

- **Why it works**, in three to five points: what the first two seconds promise, where the turn
  is, how the pace changes, what repeats, how picture, words and text on screen share the work.
  Point at shots and seconds. `assets_get(frames_at=[...])` shows a moment larger.
- **How each shot is filmed**: size, angle, how the camera moves (compare its three frames).
- **The skeleton**: hook, set-up, turn, payoff, each with its share of the length and its shots'
  lengths.

Take the skeleton, the pace and the kinds of shot. **Never copy** the story, the words, the
people, a brand, a recognisable place or the music, and never recreate a real person from it: a
new story, new characters, new words, new music. If the user asks for "the same", say this in a
line and go on with a new story. Put what you found in the plan's `reference` (`source`,
`asset`, `works`, `takes`), and match the shots' lengths in `shots`. The video itself never goes
into the film.

Say what cannot be matched: nobody has heard the music, and local video models handle fast or
complicated movement worse than a camera or an animation studio.

## 1. Find the story (no GPU)

Pretty shots of someone doing their job are not a story. Work in this order; with the Agent
tool, give research and the critic to separate agents, so the critic has not fallen for the
draft.

1. **Research.** Look for what only someone who knows this world would know: the order things
   are done in, what goes wrong, what people say, one odd true detail. Bring back 8-10 facts
   with sources, and nothing that is only mood. For a made-up world, research the real thing
   under it (a tea stall, a lighthouse).
2. **Three concepts**, each in five lines, different from each other in kind and not only in
   setting:
   - WANT: what the character wants, today, that could be photographed.
   - BUT: what stops them.
   - CHOICE: what they do that costs them something, or that they have never done before.
   - CHANGE: what is different in the last shot from the first, visible with the sound off.
   - DETAIL: the researched fact it hangs on.
   Choose the strongest yourself and say in a line why. Keep the other two in the project's
   `notes`, to offer if the user does not like it.
3. **Script.** Join beats with "but" or "so", never "and then". 35-60 spoken words. The voice
   says what the picture cannot (what it used to be like, what he does not admit), never what
   it shows. Leave the turn silent: 3-6 s with no voice. Give a character one spoken line if
   they can carry it; the best place is the end. End on an action or a line, not on a moral.
4. **Critic.** Hand over only the script and shot list, with these questions, and fix every
   "no" before going on:
   - With the sound off, is it clear what they want, what stops them and what changed?
   - Does the obstacle get worse before it gets better?
   - Does the ending pay off something planted in the first 15 s?
   - If the narration promises someone or something, do we see it?
   - Would any line survive in a film about something else? Cut or replace it.
   - Is any shot there only because it is pretty? Is any beat told twice?

## 2. The plan

Write the shot list:

- Shots of different lengths: 2 s for a detail or a reaction, 3-4 s for an action, 5-6 s for
  the turn and the ending. Equal lengths feel like a slideshow.
- For each: seconds, `angle`, what CHANGES during it, light and place, and how it moves.
  Change the shot size or the angle at every cut. Follow a look with what is looked at.
- Plant the object the story turns on in the first three shots, and repeat it.
- A second character is a saved character too (`kinokiln-characters`), or changes face.
- A spoken line on screen is a talking clip (`soundtrack`, see `kinokiln-video`): a close-up or
  medium, face to the camera.
- One LOOK sentence (medium, palette, light) starts every still's prompt, word for word. If
  the light changes in the story (sun to rain), write a second LOOK for that part: a sunny
  LOOK overrides "rain" in the shot's prompt.
- Repeat clothes and place in every prompt. For interiors add "fully indoors, walls and
  ceiling around, no sky", or some shots come out in a courtyard.
- Small, slow action: a look, a breath, a slow walk, a smile. Fast action breaks faces.
  Show the start and the end of a big action (a hand on the shutter; the shutter closed).

Then save it all and ask:

1. `project_update(id="The Ring", plan={...})`: `idea`, `research` (each fact with the address
   of its page), `characters`, `look` (style, colours, fonts), `shots` (seconds, picture, says,
   text, made_as), `voice`, `music`, `minutes` of machine time. The name becomes the project's
   id ("the-ring"): pass it as `project` on every call from here to the final cut, retakes
   included.
2. Make one picture of each character and one of the look with `project` set (8 at most), save
   the characters, and put the pictures in the plan with `plan_patch`
   (`/characters/0/picture`, `/characters/0/character`, `/look/picture`): that does not ask
   again.
3. Show the plan in the chat or terminal: the idea, the script line by line with seconds, the
   look, the voice and music, the time it takes, and the gallery link, where it can be read and
   edited. Ask "Shall I make it?" and **stop**.
4. If they want changes, `plan_patch` them and show what changed. Fonts, colours, words and
   music are theirs to choose; never argue for a default.
5. When they say yes, `project_update(id, approve=true)`. If they approved in the gallery it is
   already recorded. Either way read the plan again with `projects_list(id)`: they may have
   edited it, and what it says now is what to make.

A change of story after that goes into the plan too, and asks again. Small repairs (a new seed,
a shot half a second shorter) do not belong in the plan.

## 3. Voice, music and stills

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

- Look at the first stills, then pass a good one as `references` for the shots that share its
  place or props, and for every shot without a character: otherwise glasses, stalls and rooms
  change, and shots of only hands or objects can come out as flat 2D drawings.
- With two characters in a shot, give each a place and a job ("behind the counter, Sheru
  pours; on the stool in front, Baba holds out a glass"), or they swap roles. `angle` with
  "over the shoulder" draws the character twice: describe the view in words.

Check each still against the character's
reference: face, hair, clothes, number of people, hands, and objects that float. A flaw in
the still stays in the clip. A still costs about 15 s, a clip about 90 s.

## 4. Rough cut

`video_assemble(project=..., timeline=...)` with the stills (`motion: "none"`), each for its
shot's length, the voice lines and the music: seconds to render, and the first time the story
can be judged. Judge it yourself, with the critic's questions: fixing a still, a length or the
order costs seconds now and half an hour after the clips. Do not stop to ask: the plan is
approved. Later replace each still with its clip in the
same project (`patch`).

## 5. Clips

Before queuing, check that the Mac is on its charger (`pmset -g batt`): 15 clips used about
half a battery. Kinokiln keeps it from idling to sleep while there are jobs; the lid must stay
open.

Queue all together, so the video model loads once and the prompts are encoded in one pass:
`video_generate(image=<still>, width=704, height=384, duration_s=<shot, plus 0.5>, audio=false,
camera=...)` with only the movement in the prompt. Use `static` for most shots and
`push-in-close` or `dolly-in` for a few. `crane-down` can leave the character and end on
rooftops: avoid it when the shot must stay on someone.
Say what must not change too ("the cat stays behind the counter", "the kettle stays on the
stove"), or it may walk off or vanish. Anyone listening while a voice line plays keeps "his
mouth closed", or the line seems to be theirs.

A talking clip takes its length from the voice line: pad the line with silence first
(`ffmpeg -af "adelay=500:all=1,apad=whole_dur=3.6"`), so there is a look before it and a
reaction after.

Look at several frames of every clip, the last second included, with
`assets_get(frames_at=[...])`: objects that do not belong tend to appear late, when the
character turns. If the first part is clean, use it with `out_s` and `speed: 0.5`;
otherwise render again with a new seed or `static`.

## 6. Final cut

The rough cut's project with clips for stills, 1080p, 24 fps:
- Every clip `mute: true`, cut to its shot's length, hard cuts. For a talking clip put its
  padded voice line on the voice track at the clip's start: music ducks under voice tracks,
  not under a clip's own sound. The warning that someone speaks in the clip is then expected.
- Voice lines at their `start_s`, with no line starting before the last one ends and none
  over the turn. Music with a `fade_out_s`; captions `clean`, `small`,
  `max_words: 9`.
- Title and closing line as `texts`, clear of faces (`top_left` and `bottom` worked). For an
  animated title use a `video_motion` scene (`example/title.html` in `kinokiln-motion`).
- Read `warnings`, and read every caption against the script: names and homophones are often
  misheard (`fix` corrects them).
- Transcribe the film. If a line is missing or garbled, transcribe those seconds alone
  before changing anything: long music confuses the transcriber.

Then look at a frame every two seconds of the finished film, and put the critic's first
question to those frames alone.

## Report

Give the user the film's path, how long it took, and any flaw you saw, by shot: one shot can
be redone in about two minutes. You cannot hear it: say that the voice and music need their
ear. LTX-2.3's licence conditions apply (see `kinokiln-video`).
