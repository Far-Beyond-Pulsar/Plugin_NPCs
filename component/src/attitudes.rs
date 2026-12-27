//! How the teams take each other: friendly, neutral or hostile.
//!
//! Without a word about them, one team is friendly with itself and hostile to
//! every other, and whoever is on no team is neutral. The project says
//! otherwise in the setting `npcs.attitudes`, and a level with an
//! [`AttitudesComponent`] has the last word; scripts change that one while the
//! game runs, so saved games keep it.
//!
//! The text is `Team, Other: attitude` entries, separated by `;` or new lines.
//! An attitude goes both ways. A team may be set against itself.

use std::collections::BTreeMap;

use engine_class_derive::{engine_class, world_component};
use engine_state::settings::{FieldType, NS_PROJECT, SchemaEntry, global_config};
use pulsar_scene_model::attachments;
use pulsar_scene_model::world_ext::{SceneWorldExt, SpawnObject};
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::attach_value;

use crate::budget::OWNER;
use crate::senses::team;

pub const ATTITUDES_CLASS_NAME: &str = "AttitudesComponent";
/// The project setting.
pub const SETTING: &str = "attitudes";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Attitude {
    Friendly,
    Neutral,
    Hostile,
}

impl Attitude {
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        [Self::Friendly, Self::Neutral, Self::Hostile]
            .into_iter()
            .find(|attitude| text.eq_ignore_ascii_case(attitude.name()))
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Friendly => "friendly",
            Self::Neutral => "neutral",
            Self::Hostile => "hostile",
        }
    }
}

/// Changes how teams take each other in this level.
#[engine_class(category = "NPCs", clone, debug, serialize, deserialize)]
#[serde(default)]
#[derive(Default)]
pub struct AttitudesComponent {
    /// `Guards, Townsfolk: friendly; Townsfolk, Player: neutral`
    #[property]
    pub attitudes: String,
}

#[world_component]
impl AttitudesComponent {}

/// One entry: two teams and how they take each other.
type Entry<'a> = (&'a str, &'a str, Attitude);

/// The entries of `text` that can be read, and those that cannot.
fn read(text: &str) -> (Vec<Entry<'_>>, Vec<&str>) {
    let (mut entries, mut wrong) = (Vec::new(), Vec::new());
    let parts = text.split([';', '\n']).map(str::trim);
    for part in parts.filter(|part| !part.is_empty()) {
        let entry = part.rsplit_once(':').and_then(|(teams, attitude)| {
            let (a, b) = teams.split_once(',')?;
            let (a, b) = (a.trim(), b.trim());
            if a.is_empty() || b.is_empty() {
                return None;
            }
            Some((a, b, Attitude::parse(attitude)?))
        });
        match entry {
            Some(entry) => entries.push(entry),
            None => wrong.push(part),
        }
    }
    (entries, wrong)
}

/// `text` with the attitude between `a` and `b` set, whatever it was.
fn with(text: &str, a: &str, b: &str, attitude: Attitude) -> String {
    let is_pair = |x: &str, y: &str| (x == a && y == b) || (x == b && y == a);
    let mut entries: Vec<Entry> = read(text).0;
    entries.retain(|&(x, y, _)| !is_pair(x, y));
    entries.push((a, b, attitude));
    let written = entries
        .iter()
        .map(|(x, y, attitude)| format!("{x}, {y}: {}", attitude.name()));
    written.collect::<Vec<_>>().join("; ")
}

/// The attitudes of a level, by the numbers of the teams.
#[derive(Clone, Debug, Default)]
pub(crate) struct Attitudes(BTreeMap<(u64, u64), Attitude>);

fn pair(a: u64, b: u64) -> (u64, u64) {
    (a.min(b), a.max(b))
}

impl Attitudes {
    /// Add the entries of `text`; those there already give way.
    fn add(&mut self, text: &str) {
        for (a, b, attitude) in read(text).0 {
            self.0.insert(pair(team(a), team(b)), attitude);
        }
    }

