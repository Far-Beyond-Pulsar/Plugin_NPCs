//! The project's bodies and kinds of ground, one file per project.

use std::path::PathBuf;

use npcs_nav::Body;
use npcs_nav::path::Costs;
use npcs_nav::tile::SWUM;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Where the file is, in the project. Without it the defaults apply.
pub const FILE: &str = "Navigation.navtypes";
pub const VERSION: u32 = 1;

/// What a body does where water is too deep to stand in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InWater {
    /// It swims at the surface.
    #[default]
    Swims,
    /// It goes no deeper than it can stand.
    StaysOut,
    /// It walks on along the bed, as if there were none.
    Walks,
}

impl InWater {
    pub const ALL: [Self; 3] = [Self::Swims, Self::StaysOut, Self::Walks];
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NavTypes {
    pub version: u32,
    pub bodies: Vec<BodyType>,
    /// Kinds of ground besides the plain one. A navmesh stores a kind by its
    /// place in this list.
    pub grounds: Vec<GroundType>,
    /// What deep water costs those who swim, as the grounds have it.
    pub swim_cost: f32,
    /// What a newer version or a disabled plugin wrote, kept.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BodyType {
    pub name: String,
    pub radius: f32,
    pub height: f32,
    pub step: f32,
    pub slope: f32,
    pub in_water: InWater,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GroundType {
    pub name: String,
    /// 1 is plain ground; 4 is worth a detour four times as long.
    pub cost: f32,
    /// `#rrggbb`, how the editor draws it.
    pub color: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for BodyType {
    fn default() -> Self {
        let body = Body::default();
        Self {
            name: "Person".into(),
            radius: body.radius,
            height: body.height,
            step: body.step,
            slope: body.slope,
            in_water: InWater::default(),
            extra: Map::new(),
        }
    }
}

impl Default for GroundType {
    fn default() -> Self {
        Self {
            name: String::new(),
            cost: 1.0,
            color: "#8a8f98".into(),
            extra: Map::new(),
        }
    }
}

impl Default for NavTypes {
    fn default() -> Self {
        let ground = |name: &str, cost, color: &str| GroundType {
            name: name.into(),
            cost,
            color: color.into(),
            extra: Map::new(),
        };
        Self {
            version: VERSION,
            bodies: vec![BodyType::default()],
            grounds: vec![
                ground("Mud", 3.0, "#b07d4a"),
                ground("Water", 6.0, "#4a8db0"),
                ground("Road", 0.6, "#c9ccd1"),
            ],
            swim_cost: 3.0,
            extra: Map::new(),
        }
    }
}

impl BodyType {
    pub fn body(&self) -> Body {
        Body {
            radius: self.radius.clamp(0.05, 20.0),
            height: self.height.clamp(0.1, 100.0),
            step: self.step.clamp(0.0, 20.0),
            slope: self.slope,
        }
    }
}

impl NavTypes {
    pub fn path() -> Option<PathBuf> {
        let root = PathBuf::from(engine_state::get_project_path()?);
        // A packaged game has every file under `assets/`.
        Some(
            [root.join("assets").join(FILE), root.join(FILE)]
                .into_iter()
                .find(|path| engine_fs::virtual_fs::is_file(path))
                .unwrap_or_else(|| root.join(FILE)),
        )
    }

    /// The project's, or the defaults when it has none or it cannot be read.
    pub fn load() -> Self {
        let Some(path) = Self::path() else {
            return Self::default();
        };
        match engine_fs::virtual_fs::read_to_string(&path) {
            Ok(text) => Self::parse(&text).unwrap_or_else(|error| {
                tracing::warn!("{FILE}: {error}; the default bodies and grounds are used");
                Self::default()
            }),
            Err(_) => Self::default(),
        }
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        let types: Self = serde_json::from_str(text).map_err(|error| error.to_string())?;
        if types.version > VERSION {
            return Err(format!(
                "it is from a newer version of the engine ({}, this one reads {VERSION})",
                types.version
            ));
        }
        Ok(types)
    }

    pub fn to_text(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }

    /// The number tiles store for the ground called `name`; plain for an
    /// empty name, `None` for one the project does not have.
    pub fn ground(&self, name: &str) -> Option<u8> {
        if name.trim().is_empty() {
            return Some(npcs_nav::tile::PLAIN_GROUND);
        }
        let at = self
            .grounds
            .iter()
            .position(|ground| ground.name.eq_ignore_ascii_case(name.trim()))?;
        u8::try_from(at + 1).ok().filter(|&number| number <= 253)
    }

    pub fn costs(&self) -> Costs {
        let own = self.grounds.iter().map(|ground| ground.cost);
        let mut costs: Vec<f32> = std::iter::once(1.0).chain(own).collect();
        costs.resize(usize::from(SWUM), 1.0);
        costs.push(self.swim_cost);
        Costs(costs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_survives_a_save_with_what_it_does_not_know() {
        let text = r#"{ "version": 1, "bodies": [{ "name": "Dog", "radius": 0.3, "tail": true }], "teams": ["a"] }"#;
        let types = NavTypes::parse(text).unwrap();
        assert_eq!(types.bodies[0].height, Body::default().height);
        assert_eq!(types.bodies[0].in_water, InWater::Swims);
        let again = NavTypes::parse(&types.to_text()).unwrap();
        assert_eq!(again, types);
        assert_eq!(again.extra["teams"][0], "a");
        assert!(NavTypes::parse(r#"{ "version": 99 }"#).is_err());
    }

    #[test]
    fn grounds_are_numbered_by_place() {
        let types = NavTypes::default();
        assert_eq!(
            (
                types.ground(""),
                types.ground(" water "),
                types.ground("Lava")
            ),
            (Some(0), Some(2), None)
        );
        let costs = types.costs().0;
        assert_eq!(costs[..5], [1.0, 3.0, 6.0, 0.6, 1.0]);
        assert_eq!(costs[usize::from(SWUM)], 3.0);
    }
}
