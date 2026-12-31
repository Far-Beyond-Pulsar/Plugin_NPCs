//! What an assistant and other tools need to read and write the project's
//! navigation types ([`AssetFormat`]): how the file is laid out, and what is
//! wrong with one.

use std::collections::HashSet;

use npcs_component::types::{BodyType, FILE, GroundType, InWater, NavTypes};
use plugin_editor_api::{
    AssetEditor, AssetFile, AssetFormat, AssetProblem, CheckedAsset, ProblemLevel,
};
use serde_json::{Map, Value, json};

use crate::types::{MOST_GROUNDS, TypesEditor};

/// The format, for the plugin's registrations.
pub fn format(origin: &'static str) -> AssetFormat {
    AssetFormat {
        origin,
        extension: "navtypes",
        title: "Navigation types",
        summary: "Who walks in the project's levels, and what each kind of ground costs them.",
        describe,
        check,
        editor: Some(AssetEditor::of::<TypesEditor>()),
    }
}

// ── How it is laid out ──────────────────────────────────────────────────────

fn describe() -> String {
    // Through the file's own text, which has each number as it is saved.
    let text = NavTypes::default().to_text();
    let example: Value = serde_json::from_str(&text).unwrap_or_default();
    let in_water: Map<_, _> = InWater::ALL
        .iter()
        .map(|kind| {
            let meaning = match kind {
                InWater::Swims => "It swims at the surface.",
                InWater::StaysOut => "It goes no deeper than it can stand.",
                InWater::Walks => "It walks on along the bed, as if there were no water.",
            };
            let name = json!(kind).as_str().unwrap_or_default().to_owned();
            (name, json!(meaning))
        })
        .collect();
    json!({
        "file": {
            "version": "Of the file's layout.",
            "bodies": "A list: who walks. A level gets a navmesh for each. At least one.",
            "bodies[].name": "What levels know it by: renaming it leaves them without it.",
            "bodies[].radius": "Metres; how far it stays from walls.",
            "bodies[].height": "Metres.",
            "bodies[].step": "Metres: the highest step it takes.",
            "bodies[].slope": "Degrees: the steepest slope it climbs.",
            "bodies[].in_water": "What it does where water is too deep to stand in: see `in_water`.",
            "grounds": "A list: the kinds of ground besides the plain one. A navmesh stores a kind \
                        by its place here, so add new ones at the end and keep the order.",
            "grounds[].name": "What levels know it by.",
            "grounds[].cost": "Plain ground is 1. At 4 they walk up to four times as far to keep \
                               off it; below 1 they prefer it. More than 0.",
            "grounds[].color": "How the editor draws it: #rrggbb.",
            "swim_cost": "The same for deep water, for those who swim.",
        },
        "in_water": in_water,
        "notes": format!("A project has one such file, {FILE} in its own folder. Without it the \
                          example applies. What is left out has the example's value."),
        "example": example,
    })
    .to_string()
}

// ── What is wrong with one ──────────────────────────────────────────────────

struct Problems(Vec<AssetProblem>);

impl Problems {
    fn add(&mut self, level: ProblemLevel, at: String, message: impl Into<String>) {
        self.0.push(AssetProblem {
            level,
            at,
            message: message.into(),
        });
    }

