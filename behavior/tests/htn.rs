//! What a Task Network plans: the guard of the example, shared Tasks,
//! counters and the plans it keeps.

use npcs_behavior::document::Behavior;
use npcs_behavior::htn::{NoPlan, Usable, Why};
use npcs_behavior::tree::{self, NetworkSpec, Problem, Source, Value};
use serde_json::{Value as Json, json};

fn memory(id: &str) -> Json {
    json!({ "memory": id })
}

fn set(value: &str) -> Json {
    json!({ "value": value })
}

fn compare(value: &str, is: &str, than: Json) -> Json {
    json!({ "value": value, "is": is, "than": than })
}

/// A step that is told by its name.
fn step(name: &str, needs: Json, effects: Json) -> Json {
    json!({
        "kind": "send_event", "name": name, "settings": { "name": name },
        "conditions": needs, "action": { "effects": effects },
    })
}

fn walk(to: &str, needs: Json) -> Json {
    json!({
        "kind": "move_to", "name": "Move To", "settings": { "to": memory(to) },
        "conditions": needs,
    })
}

fn task(name: &str, methods: &[&str]) -> Json {
    json!({ "kind": "compound", "name": name, "children": methods })
}

fn way(name: &str, when: Json, steps: &[&str]) -> Json {
    json!({ "kind": "method", "name": name, "conditions": when, "children": steps })
}

fn value(id: &str, value_type: &str, default: Json) -> Json {
    json!({ "id": id, "name": id, "type": value_type, "default": default })
}

fn sensed(id: &str, value_type: &str, sense: &str) -> Json {
    let mut filled = json!({ "sense": sense });
    if sense == "nearest" {
        filled["class"] = json!("Weapon");
    }
    json!({ "id": id, "name": id, "type": value_type, "filled_by": filled })
}

fn reach_params() -> Json {
    json!([
        { "id": "thing", "name": "Thing", "type": "object" },
        { "id": "door", "name": "Door", "type": "object" },
        { "id": "open", "name": "Way open", "type": "yes_no" },
    ])
}

fn reach(of: &str, thing: &str, door: &str, open: &str) -> Json {
    json!({ "kind": "use", "of": of, "params": {
        "thing": memory(thing), "door": memory(door), "open": memory(open),
    } })
}

/// The cards of Reach.
fn reaching() -> Json {
    let yes = json!([compare("open", "equal", json!(true))]);
    json!({
        "t_reach": { "kind": "compound", "name": "Reach",
            "children": ["m_walk", "m_unlock"], "task_params": reach_params() },
        "m_walk": way("Walk there", yes.clone(), &["s_thing"]),
        "m_unlock": way("Unlock first", json!([compare("has_key", "equal", json!(true))]),
            &["s_door", "s_unlock", "s_thing"]),
        "s_thing": walk("thing", yes),
        "s_door": walk("door", json!([])),
        "s_unlock": step("Unlock", json!([]),
            json!([{ "value": "open", "to": true, "as": "expected" }])),
    })
}

