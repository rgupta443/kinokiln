//! Characters: saving them, and turning `characters: [...]` on a request into reference
//! images (or a LoRA) plus a line in the prompt that says who is who.

use serde_json::{Map, Value, json};

use super::{ApiError, Shared};
use crate::engines::EngineSpec;
use crate::models::{
    Character, CharacterLora, CharacterRef, CharacterSave, CharacterView, CharacterVoice, InputRef,
    NewCharacterRef,
};
use crate::util::now;

/// References kept per character. More rarely helps and every one costs time at generation.
pub const MAX_REFS: usize = 8;
/// Input images (edited image + references) an engine takes per job when its manifest does
/// not say (`limits.max_input_images`).
const DEFAULT_MAX_INPUT_IMAGES: usize = 4;

pub fn detail(shared: &Shared, c: Character) -> Result<CharacterView, ApiError> {
    let mut ref_assets = Vec::new();
    for r in &c.refs {
        if let Some(a) = shared.store.get_asset(&r.asset_id)? {
            ref_assets.push(a);
        }
    }
    let images = shared.store.character_asset_count(&c.id)?;
    Ok(CharacterView {
        character: c,
        ref_assets,
        images,
    })
}

pub fn get(shared: &Shared, id: &str) -> Result<Character, ApiError> {
    shared.store.get_character(id)?.ok_or_else(|| {
        ApiError::not_found(format!("unknown character {id:?}; see characters_list"))
    })
}

/// Create a character, or update the fields given. Returns None when it was deleted.
pub fn save(shared: &Shared, req: CharacterSave) -> Result<Option<Character>, ApiError> {
    if req.delete {
        let id = req
            .id
            .as_deref()
            .ok_or_else(|| ApiError::bad("delete needs the character id"))?;
        if !shared.store.delete_character(id)? {
            return Err(ApiError::not_found(format!("unknown character {id:?}")));
        }
        return Ok(None);
    }

    let existing = match &req.id {
        Some(id) => shared.store.get_character(id)?,
        None => None,
    };
    let mut c = match existing {
        Some(c) => c,
        None => {
            let name = req
                .name
                .as_deref()
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .ok_or_else(|| ApiError::bad("a new character needs a name"))?;
            let id = match &req.id {
                Some(id) => id.clone(),
                None => slugify(name),
            };
            validate_id(&id)?;
            if req.id.is_none() && shared.store.get_character(&id)?.is_some() {
                return Err(ApiError::conflict(format!(
                    "character {id:?} already exists; pass id {id:?} to update it, or choose another name"
                )));
            }
            let t = now();
            Character {
                id,
                name: name.to_string(),
                description: String::new(),
                refs: vec![],
                lora: None,
                voice: None,
                tags: vec![],
                notes: None,
                created_at: t,
                updated_at: t,
            }
        }
    };

    if let Some(name) = req.name.as_deref().map(str::trim) {
        if name.is_empty() || name.chars().count() > 80 {
            return Err(ApiError::bad("name must be 1-80 characters"));
        }
        c.name = name.to_string();
    }
    if let Some(d) = req.description {
        if d.chars().count() > 1200 {
            return Err(ApiError::bad(
                "keep the description under 1200 characters: appearance only, it goes into every prompt",
            ));
        }
        c.description = d.trim().to_string();
    }
    if let Some(refs) = req.refs {
        c.refs = resolve_refs(shared, &refs)?;
    }
    if !req.remove_refs.is_empty() {
        c.refs.retain(|r| !req.remove_refs.contains(&r.asset_id));
    }
    for r in resolve_refs(shared, &req.add_refs)? {
        if !c.refs.iter().any(|x| x.asset_id == r.asset_id) {
            c.refs.push(r);
        }
    }
    if c.refs.len() > MAX_REFS {
        return Err(ApiError::bad(format!(
            "a character keeps at most {MAX_REFS} reference images (got {}); keep the clearest ones",
            c.refs.len()
        )));
    }
    if let Some(lora) = req.lora {
        c.lora = validate_lora(lora)?;
    }
    if let Some(voice) = req.voice {
        c.voice = validate_voice(shared, voice)?;
    }
    if let Some(tags) = req.tags {
        c.tags = tags
            .into_iter()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .collect();
    }
    if let Some(notes) = req.notes {
        let n = notes.trim();
        c.notes = (!n.is_empty()).then(|| n.to_string());
    }
    c.updated_at = now();
    shared.store.put_character(&c)?;
    Ok(Some(c))
}