    /// Levels find a body or a ground by its name, in any case.
    fn names<'a>(&mut self, list: &str, names: impl Iterator<Item = &'a String>) {
        let mut seen = HashSet::new();
        for (n, name) in names.enumerate() {
            let at = format!("/{list}/{n}/name");
            if name.trim().is_empty() {
                let message = "It has no name: a level cannot choose it.";
                self.add(ProblemLevel::Warning, at, message);
            } else if !seen.insert(name.trim().to_lowercase()) {
                let message =
                    format!("Another one is called \"{name}\" too: levels find the first.");
                self.add(ProblemLevel::Warning, at, message);
            }
        }
    }

    /// A number the game brings into its range before it is used. One that is
    /// none, as 1e39 becomes, would be saved as null, and the file not read.
    fn used_as(&mut self, at: String, given: f32, used: f32) {
        if !given.is_finite() {
            self.add(ProblemLevel::Error, at, "The number is too large.");
        } else if given != used {
            let message = format!("{given} is out of range: {used} is used.");
            self.add(ProblemLevel::Warning, at, message);
        }
    }

    /// The least a path counts for a kind of ground is `npcs_nav`'s.
    fn cost(&mut self, at: &str, cost: f32) {
        self.used_as(at.to_owned(), cost, cost.max(0.01));
    }

    fn body(&mut self, n: usize, body: &BodyType) {
        let at = |field: &str| format!("/bodies/{n}/{field}");
        let used = body.body();
        self.used_as(at("radius"), body.radius, used.radius);
        self.used_as(at("height"), body.height, used.height);
        self.used_as(at("step"), body.step, used.step);
        // As building a navmesh takes it.
        self.used_as(at("slope"), body.slope, body.slope.clamp(0.0, 89.0));
    }

    fn ground(&mut self, n: usize, ground: &GroundType) {
        self.cost(&format!("/grounds/{n}/cost"), ground.cost);
        let hex = ground.color.strip_prefix('#').unwrap_or_default();
        if hex.len() != 6 || !hex.bytes().all(|digit| digit.is_ascii_hexdigit()) {
            let message = format!("\"{}\" is no #rrggbb: it is drawn white.", ground.color);
            let at = format!("/grounds/{n}/color");
            self.add(ProblemLevel::Warning, at, message);
        }
    }
}

/// Where `given` has the first number that is beyond what an `f32` holds.
fn beyond_f32(given: &Value, at: &str) -> Option<String> {
    match given {
        Value::Number(number) => {
            let number = number.as_f64()?;
            (number.abs() > f64::from(f32::MAX)).then(|| at.to_owned())
        }
        Value::Object(fields) => fields
            .iter()
            .find_map(|(name, field)| beyond_f32(field, &format!("{at}/{name}"))),
        Value::Array(items) => items
            .iter()
            .enumerate()
            .find_map(|(n, item)| beyond_f32(item, &format!("{at}/{n}"))),
        _ => None,
    }
}