fn guard() -> Json {
    let target = json!([set("target")]);
    let armed = compare("armed", "equal", json!(true));
    let ammo = compare("ammo", "more", json!(0));
    let mut file = json!({ "version": 1, "root": "network", "memory": [
        sensed("target", "object", "seen"),
        sensed("noise", "position", "heard"),
        sensed("weapon", "object", "nearest"),
        value("armoury_door", "object", json!(2)),
        value("hall_door", "object", json!(3)),
        value("alarm", "object", json!(4)),
        value("armoury_open", "yes_no", json!(true)),
        value("hall_open", "yes_no", json!(true)),
        value("has_key", "yes_no", json!(false)),
        value("armed", "yes_no", json!(false)),
        value("raised", "yes_no", json!(false)),
        value("ammo", "integer", json!(6)),
        value("magazines", "integer", json!(2)),
    ], "nodes": {
        "network": { "kind": "network", "children": ["t_guard", "t_attack", "t_reach"] },

        "t_guard": task("Be a guard", &["m_fight", "m_investigate", "m_patrol"]),
        "m_fight": way("Fight", target.clone(), &["u_attack"]),
        "m_investigate": way("Investigate", json!([set("noise")]),
            &["s_to_noise", "s_look", "s_forget"]),
        "m_patrol": way("Patrol", json!([]), &["s_route", "s_wait"]),
        "s_to_noise": walk("noise", json!([set("noise")])),
        "s_look": step("Look Around", json!([]), json!([])),
        "s_forget": step("Clear noise", json!([]),
            json!([{ "value": "noise", "do": "clear", "as": "expected" }])),
        "s_route": step("Follow Route", json!([]), json!([])),
        "s_wait": step("Wait", json!([]), json!([])),

        "t_attack": task("Attack", &["m_shoot", "m_reload", "m_fetch", "m_alarm", "m_hold"]),
        "m_shoot": way("Shoot", json!([armed.clone(), ammo.clone()]),
            &["s_to_target", "s_warn", "s_fire"]),
        "s_to_target": walk("target", target.clone()),
        "s_warn": step("Shout Warning", target.clone(), json!([])),
        "s_fire": step("Fire", target, json!([
            { "value": "ammo", "do": "add", "to": -1 },
            { "value": "target", "do": "clear", "as": "hoped" },
        ])),
        "m_reload": way("Reload", json!([
            armed, compare("ammo", "less", json!(1)), compare("magazines", "more", json!(0)),
        ]), &["s_reload", "u_attack"]),
        "s_reload": step("Reload", json!([]), json!([
            { "value": "magazines", "do": "add", "to": -1 },
            { "value": "ammo", "to": 6 },
        ])),
        "u_attack": { "kind": "use", "of": "t_attack" },
        "m_fetch": way("Fetch one",
            json!([compare("armed", "equal", json!(false)), set("weapon"), ammo]),
            &["u_weapon", "s_pick", "u_attack"]),
        "u_weapon": reach("t_reach", "weapon", "armoury_door", "armoury_open"),
        "s_pick": step("Pick Up", json!([set("weapon")]), json!([
            { "value": "armed", "to": true },
            { "value": "weapon", "do": "clear", "as": "expected" },
        ])),
        "m_alarm": way("Raise alarm", json!([compare("raised", "equal", json!(false))]),
            &["u_alarm", "s_pull"]),
        "u_alarm": reach("t_reach", "alarm", "hall_door", "hall_open"),
        "s_pull": step("Pull Alarm", json!([]), json!([{ "value": "raised", "to": true }])),
        "m_hold": way("Hold", json!([]), &["s_cover", "s_wait"]),
        "s_cover": step("Take Cover", json!([]), json!([])),
    } });
    let nodes = file["nodes"].as_object_mut().unwrap();
    nodes.extend(reaching().as_object().unwrap().clone());
    file
}

fn load(file: Json) -> Behavior {
    Behavior::load(&file.to_string()).unwrap()
}

fn compile(file: Json, shared: Option<Json>) -> (Option<NetworkSpec>, Vec<Problem>) {
    let shared = shared.map(load);
    tree::network("guard.behavior", &load(file), "network", &|name| {
        shared.clone().filter(|_| name == "items.behavior")
    })
}

fn built(file: Json) -> NetworkSpec {
    let (spec, problems) = compile(file, None);
    spec.unwrap_or_else(|| panic!("{problems:?}"))
}

/// The memory of an NPC with the defaults, but for `with`.
fn knows(spec: &NetworkSpec, with: &[(&str, Value)]) -> Vec<Value> {
    let mut memory: Vec<Value> = spec.memory.iter().map(|it| it.default.clone()).collect();
    for (id, value) in with {
        let slot = spec.memory.iter().position(|it| it.id == *id).unwrap();
        memory[slot] = value.clone();
    }
    memory
}

