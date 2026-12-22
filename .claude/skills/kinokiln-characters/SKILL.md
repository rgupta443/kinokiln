---
name: kinokiln-characters
description: Create and use consistent characters (a person, mascot or product that must look the same across many images) with the Kinokiln MCP tools. Use when the user wants a recurring character, influencer, brand mascot, model for a campaign, "the same person in different scenes", a character sheet, or to put an existing character into a new image.
---

# Consistent characters with Kinokiln

A character is saved in Kinokiln: a name, a one-to-two sentence appearance description, and
up to 8 reference images. Passing `characters: ["<id>"]` to `image_generate` or
`image_edit` adds the best references and a sentence naming who is who. It also picks an
engine that takes references (FLUX.2 klein) and tags every result `character:<id>`.

Tools: `characters_list`, `character_save`, plus `image_generate` / `image_edit` with
`characters`. Use the `kinokiln-image` skill for general prompting.

## Creating a character

**From the user's own photos.** Use `character_save` with `refs` set to the file paths
(they are imported). Put the clearest face first, then a full-body shot. Ask what the
photos show if you cannot tell. Only build a character of a real person from photos when
it is the user or someone who has agreed; do not build characters of public figures.

**From a description (character sheet).**
1. Generate the anchor portrait with `image_generate` (Z-Image Turbo, `aspect` `4:5`):
   head and shoulders, neutral background, soft even light, the face clearly visible,
   plain clothing unless an outfit is part of the character. Offer 2-4 options (`n`) and
   let the user pick.
2. `character_save` with `name`, `description` (appearance only: age, build, skin, face,
   hair, any signature item) and the chosen portrait as `refs` (`label` `face`).
3. Generate a full-body reference using the character itself:
   `image_generate(characters=[id], prompt="Full-body photo of <Name> standing, facing the
   camera, plain light grey studio background, even light", aspect="2:3")`.
4. Show it. If the face matches, `character_save(id, add_refs=[{image, label: "full body"}])`.
   Two references (face and full body) work well; more rarely help.

## Using a character

- Name the character in the prompt the way it was saved ("Maya pours coffee"). The
  description is added for you, so do not repeat it.
- Describe the outfit when it should differ from the references. Otherwise the clothes in
  the references tend to carry over.
- Two or three characters can share a scene: `characters: ["maya", "leo"]`. A job takes
  at most 4 input images in total, so the references are shared out between them. Say
  where each one is ("Maya on the left, Leo on the right").
- To place a character into an existing image, use `image_edit(image, instruction="put
  Maya at the table", characters=["maya"])`. The edited image is image 1; references
  follow.
- A character with only a description and no references still works with any engine, but
  only as text, so the face will not hold. Add a reference image as soon as one exists.

## Cost and checking

- Each reference adds time. With FLUX.2 klein at ~1 MP: no references ~45 s, one ~60 s,
  two ~65 s, three (two characters) ~100 s.
- `params: {"reference_side": 560}` shrinks the references first and about halves the time
  (24.5 s to 12.8 s at 1024x576, the same face in a side-by-side check). Use it for
  storyboards and stills that become clips; leave it off for a final portrait.
- Look at every result. If the face has drifted, regenerate with a different `seed`, or
  use the best result as an extra reference (`add_refs`) only once the user confirms it
  looks right. Never add a reference that drifted.
- `characters_list` shows each character's references and how many images use it. Images
  made with a character can be found with `assets_search(tag="character:<id>")`, and the
  `images_url` opens them in the gallery.
- Edit a character with `character_save(id, ...)`: only the fields given change.
  `delete: true` removes the character but keeps its images.