    pub(crate) fn between(&self, a: u64, b: u64) -> Attitude {
        if a == 0 || b == 0 {
            return Attitude::Neutral;
        }
        let set = (!self.0.is_empty()).then(|| self.0.get(&pair(a, b)));
        set.flatten().copied().unwrap_or(if a == b {
            Attitude::Friendly
        } else {
            Attitude::Hostile
        })
    }

    /// The project's, then the level's over them.
    pub(crate) fn of(world: &World) -> Self {
        let mut attitudes = Self::default();
        let set = global_config().get(NS_PROJECT, OWNER, SETTING).ok();
        if let Some(text) = set.as_ref().and_then(|value| value.as_str().ok()) {
            attitudes.add(text);
        }
        for (_, _, level) in attachments::enabled_components::<AttitudesComponent>(world) {
            attitudes.add(&level.attitudes);
        }
        attitudes
    }
}

/// The setting, for the schema of the plugin's project settings.
pub(crate) fn schema() -> SchemaEntry {
    SchemaEntry::new(
        "How teams take each other, as `Team, Other: friendly`, `neutral` or `hostile`, \
         separated by `;`. A team that is not named here is friendly with itself and hostile \
         to every other",
        "",
    )
    .label("Team attitudes")
    .page("NPCs")
    .field_type(FieldType::TextInput {
        placeholder: Some("Guards, Townsfolk: friendly; Townsfolk, Player: neutral".into()),
        multiline: true,
    })
}

/// How `team` takes `other`.
pub fn between(world: &World, team_name: &str, other: &str) -> Attitude {
    Attitudes::of(world).between(team(team_name), team(other))
}

/// Set how two teams take each other, from now on and in saved games.
pub fn set(world: &mut World, a: &str, b: &str, attitude: &str) -> Result<(), String> {
    let (a, b) = (a.trim(), b.trim());
    if a.is_empty() || b.is_empty() {
        return Err("a team has a name".into());
    }
    if [a, b]
        .iter()
        .any(|name| name.contains([',', ';', ':', '\n']))
    {
        return Err("a team's name has no `,`, `;` or `:`".into());
    }
    let attitude = Attitude::parse(attitude)
        .ok_or_else(|| format!("`{attitude}` is not friendly, neutral or hostile"))?;
    let level: Option<Entity> = attachments::enabled_components::<AttitudesComponent>(world)
        .map(|(instance, ..)| instance)
        .next();
    let instance = match level {
        Some(instance) => instance,
        None => {
            let object = world
                .spawn_object(SpawnObject::new("Attitudes"))
                .map_err(|error| error.to_string())?;
            attach_value(world, object, AttitudesComponent::default())
                .map_err(|error| error.to_string())?
        }
    };
    let mut held = world
        .get_mut::<AttitudesComponent>(instance)
        .ok_or("the level's attitudes are gone")?;
    held.attitudes = with(&held.attitudes, a, b, attitude);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn teams_take_each_other_as_said_and_otherwise_as_before() {
        let mut attitudes = Attitudes::default();
        let (a, b, c) = (team("Guards"), team("Townsfolk"), team("Bandits"));
        assert_eq!(attitudes.between(a, a), Attitude::Friendly);
        assert_eq!(attitudes.between(a, b), Attitude::Hostile);
        assert_eq!(attitudes.between(a, 0), Attitude::Neutral);
        attitudes.add("Townsfolk, Guards: neutral\nBandits, Bandits: Hostile; nonsense");
        assert_eq!(attitudes.between(a, b), Attitude::Neutral);
        assert_eq!(attitudes.between(b, a), Attitude::Neutral);
        assert_eq!(attitudes.between(c, c), Attitude::Hostile);
    }

    #[test]
    fn setting_a_pair_replaces_it_whichever_way_round() {
        let text = with("A, B: neutral; C, D: friendly", "B", "A", Attitude::Hostile);
        assert_eq!(text, "C, D: friendly; B, A: hostile");
        assert_eq!(read("x; , y: friendly; a, b: maybe").1.len(), 3);
    }
}
