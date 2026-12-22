---
name: kinokiln-image
description: Generate, edit, upscale and cut out images locally with the Kinokiln MCP tools (Z-Image Turbo, FLUX.2 klein, SeedVR2, BiRefNet on this Mac). Use when the user asks for an image, photo, illustration, product shot, character, thumbnail, poster, or an edit/upscale/background removal of an existing image.
---

# Making images with Kinokiln

Kinokiln runs image models on this Mac. Everything goes through the `kinokiln` MCP tools.
Results come back with previews; the user also sees them live in the gallery (the
`gallery` URL in every result). Always end by giving the asset path(s) and gallery URL.

## Pick the tool and engine

| Goal | Tool | Engine (default when omitted) |
|---|---|---|
| New image from a description | `image_generate` | `z-image-turbo` (fast, photoreal, good text rendering) |
| New image that must match a person/product/outfit you have | `image_generate` with `references` | `flux2-klein-4b` (chosen automatically when references are passed) |
| The same character across many images | `image_generate` / `image_edit` with `characters` (see the `kinokiln-characters` skill) | `flux2-klein-4b` (automatic) |
| Change an existing image ("make it night", "swap the mug") | `image_edit` | `flux2-klein-4b` |
| Bigger / sharper | `image_transform` op `upscale` (`scale` 2-4; output capped at ~4.2 MP, so 2x for a 1 MP image) | `seedvr2-3b` |
| Cut-out on transparency | `image_transform` op `remove_background` | `birefnet` |
| Exact crop or resize | `image_transform` op `crop` / `resize` | native, instant |

If a tool says an engine is not installed, tell the user the download size from the
message and ask before calling `engines_pull` (downloads are 1-33 GB).

## Writing prompts

**Z-Image Turbo** follows long natural-language descriptions closely. Write one or two
full sentences covering subject, action, setting, composition/camera, lighting, mood,
and medium. Quote any text that must appear in the image ("a poster titled \"OPEN LATE\"").
Negative prompts are ignored; say what you want instead. Default 9 steps is right.

**FLUX.2 klein (edit)**: phrase the instruction as the change only, and name what must
stay ("Change the sky to a stormy sunset; keep the person, pose and framing unchanged").
With several images, refer to them by order: the first image is the one being edited,
later ones are references ("put the sneakers from the second image on the person").
4 steps is the distilled default; do not raise it much.

**Shot sizes and camera angles**: pass `angle` (`presets_list(kind="angle")`):
`extreme-wide`, `wide`, `medium`, `close-up`, `extreme-close-up`, `low-angle`,
`high-angle`, `overhead`, `over-the-shoulder`, `profile`, `dutch`, `pov`. Do not describe
a different framing in the prompt as well. When the image will become a clip, set the
angle here and only the movement in `video_generate`.

**Styles**: `presets_list` shows style presets (`cinematic`, `product-studio`,
`editorial-portrait`, `ugc-phone`, `analog-film`, `anime`). Pass one as `style` instead
of writing the same look into every prompt.

## Size

Use `aspect` rather than pixel sizes: `9:16` reels/stories/TikTok, `4:5` Instagram feed,
`1:1` square, `16:9` YouTube/web hero, `3:2` or `2:3` photo prints, `21:9` banners.
All are about 1 megapixel; upscale 2x afterwards (about 4 MP) when the user needs more. True 4K (8 MP) is not supported yet.

## Iterating

- For options, use `n` (up to 4) in one call rather than repeated calls.
- To refine a result, keep its `seed` and change the prompt; to explore, drop the seed.
- To fix one region or detail of a good image, use `image_edit` on it rather than
  regenerating; the edit keeps lineage to the original (`assets_get` shows it).
- If a call returns `next: ... jobs_wait`, the job is still running: call `jobs_wait`
  with those ids. Do not resubmit.

## Before you hand results over

- Look at the previews yourself and say honestly if something is off (hands, text,
  artifacts), then offer a targeted edit.
- If `commercial_ok` is false, say so when the user's purpose is commercial.
- Tag or title assets the user says they like (`assets_update`) so they can be found later.