fn resolve_refs(shared: &Shared, refs: &[NewCharacterRef]) -> Result<Vec<CharacterRef>, ApiError> {
    let mut out: Vec<CharacterRef> = Vec::new();
    for r in refs {
        let id = shared
            .library
            .resolve(&r.asset)
            .map_err(|e| ApiError::bad(format!("{e:#}")))?;
        let asset = shared
            .store
            .get_asset(&id)?
            .ok_or_else(|| ApiError::bad(format!("asset {id} not found")))?;
        if asset.kind != "image" {
            return Err(ApiError::bad(format!(
                "character references must be images; {id} is a {}",
                asset.kind
            )));
        }
        if out.iter().any(|x| x.asset_id == id) {
            continue;
        }
        out.push(CharacterRef {
            asset_id: id,
            label: r
                .label
                .as_deref()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_string),
        });
    }
    Ok(out)
}

fn validate_lora(l: CharacterLora) -> Result<Option<CharacterLora>, ApiError> {
    let path = l.path.trim();
    if path.is_empty() {
        return Ok(None);
    }
    if path.starts_with('/') {
        let p = std::path::Path::new(path);
        if !p.is_file() || p.extension().and_then(|e| e.to_str()) != Some("safetensors") {
            return Err(ApiError::bad(format!(
                "LoRA {path} is not a .safetensors file"
            )));
        }
    } else if !path.contains('/') {
        return Err(ApiError::bad(
            "LoRA path must be an absolute .safetensors path or a Hugging Face repo id (owner/name)",
        ));
    }
    if let Some(s) = l.scale
        && !(0.0..=2.0).contains(&s)
    {
        return Err(ApiError::bad("LoRA scale must be between 0 and 2"));
    }
    Ok(Some(CharacterLora {
        path: path.to_string(),
        scale: l.scale,
        trigger: l
            .trigger
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty()),
    }))
}

/// Tidy a voice and resolve its sample; all-empty removes the voice.
fn validate_voice(shared: &Shared, v: CharacterVoice) -> Result<Option<CharacterVoice>, ApiError> {
    let clean = |s: Option<String>| s.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let mut v = CharacterVoice {
        preset: clean(v.preset).map(|p| p.to_lowercase()),
        description: clean(v.description),
        sample: clean(v.sample),
        sample_text: clean(v.sample_text),
        delivery: clean(v.delivery),
    };
    let sources = [
        v.preset.is_some(),
        v.description.is_some(),
        v.sample.is_some(),
    ]
    .iter()
    .filter(|x| **x)
    .count();
    if sources == 0 {
        if v.delivery.is_some() || v.sample_text.is_some() {
            return Err(ApiError::bad(
                "a voice needs one of preset, description or sample",
            ));
        }
        return Ok(None);
    }
    if sources > 1 {
        return Err(ApiError::bad(
            "a voice is one of preset, description or sample, not several",
        ));
    }
    if v.sample_text.is_some() && v.sample.is_none() {
        return Err(ApiError::bad("sample_text goes with a voice sample"));
    }
    if let Some(sample) = &v.sample {
        let id = shared
            .library
            .resolve(sample)
            .map_err(|e| ApiError::bad(format!("voice sample: {e:#}")))?;
        let asset = shared.store.get_asset(&id)?.expect("just resolved");
        if !matches!(asset.kind.as_str(), "audio" | "video") {
            return Err(ApiError::bad(format!(
                "a voice sample must be audio or video; {id} is {}",
                asset.kind
            )));
        }
        v.sample = Some(id);
    }
    Ok(Some(v))
}

pub fn validate_id(id: &str) -> Result<(), ApiError> {
    let ok = !id.is_empty()
        && id.len() <= 40
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !id.starts_with('-')
        && !id.ends_with('-');
    if ok {
        Ok(())
    } else {
        Err(ApiError::bad(format!(
            "character id {id:?} must be 1-40 lowercase letters, digits or dashes"
        )))
    }
}

pub fn slugify(name: &str) -> String {
    let mut out = String::new();
    for ch in name.chars().flat_map(char::to_lowercase) {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
        if out.len() >= 40 {
            break;
        }
    }
    let out = out.trim_end_matches('-').to_string();
    if out.is_empty() {
        format!("character-{}", crate::util::random_u64() % 10_000)
    } else {
        out
    }
}