/// The plan in words, a walk with where to; the plan is checked by running it
/// forward.
fn steps(spec: &NetworkSpec, memory: &[Value]) -> Vec<String> {
    let (found, _) = spec.plan(memory, Usable::default());
    let found = (*found).clone().unwrap();
    let state = spec.state(memory);
    let ran = spec
        .search
        .run_forward(&found.steps, &state, Usable::default());
    assert!(ran.is_some(), "{found:?}");
    found
        .steps
        .iter()
        .map(|&n| {
            let step = &spec.steps[usize::from(n)];
            match step.inputs.iter().find(|(id, _)| id == "to") {
                Some((_, Source::Slot(slot))) => {
                    format!("{} {}", step.name, spec.memory[*slot].name)
                }
                _ => step.name.clone(),
            }
        })
        .collect()
}

#[test]
fn the_guard_does_what_the_seven_cases_say() {
    let spec = built(guard());
    let yes = Value::YesNo(true);
    let no = Value::YesNo(false);
    let none = Value::Integer(0);
    let cases: [(&[(&str, Value)], &[&str]); 7] = [
        (
            &[("armed", yes.clone())],
            &["Move To target", "Shout Warning", "Fire"],
        ),
        (
            &[("armed", yes.clone()), ("ammo", none.clone())],
            &["Reload", "Move To target", "Shout Warning", "Fire"],
        ),
        (
            &[],
            &[
                "Move To weapon",
                "Pick Up",
                "Move To target",
                "Shout Warning",
                "Fire",
            ],
        ),
        (
            &[("armoury_open", no.clone()), ("has_key", yes.clone())],
            &[
                "Move To armoury_door",
                "Unlock",
                "Move To weapon",
                "Pick Up",
                "Move To target",
                "Shout Warning",
                "Fire",
            ],
        ),
        (&[("armoury_open", no)], &["Move To alarm", "Pull Alarm"]),
        (
            &[
                ("armed", yes.clone()),
                ("ammo", none.clone()),
                ("magazines", none.clone()),
            ],
            &["Move To alarm", "Pull Alarm"],
        ),
        (
            &[
                ("armed", yes.clone()),
                ("ammo", none.clone()),
                ("magazines", none),
                ("raised", yes),
            ],
            &["Take Cover", "Wait"],
        ),
    ];
    for (with, expected) in cases {
        let mut with = with.to_vec();
        with.extend([("target", Value::Object(9)), ("weapon", Value::Object(1))]);
        assert_eq!(steps(&spec, &knows(&spec, &with)), expected, "{with:?}");
    }
}

#[test]
fn a_task_is_one_for_each_set_of_arguments() {
    let spec = built(guard());
    let names: Vec<&str> = spec.tasks.iter().map(|task| task.name.as_str()).collect();
    assert_eq!(names, ["Be a guard", "Attack", "Reach", "Reach"]);
    assert_eq!(spec.counters.len(), 2);
}

#[test]
fn the_same_situation_is_searched_once() {
    let spec = built(guard());
    let target = |object| knows(&spec, &[("target", Value::Object(object))]);
    assert!(spec.plan(&target(1), Usable::default()).1);
    // Another target, and all it looks at is the same.
    assert!(!spec.plan(&target(2), Usable::default()).1);
    assert!(spec.plan(&knows(&spec, &[]), Usable::default()).1);
    let left_out = Usable {
        steps: !1,
        ..Usable::default()
    };
    assert!(spec.plan(&target(1), left_out).1);
}

