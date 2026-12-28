//! A film's plan: what will be made, written down before anything slow is made, for the
//! person to change and approve. Field docs become the MCP schema.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Sample pictures that can be made for a project while its plan waits for approval.
pub const MAX_SAMPLES: usize = 8;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    /// The film in one to three plain sentences: who, what happens, how it ends.
    pub idea: String,
    /// Shape of the picture: 16:9, 9:16, 1:1, ...
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aspect: Option<String>,
    /// What was found out for it, each fact with where it comes from.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub research: Vec<Fact>,
    /// The reel or video it takes its structure from, if there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<Reference>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub characters: Vec<Role>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub look: Option<Look>,
    /// The film shot by shot, in order, with the words spoken: this is the script.
    pub shots: Vec<Shot>,
    /// Who speaks and how ("warm older man, unhurried"). Omit for a film without a voice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice: Option<String>,
    /// The music ("slow accordion waltz, no singing"). Omit for none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub music: Option<String>,
    /// Machine time to make it all, in minutes, as a careful estimate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minutes: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Fact {
    pub fact: String,
    /// The address of the page it comes from, or what else it is based on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Reference {
    /// Its address or file.
    pub source: String,
    /// The studied video in the library: an asset id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset: Option<String>,
    /// Why it works, one point each.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub works: Vec<String>,
    /// What this film takes from it: structure, pace, kinds of shot. Never its story, people,
    /// words or music.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub takes: Vec<String>,
}

/// Someone (or something) in the film.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Role {
    pub name: String,
    /// What they look like, and what matters about them.
    pub about: String,
    /// The saved character's id, once there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub character: Option<String>,
    /// A sample picture: an asset id. Can be added without asking for approval again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<String>,
}

/// How it looks. The person can change any of it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Look {
    /// Medium, light and mood in a sentence ("35 mm film, overcast light, muted greens").
    pub style: String,
    /// Main colours as #rrggbb: background, text, accent, then others.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub colors: Vec<String>,
    /// Font for text on screen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font: Option<String>,
    /// Font for titles, if another one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title_font: Option<String>,
    /// A sample picture in this style: an asset id. Can be added without asking again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Shot {
    /// How long it is on screen.
    pub seconds: f64,
    /// What is seen and what changes, in plain words, with the shot size and camera move.
    pub picture: String,
    /// The words spoken from this shot on. A sentence can run into the next shot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub says: Option<String>,
    /// Who says them, if not the narrator.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub who: Option<String>,
    /// Words on the screen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// How it is made (default clip).
    #[serde(default, skip_serializing_if = "Making::is_clip")]
    pub made_as: Making,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Making {
    /// A generated video clip.
    #[default]
    Clip,
    /// A still picture, with or without a slow move.
    Still,
    /// Motion graphics: text, charts, interface.
    Graphics,
    /// Something already in the library.
    Library,
}

impl Making {
    fn is_clip(&self) -> bool {
        *self == Making::Clip
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlanStatus {
    /// For the person to read.
    Waiting,
    /// They asked for changes; see `asked`.
    Changes,
    Approved,
}

/// A project's plan and where it stands.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedPlan {
    #[serde(flatten)]
    pub plan: Plan,
    pub status: PlanStatus,
    /// The changes the person asked for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked: Option<String>,
    /// When what it says last changed.
    pub written_at: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_at: Option<f64>,
    /// The first approval: what was made since then counts as made for the film.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<f64>,
    /// The studio page's chat that wrote it, if one did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat: Option<String>,
}

impl Plan {
    pub fn check(&self) -> Result<(), String> {
        if self.idea.trim().is_empty() {
            return Err("the plan needs its idea in a sentence or two".into());
        }
        if self.shots.is_empty() || self.shots.len() > 100 {
            return Err("the plan needs its shots, 1 to 100 of them".into());
        }
        for (i, s) in self.shots.iter().enumerate() {
            if !(0.2..=600.0).contains(&s.seconds) {
                return Err(format!("shot {}: seconds must be 0.2 to 600", i + 1));
            }
            if s.picture.trim().is_empty() {
                return Err(format!("shot {}: say what is seen", i + 1));
            }
        }
        for c in self.look.iter().flat_map(|l| &l.colors) {
            let hex = c.strip_prefix('#').unwrap_or("");
            if hex.len() != 6 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
                return Err(format!("colour {c:?}: write colours as #rrggbb"));
            }
        }
        Ok(())
    }

    pub fn seconds(&self) -> f64 {
        self.shots.iter().map(|s| s.seconds).sum()
    }

    /// The plan without what can be filled in later: samples, saved ids and the estimate.
    /// Changing anything else needs the person's approval again.
    fn substance(&self) -> Plan {
        let mut p = self.clone();
        p.minutes = None;
        for c in &mut p.characters {
            c.character = None;
            c.picture = None;
        }
        if let Some(l) = &mut p.look {
            l.picture = None;
        }
        if let Some(r) = &mut p.reference {
            r.asset = None;
        }
        p
    }

    pub fn says_the_same(&self, other: &Plan) -> bool {
        self.substance() == other.substance()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn plan() -> Plan {
        serde_json::from_value(json!({ "idea": "A keeper lights the lamp once more.",
            "characters": [{ "name": "Ada", "about": "60, oilskin coat" }],
            "look": { "style": "film", "colors": ["#101820"] },
            "shots": [{ "seconds": 4, "picture": "Ada climbs" },
                { "seconds": 2.5, "picture": "The date", "made_as": "graphics" }] }))
        .unwrap()
    }

    #[test]
    fn samples_do_not_change_what_a_plan_says() {
        let p = plan();
        let mut q = p.clone();
        q.characters[0].picture = Some("a_1".into());
        q.look.as_mut().unwrap().picture = Some("a_2".into());
        q.minutes = Some(20.0);
        assert!(p.says_the_same(&q));
        q.shots[0].says = Some("Again.".into());
        assert!(!p.says_the_same(&q));
        assert_eq!(p.seconds(), 6.5);
    }

    #[test]
    fn a_plan_is_checked_in_words() {
        assert_eq!(plan().check(), Ok(()));
        let mut p = plan();
        p.shots[1].picture = " ".into();
        assert!(p.check().unwrap_err().contains("shot 2"));
        p.shots.clear();
        assert!(p.check().unwrap_err().contains("shots"));
        let mut p = plan();
        p.look.as_mut().unwrap().colors.push("red".into());
        assert!(p.check().unwrap_err().contains("#rrggbb"));
    }
}