/// Load the characters a request names, in order, without duplicates.
pub fn load(shared: &Shared, ids: &[String]) -> Result<Vec<Character>, ApiError> {
    let mut out: Vec<Character> = Vec::new();
    for id in ids {
        let id = id.trim();
        if out.iter().any(|c| c.id == id) {
            continue;
        }
        out.push(get(shared, id)?);
    }
    Ok(out)
}

/// The engine feature a request with these characters needs, when no engine is named.
pub fn needed_feature(chars: &[Character], task: &str) -> Option<&'static str> {
    if task == "tts" {
        let v = chars.first().and_then(|c| c.voice.as_ref())?;
        return if v.sample.is_some() {
            Some("voice_clone")
        } else if v.description.is_some() {
            Some("voice_design")
        } else {
            None
        };
    }
    if chars.iter().any(|c| !c.refs.is_empty()) {
        Some("reference_image")
    } else if chars.iter().any(|c| c.lora.is_some()) {
        Some("lora")
    } else {
        None
    }
}

/// How one character is carried into a job.
#[derive(Debug, PartialEq)]
enum Via {
    /// These reference images (asset ids).
    Refs(Vec<String>),
    Lora,
    /// Only the description in the prompt.
    Description,
}

/// Add the characters to a job: reference inputs (placed after the edited image and before
/// the user's own references), LoRAs, and a sentence per character in the prompt.
pub fn apply(
    spec: &EngineSpec,
    task: &str,
    chars: &[Character],
    inputs: &mut Vec<InputRef>,
    params: &mut Map<String, Value>,
) -> Result<(), ApiError> {
    if chars.is_empty() {
        return Ok(());
    }
    if task == "tts" {
        return apply_voice(chars, inputs, params);
    }
    if !matches!(task, "t2i" | "edit") {
        return Err(ApiError::bad(
            "characters apply to image generation and editing only",
        ));
    }
    let takes_refs = spec.has_feature("reference_image");
    let takes_lora = spec.has_feature("lora");

    // Budget of input images for character references.
    let max_inputs = spec
        .limit_u32("max_input_images")
        .map(|v| v as usize)
        .unwrap_or(DEFAULT_MAX_INPUT_IMAGES);
    let fixed = inputs
        .iter()
        .filter(|i| i.role == "init" || i.role == "reference")
        .count();
    let with_refs = chars.iter().filter(|c| !c.refs.is_empty()).count();
    let budget = max_inputs.saturating_sub(fixed);
    if takes_refs && with_refs > budget {
        return Err(ApiError::bad(format!(
            "{} takes at most {max_inputs} input images per job; {with_refs} characters with references \
             plus {fixed} other image(s) do not fit. Use fewer characters or references.",
            spec.id
        )));
    }

    let mut plan = Vec::new();
    let mut remaining = budget;
    let mut left = with_refs;
    for c in chars {
        let via = if takes_refs && !c.refs.is_empty() {
            // Share the budget out evenly, best references first.
            let n = (remaining / left.max(1)).clamp(1, c.refs.len());
            remaining -= n;
            left -= 1;
            Via::Refs(c.refs.iter().take(n).map(|r| r.asset_id.clone()).collect())
        } else if takes_lora && c.lora.is_some() {
            Via::Lora
        } else if !c.refs.is_empty() || c.lora.is_some() {
            return Err(ApiError::bad(format!(
                "engine {} can use neither reference images nor LoRAs, so it cannot keep {} consistent; \
                 omit engine to pick one that can",
                spec.id, c.name
            )));
        } else {
            Via::Description
        };
        plan.push(via);
    }

    // Number the images the way the engine sees them: the edited image first, then
    // character references, then the request's own references.
    let mut image_no = inputs.iter().filter(|i| i.role == "init").count();
    let insert_at = inputs
        .iter()
        .position(|i| i.role == "reference")
        .unwrap_or(inputs.len());
    let mut new_refs = Vec::new();
    let mut sentences = Vec::new();
    let mut loras = params
        .get("loras")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for (c, via) in chars.iter().zip(&plan) {
        let desc = if c.description.is_empty() {
            String::new()
        } else {
            format!(": {}", c.description.trim_end_matches('.'))
        };
        match via {
            Via::Refs(ids) => {
                let nums: Vec<usize> = ids
                    .iter()
                    .map(|_| {
                        image_no += 1;
                        image_no
                    })
                    .collect();
                for id in ids {
                    new_refs.push(InputRef {
                        asset_id: id.clone(),
                        role: "reference".into(),
                    });
                }
                sentences.push(format!(
                    "{} is the subject shown in {}{desc}.",
                    c.name,
                    image_list(&nums)
                ));
            }
            Via::Lora => {
                let lora = c.lora.as_ref().expect("planned for a LoRA");
                loras.push(json!({"path": lora.path, "scale": lora.scale.unwrap_or(1.0)}));
                let trigger = lora
                    .trigger
                    .as_deref()
                    .map(|t| format!(" ({t})"))
                    .unwrap_or_default();
                sentences.push(format!("{}{trigger}{desc}.", c.name));
            }
            Via::Description => {
                if !desc.is_empty() {
                    sentences.push(format!("{}{desc}.", c.name));
                }
            }
        }
    }
    inputs.splice(insert_at..insert_at, new_refs);
    if !loras.is_empty() {
        params.insert("loras".into(), Value::Array(loras));
    }

    let key = if task == "edit" {
        "instruction"
    } else {
        "prompt"
    };
    if let Some(text) = params.get(key).and_then(Value::as_str).map(str::to_string)
        && !sentences.is_empty()
    {
        let sep = if text.trim_end().ends_with(['.', '!', '?']) {
            " "
        } else {
            ". "
        };
        params.insert(format!("{key}_original"), json!(text));
        params.insert(
            key.into(),
            json!(format!("{}{sep}{}", text.trim_end(), sentences.join(" "))),
        );
    }
    params.insert(
        "characters".into(),
        json!(chars.iter().map(|c| c.id.clone()).collect::<Vec<_>>()),
    );
    Ok(())
}