#[test]
fn a_value_a_counter_is_compared_with_is_part_of_the_key() {
    let mut file = guard();
    file["memory"]
        .as_array_mut()
        .unwrap()
        .push(value("least", "integer", json!(0)));
    file["nodes"]["m_shoot"]["conditions"][1]["than"] = memory("least");
    let spec = built(file);
    let with = |least| {
        knows(
            &spec,
            &[
                ("armed", Value::YesNo(true)),
                ("target", Value::Object(9)),
                ("least", Value::Integer(least)),
                // So that nothing is left but to hold.
                ("raised", Value::YesNo(true)),
            ],
        )
    };
    assert_eq!(steps(&spec, &with(0))[0], "Move To target");
    let (found, searched) = spec.plan(&with(10), Usable::default());
    assert!(searched);
    let found = (*found).clone().unwrap();
    assert_eq!(spec.steps[usize::from(found.steps[0])].name, "Take Cover");
}

#[test]
fn the_trace_says_why_a_higher_way_was_passed_over() {
    let spec = built(guard());
    let memory = knows(&spec, &[("target", Value::Object(9))]);
    let (found, trace) = spec.trace(&memory, Usable::default());
    assert!(found.is_ok());
    let stopped = |name: &str| {
        let tried = trace
            .iter()
            .find(|tried| spec.methods[usize::from(tried.method)].name == name);
        tried.map(|tried| tried.stopped.map(|stop| stop.why))
    };
    assert!(matches!(stopped("Shoot"), Some(Some(Why::Facts(_)))));
    // No weapon anywhere.
    assert!(matches!(stopped("Fetch one"), Some(Some(Why::Facts(_)))));
    assert_eq!(stopped("Raise alarm"), Some(None));
    assert_eq!(stopped("Hold"), None);
}

#[test]
fn a_task_may_be_in_another_file() {
    let mut items = json!({ "version": 1, "nodes": reaching() });
    let mut file = guard();
    let nodes = file["nodes"].as_object_mut().unwrap();
    for id in reaching().as_object().unwrap().keys() {
        nodes.remove(id);
    }
    nodes["network"]["children"] = json!(["t_guard", "t_attack"]);
    nodes["u_weapon"]["of"] = json!("items.behavior#t_reach");
    nodes["u_alarm"]["of"] = json!("items.behavior#t_reach");
    // The key is the caller's, so the shared Task has to be given it.
    let (spec, problems) = compile(file.clone(), Some(items.clone()));
    assert!(spec.is_none());
    assert!(
        problems
            .iter()
            .any(|problem| problem.message.contains("only its parameters")),
        "{problems:?}"
    );

    let key = json!({ "id": "key", "name": "Has key", "type": "yes_no" });
    items["nodes"]["t_reach"]["task_params"]
        .as_array_mut()
        .unwrap()
        .push(key);
    items["nodes"]["m_unlock"]["conditions"][0]["value"] = json!("key");
    file["nodes"]["u_weapon"]["params"]["key"] = memory("has_key");
    file["nodes"]["u_alarm"]["params"]["key"] = memory("has_key");
    let (spec, problems) = compile(file, Some(items));
    let spec = spec.unwrap_or_else(|| panic!("{problems:?}"));
    let memory = knows(
        &spec,
        &[
            ("target", Value::Object(9)),
            ("weapon", Value::Object(1)),
            ("armoury_open", Value::YesNo(false)),
            ("has_key", Value::YesNo(true)),
        ],
    );
    assert_eq!(
        steps(&spec, &memory)[..2],
        ["Move To armoury_door", "Unlock"]
    );
}

#[test]
fn a_step_cannot_write_what_it_was_not_given_a_place_for() {
    let mut file = guard();
    file["nodes"]["u_weapon"]["params"]["open"] = json!(false);
    let (spec, problems) = compile(file, None);
    assert!(spec.is_none());
    assert!(
        problems
            .iter()
            .any(|problem| problem.node.as_deref() == Some("u_weapon")),
        "{problems:?}"
    );
}

#[test]
fn a_network_with_nothing_that_fits_says_so() {
    let mut file = guard();
    file["nodes"]["t_guard"]["children"] = json!(["m_fight"]);
    let spec = built(file);
    let (found, _) = spec.plan(&knows(&spec, &[]), Usable::default());
    assert_eq!(*found, Err(NoPlan::NoWay));
}