fn check(file: &AssetFile, text: &str) -> Result<CheckedAsset, String> {
    let mut problems = Problems(Vec::new());
    let types = match NavTypes::parse(text) {
        Ok(types) => types,
        // Where the parser refuses a number that is too large, it does not say
        // which field has it.
        Err(why) if why.contains("number out of range") => {
            let given = serde_json::from_str::<Value>(text).unwrap_or_default();
            let at = beyond_f32(&given, "").ok_or(why)?;
            problems.used_as(at, f32::INFINITY, f32::MAX);
            return Ok(CheckedAsset {
                text: text.to_owned(),
                problems: problems.0,
            });
        }
        Err(why) => return Err(why),
    };
    if types.bodies.is_empty() {
        let message = "Nobody walks: levels get no navmesh.";
        problems.add(ProblemLevel::Error, "/bodies".to_owned(), message);
    }
    if types.grounds.len() > MOST_GROUNDS {
        let message = format!("A navmesh tells {MOST_GROUNDS} kinds of ground apart, no more.");
        problems.add(ProblemLevel::Error, "/grounds".to_owned(), message);
    }
    problems.names("bodies", types.bodies.iter().map(|body| &body.name));
    problems.names("grounds", types.grounds.iter().map(|ground| &ground.name));
    for (n, body) in types.bodies.iter().enumerate() {
        problems.body(n, body);
    }
    for (n, ground) in types.grounds.iter().enumerate() {
        problems.ground(n, ground);
    }
    problems.cost("/swim_cost", types.swim_cost);
    // What a packaged game has is under `assets/`.
    if ![FILE.to_owned(), format!("assets/{FILE}")].contains(&file.relative) {
        let message = format!("Only {FILE} in the project's own folder is read.");
        problems.add(ProblemLevel::Warning, String::new(), message);
    }
    problems.0.sort_by_key(|problem| problem.level);
    Ok(CheckedAsset {
        text: types.to_text(),
        problems: problems.0,
    })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use gpui::{AppContext as _, TestAppContext};
    use plugin_editor_api::OpenAssetState;

    use core::prelude::v1::test;

    use super::*;

    fn checked(value: &Value) -> Result<CheckedAsset, String> {
        let file = AssetFile {
            project: "project".into(),
            path: PathBuf::from("project").join(FILE),
            relative: FILE.to_owned(),
        };
        check(&file, &value.to_string())
    }

    fn example() -> Value {
        let layout: Value = serde_json::from_str(&describe()).unwrap();
        layout["example"].clone()
    }

    #[test]
    fn the_example_works_and_unknown_fields_survive() {
        let checked_example = checked(&example()).unwrap();
        assert_eq!(checked_example.problems, []);

        let mut value = example();
        value["teams"] = json!(["a"]);
        value["bodies"][0]["tail"] = json!(true);
        value["grounds"][1]["wet"] = json!(1);
        let checked = checked(&value).unwrap();
        assert!(checked.works());
        let kept: Value = serde_json::from_str(&checked.text).unwrap();
        assert_eq!(kept, value);
    }

    #[test]
    fn a_wrong_file_is_refused_with_the_reason() {
        assert!(
            checked(&json!({ "version": 99 }))
                .unwrap_err()
                .contains("newer")
        );
        let flies = json!({ "bodies": [{ "in_water": "flies" }] });
        assert!(checked(&flies).unwrap_err().contains("stays_out"));

        let refused = |value: Value| {
            let checked = checked(&value).unwrap();
            assert!(!checked.works(), "{value}");
            checked.problems[0].at.clone()
        };
        assert_eq!(refused(json!({ "bodies": [] })), "/bodies");
        // Too large for what holds them: saved as null, the file would not be
        // read again.
        for part in ["radius", "height", "step", "slope"] {
            let mut giant = json!({ "bodies": [{ "name": "Giant" }] });
            giant["bodies"][0][part] = json!(1e39);
            assert_eq!(refused(giant), format!("/bodies/0/{part}"));
        }
        assert_eq!(refused(json!({ "swim_cost": 1e39 })), "/swim_cost");
        let dear = json!({ "grounds": [{ "name": "Lava", "cost": 1e39 }] });
        assert_eq!(refused(dear), "/grounds/0/cost");
    }

    /// Projects have such files, and could not change them otherwise.
    #[test]
    fn what_the_game_makes_do_with_is_a_warning() {
        let told = |value: Value| {
            let checked = checked(&value).unwrap();
            assert!(checked.works(), "{:?}", checked.problems);
            checked.problems[0].at.clone()
        };
        let twice = json!({ "grounds": [{ "name": "Mud" }, { "name": "mud " }] });
        assert_eq!(told(twice), "/grounds/1/name");
        assert_eq!(
            told(json!({ "grounds": [{ "name": " " }] })),
            "/grounds/0/name"
        );
        assert_eq!(told(json!({ "swim_cost": 0 })), "/swim_cost");
        let steep = json!({ "bodies": [{ "name": "Goat", "slope": 120 }] });
        assert_eq!(told(steep), "/bodies/0/slope");
    }

    #[test]
    fn numbers_out_of_range_are_told_of() {
        let giant = json!({ "bodies": [{ "name": "Giant", "radius": 50 }] });
        let checked = checked(&giant).unwrap();
        assert!(checked.works());
        assert_eq!(checked.problems[0].at, "/bodies/0/radius");
        assert!(checked.problems[0].message.contains("20 is used"));
    }

    #[gpui::test]
    fn the_open_file_is_replaced_as_one_step_and_saved(cx: &mut TestAppContext) {
        let folder = std::env::temp_dir().join(format!("npcs_types_{}", std::process::id()));
        engine_fs::virtual_fs::create_dir_all(&folder).unwrap();
        let path = folder.join(FILE);
        let first = NavTypes::default().to_text();
        std::fs::write(&path, &first).unwrap();
        let opened = path.clone();
        let editor = cx.update(|cx| cx.new(|cx| TypesEditor::open(opened, cx)));

        let tools = format("test").editor.unwrap();
        let look = |cx: &mut TestAppContext| match cx.update(|cx| (tools.look)(&path, cx)) {
            Some(OpenAssetState::Ready { text, saved, .. }) => (text, saved),
            other => panic!("{other:?}"),
        };
        assert_eq!(look(cx), (first.clone(), true));

        let mut value = example();
        value["bodies"][0]["name"] = json!("Dog");
        let next = checked(&value).unwrap().text;
        cx.update(|cx| (tools.replace)(&path, &next, cx)).unwrap();
        assert_eq!(look(cx), (next.clone(), true));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), next);

        editor.update(cx, |editor, cx| editor.undo(cx));
        assert_eq!(look(cx), (first, false));
        std::fs::remove_dir_all(&folder).ok();
    }
}