/// Speech with a character: use its saved voice unless the request picks a voice itself.
fn apply_voice(
    chars: &[Character],
    inputs: &mut Vec<InputRef>,
    params: &mut Map<String, Value>,
) -> Result<(), ApiError> {
    let [c] = chars else {
        return Err(ApiError::bad("speech takes one character at a time"));
    };
    params.insert("characters".into(), json!([c.id]));
    let has = |p: &Map<String, Value>, k: &str| {
        p.get(k)
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty())
    };
    let chose_voice = has(params, "voice")
        || has(params, "voice_description")
        || inputs.iter().any(|i| i.role == "voice");
    if chose_voice {
        return Ok(());
    }
    let v = c.voice.as_ref().ok_or_else(|| {
        ApiError::bad(format!(
            "character {} has no saved voice; set one with character_save (voice: preset, \
             description or sample), or pass a voice with this request",
            c.id
        ))
    })?;
    if let Some(p) = &v.preset {
        params.insert("voice".into(), json!(p));
    } else if let Some(d) = &v.description {
        params.insert("voice_description".into(), json!(d));
    } else if let Some(s) = &v.sample {
        inputs.push(InputRef {
            asset_id: s.clone(),
            role: "voice".into(),
        });
        if let Some(t) = &v.sample_text {
            params.insert("voice_sample_text".into(), json!(t));
        }
    }
    if let (Some(d), false) = (&v.delivery, has(params, "delivery")) {
        params.insert("delivery".into(), json!(d));
    }
    Ok(())
}

fn image_list(nums: &[usize]) -> String {
    match nums {
        [one] => format!("image {one}"),
        [init @ .., last] => format!(
            "images {} and {last}",
            init.iter()
                .map(usize::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        [] => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::tests::spec;

    fn character(id: &str, refs: &[&str], lora: bool) -> Character {
        Character {
            id: id.into(),
            name: id[..1].to_uppercase() + &id[1..],
            description: format!("{id} description"),
            refs: refs
                .iter()
                .map(|r| CharacterRef {
                    asset_id: r.to_string(),
                    label: None,
                })
                .collect(),
            lora: lora.then(|| CharacterLora {
                path: "owner/lora".into(),
                scale: Some(0.8),
                trigger: Some("tok".into()),
            }),
            voice: None,
            tags: vec![],
            notes: None,
            created_at: 0.0,
            updated_at: 0.0,
        }
    }

    fn engine(features: &[&str]) -> EngineSpec {
        let mut s = spec("e", &["t2i", "edit"], true, 0);
        s.features = features.iter().map(|f| f.to_string()).collect();
        s
    }

    fn prompt(text: &str) -> Map<String, Value> {
        let mut p = Map::new();
        p.insert("prompt".into(), json!(text));
        p
    }

    #[test]
    fn slugs_and_ids() {
        assert_eq!(slugify("Maya Chen"), "maya-chen");
        assert_eq!(slugify("  Léo the Dog!! "), "l-o-the-dog");
        assert!(validate_id("maya-chen").is_ok());
        assert!(validate_id("Maya").is_err());
        assert!(validate_id("-x").is_err());
        assert!(validate_id("").is_err());
    }

    #[test]
    fn references_are_numbered_and_shared_out() {
        let e = engine(&["reference_image"]);
        let chars = [
            character("maya", &["a1", "a2", "a3"], false),
            character("leo", &["b1", "b2"], false),
        ];
        let mut inputs = vec![InputRef {
            asset_id: "u1".into(),
            role: "reference".into(),
        }];
        let mut p = prompt("Maya and Leo at a cafe");
        apply(&e, "t2i", &chars, &mut inputs, &mut p).unwrap();
        // 4 images max, 1 taken by the user's reference: the other 3 are shared in order
        // (3/2 = 1 for maya, then the remaining 2 for leo). Character refs go first.
        let ids: Vec<&str> = inputs.iter().map(|i| i.asset_id.as_str()).collect();
        assert_eq!(ids, ["a1", "b1", "b2", "u1"]);
        let text = p["prompt"].as_str().unwrap();
        assert!(text.starts_with(
            "Maya and Leo at a cafe. Maya is the subject shown in image 1: maya description."
        ));
        assert!(text.contains("Leo is the subject shown in images 2 and 3: leo description."));
        assert_eq!(p["prompt_original"], json!("Maya and Leo at a cafe"));
        assert_eq!(p["characters"], json!(["maya", "leo"]));
    }

    #[test]
    fn edit_numbers_after_the_edited_image() {
        let e = engine(&["reference_image"]);
        let mut inputs = vec![InputRef {
            asset_id: "init".into(),
            role: "init".into(),
        }];
        let mut p = Map::new();
        p.insert("instruction".into(), json!("put Maya on the bench."));
        apply(
            &e,
            "edit",
            &[character("maya", &["a1", "a2"], false)],
            &mut inputs,
            &mut p,
        )
        .unwrap();
        assert_eq!(inputs.len(), 3);
        assert_eq!(inputs[0].role, "init");
        assert!(
            p["instruction"]
                .as_str()
                .unwrap()
                .ends_with("bench. Maya is the subject shown in images 2 and 3: maya description.")
        );
    }

    #[test]
    fn lora_used_when_engine_has_no_reference_support() {
        let e = engine(&["lora"]);
        let mut inputs = vec![];
        let mut p = prompt("portrait of Maya");
        apply(
            &e,
            "t2i",
            &[character("maya", &["a1"], true)],
            &mut inputs,
            &mut p,
        )
        .unwrap();
        assert!(inputs.is_empty());
        assert_eq!(p["loras"], json!([{"path": "owner/lora", "scale": 0.8}]));
        assert!(
            p["prompt"]
                .as_str()
                .unwrap()
                .contains("Maya (tok): maya description.")
        );
    }

    #[test]
    fn engines_that_cannot_keep_a_character_are_refused() {
        let e = engine(&[]);
        let mut p = prompt("x");
        let err = apply(
            &e,
            "t2i",
            &[character("maya", &["a1"], false)],
            &mut vec![],
            &mut p,
        );
        assert!(err.is_err());
        // A description-only character works anywhere.
        let mut c = character("maya", &[], false);
        c.lora = None;
        apply(&e, "t2i", &[c], &mut vec![], &mut p).unwrap();
        assert!(
            p["prompt"]
                .as_str()
                .unwrap()
                .contains("Maya: maya description.")
        );
    }

    #[test]
    fn too_many_characters_for_the_image_budget() {
        let e = engine(&["reference_image"]);
        let chars: Vec<Character> = ["a", "b", "c", "d", "e"]
            .iter()
            .map(|id| character(id, &["r"], false))
            .collect();
        assert!(apply(&e, "t2i", &chars, &mut vec![], &mut prompt("x")).is_err());
    }
}
