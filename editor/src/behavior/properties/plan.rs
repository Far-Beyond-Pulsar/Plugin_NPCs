//! The properties of a Plan card and of its actions: goals, costs, effects,
//! and *Try it*, which plans from values set by hand.

use std::rc::Rc;

use gpui::*;
use npcs_behavior::document::{
    ActionData, Behavior, Condition, Does, EXPECTED_WITHIN, Effect, Goal, Input, Is, Keep, Made,
    NearCost, Node, PER_METRE, ValueType,
};
use npcs_behavior::tree::{Outcome, Tree, Value as Held, What};
use npcs_behavior::{edit, kinds, why};
use rust_i18n::t;
use serde_json::{Value, json};
use ui::{ActiveTheme as _, IconName, h_flex, v_flex};

use super::{Choose, PropertiesPanel, Set, Write, is_title, line, section, shown, typed};
use crate::behavior::editor::{BehaviorEditor, Trial};

const NUMBERS: [ValueType; 2] = [ValueType::Number, ValueType::Integer];

/// Ways passed over that *Try it* lists of a Task Network.
const LISTED: usize = 40;

/// A change of one card's action data.
fn action_of(node: &mut Node) -> &mut ActionData {
    node.action.get_or_insert_with(ActionData::default)
}

fn effect_of(node: &mut Node, index: usize) -> Option<&mut Effect> {
    action_of(node).effects.get_mut(index)
}

/// The comparisons of a goal that `wants` picks.
fn of_goal(node: &mut Node, goal: usize, wants: bool) -> Option<&mut Vec<Condition>> {
    let goal = node.goals.get_mut(goal)?;
    Some(if wants {
        &mut goal.wants
    } else {
        &mut goal.when
    })
}

fn does_title(does: Does) -> String {
    match does {
        Does::Set => t!("Npcs.Behavior.Plan.Set"),
        Does::Clear => t!("Npcs.Behavior.Plan.Clear"),
        Does::Fill => t!("Npcs.Behavior.Plan.Fill"),
        Does::Add => t!("Npcs.Behavior.Plan.Add"),
    }
    .to_string()
}

fn made_title(made: Made) -> String {
    match made {
        Made::Written => t!("Npcs.Behavior.Plan.Written"),
        Made::Expected => t!("Npcs.Behavior.Plan.Expected"),
        Made::Hoped => t!("Npcs.Behavior.Plan.Hoped"),
    }
    .to_string()
}

fn yes_no_title(yes: bool) -> String {
    if yes { "yes" } else { "no" }.to_owned()
}

/// Whether a Plan card leads to the card `id`.
pub(super) fn is_action(behavior: &Behavior, id: &str) -> bool {
    behavior
        .nodes
        .values()
        .any(|node| node.kind == kinds::PLAN && node.children.iter().any(|child| child == id))
}

/// Which action of a Plan card can lead to which, and to which goal, as far
/// as what they need and change says.
pub(super) fn leads(id: &str, editor: &Entity<BehaviorEditor>, cx: &App) -> Option<AnyElement> {
    let theme = cx.theme();
    let tree = editor.read(cx).plan_tree()?;
    let card = tree.cards.iter().position(|card| card.id == id)?;
    let What::Plan(plan) = &tree.cards[card].what else {
        return None;
    };
    if plan.actions.is_empty() {
        return None;
    }
    let name = |n: usize| tree.cards[plan.actions[n].card].name.as_str();
    let words = |bits: u64| why::facts(&tree, card, bits, &|_| String::new()).join(", ");
    let said = |text: String| {
        div()
            .pl_2()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(text)
    };
    let mut panel = section(t!("Npcs.Behavior.Plan.LeadsTo").to_string(), cx);
    for (n, leads) in plan.leads().into_iter().enumerate() {
        let mut row = v_flex()
            .w_full()
            .child(div().text_xs().child(name(n).to_owned()));
        let nowhere = leads.actions.is_empty() && leads.goals.is_empty();
        for (to, bits) in leads.actions {
            row = row.child(said(format!("→ {} ({})", name(to), words(bits))));
        }
        for (goal, bits) in leads.goals {
            let goal = plan.goals[goal].name.clone();
            let text = t!(
                "Npcs.Behavior.Plan.Reaches",
                goal = goal,
                facts = words(bits)
            );
            row = row.child(said(text.to_string()));
        }
        if nowhere {
            row = row.child(said(t!("Npcs.Behavior.Plan.LeadsNowhere").to_string()));
        }
        if leads.from_world != 0 {
            let text = t!(
                "Npcs.Behavior.Plan.FromWorld",
                facts = words(leads.from_world)
            );
            row = row.child(said(text.to_string()));
        }
        panel = panel.child(row);
    }
    Some(panel.into_any_element())
}

impl PropertiesPanel {
    /// A text field for a number of zero or more; nothing typed is `None`.
    fn number_field(
        &mut self,
        key: String,
        now: Option<f64>,
        put: impl Fn(&mut BehaviorEditor, Option<f64>, &mut Context<BehaviorEditor>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let write: Write = Rc::new(move |editor, text, cx| {
            let value = text
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|value| value.is_finite() && *value >= 0.0);
            if value.is_some() || text.trim().is_empty() {
                put(editor, value, cx);
            }
        });
        let now = now.map(edit::number).unwrap_or_default();
        self.text(&key, &now, "", write, window, cx)
    }

    /// The goals of a Plan card.
    pub(super) fn goals(
        &mut self,
        id: &str,
        node: &Node,
        behavior: &Behavior,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let mut panel = section(t!("Npcs.Behavior.Plan.Goals").to_string(), cx);
        for (g, goal) in node.goals.iter().enumerate() {
            let field = format!("goals/{g}");
            let name: Write = {
                let (id, field) = (id.to_owned(), field.clone());
                Rc::new(move |editor, text, cx| {
                    editor.edit_card("Edit goal", &id, &format!("{field}/name"), cx, |node| {
                        if let Some(goal) = node.goals.get_mut(g) {
                            goal.name = text.trim().to_owned();
                        }
                    })
                })
            };
            let remove = self.on_card(id, &field, move |node| {
                if g < node.goals.len() {
                    node.goals.remove(g);
                }
            });
            let name = self.text(
                &format!("{id}/{field}/name"),
                &goal.name,
                &goal.id,
                name,
                window,
                cx,
            );
            let set: Set = Rc::new(move |node, input| {
                if let (Some(goal), Some(input)) = (node.goals.get_mut(g), input) {
                    goal.priority = input;
                }
            });
            let priority = self.input(
                id,
                &format!("{field}/priority"),
                behavior,
                &NUMBERS,
                Some(&goal.priority),
                set,
                window,
                cx,
            );
            let mut row = v_flex()
                .w_full()
                .gap_1()
                .p_2()
                .rounded(theme.radius)
                .bg(theme.muted.opacity(0.4))
                .child(
                    h_flex()
                        .gap_2()
                        .child(div().flex_1().child(name))
                        .child(self.button(
                            format!("{id}/{field}/remove"),
                            IconName::Trash,
                            t!("Npcs.Behavior.Remove").to_string(),
                            remove,
                        )),
                )
                .child(line(
                    t!("Npcs.Behavior.Plan.Priority").to_string(),
                    priority,
                    cx,
                ));
            for (wants, title) in [
                (false, t!("Npcs.Behavior.Plan.AppliesWhen")),
                (true, t!("Npcs.Behavior.Plan.Wants")),
            ] {
                let list = if wants { &goal.wants } else { &goal.when };
                row = row.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(title.to_string()),
                );
                for (index, comparison) in list.iter().enumerate() {
                    row = row.child(
                        self.comparison(id, behavior, g, wants, index, comparison, window, cx),
                    );
                }
                let first = behavior.memory.first().map(|value| value.id.clone());
                let list = if wants { "wants" } else { "when" };
                let add = self.on_card(id, &format!("{field}/{list}/add"), move |node| {
                    if let Some(list) = of_goal(node, g, wants) {
                        list.push(Condition {
                            value: first.clone(),
                            ..Condition::default()
                        });
                    }
                });
                row = row.child(self.add(
                    format!("{id}/{field}/{list}/add"),
                    t!("Npcs.Behavior.Plan.AddComparison").to_string(),
                    add,
                ));
            }
            panel = panel.child(row);
        }
        let goal = edit::fresh_id("g", |taken| node.goals.iter().any(|goal| goal.id == taken));
        let add = self.on_card(id, "goals/add", move |node| {
            node.goals.push(Goal {
                id: goal.clone(),
                priority: Input::Fixed(json!(10)),
                ..Goal::default()
            })
        });
        panel
            .child(self.add(
                format!("{id}/goals/add"),
                t!("Npcs.Behavior.Plan.AddGoal").to_string(),
                add,
            ))
            .into_any_element()
    }

    /// One comparison of a goal.
    #[expect(clippy::too_many_arguments)]
    fn comparison(
        &mut self,
        id: &str,
        behavior: &Behavior,
        goal: usize,
        wants: bool,
        index: usize,
        comparison: &Condition,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let field = format!(
            "goals/{goal}/{}/{index}",
            if wants { "wants" } else { "when" }
        );
        let change = |this: &Self, change: Rc<dyn Fn(&mut Condition)>| {
            this.on_card(id, &field, move |node| {
                let list = of_goal(node, goal, wants);
                if let Some(comparison) = list.and_then(|list| list.get_mut(index)) {
                    change(comparison);
                }
            })
        };
        let subjects = behavior
            .memory
            .iter()
            .map(|value| {
                let memory = value.id.clone();
                let pick = Rc::new(move |condition: &mut Condition| {
                    condition.value = Some(memory.clone());
                });
                (value.name.clone(), change(self, pick))
            })
            .collect();
        let value = comparison
            .value
            .as_deref()
            .and_then(|value| behavior.memory.iter().find(|memory| memory.id == value));
        let subject = value.map_or_else(
            || t!("Npcs.Behavior.Choose").to_string(),
            |value| value.name.clone(),
        );
        let value_type = value.map(|value| value.value_type);
        let ordered = value_type.is_some_and(|value_type| NUMBERS.contains(&value_type));
        let tests = [
            Is::Set,
            Is::NotSet,
            Is::Equal,
            Is::NotEqual,
            Is::More,
            Is::Less,
        ]
        .into_iter()
        .filter(|is| ordered || !matches!(is, Is::More | Is::Less))
        .map(|is| {
            let pick = Rc::new(move |condition: &mut Condition| condition.is = is);
            (is_title(is), change(self, pick))
        })
        .collect();
        let remove = self.on_card(id, &field, move |node| {
            if let Some(list) = of_goal(node, goal, wants)
                && index < list.len()
            {
                list.remove(index);
            }
        });
        let mut row = v_flex().w_full().gap_1().child(
            h_flex()
                .gap_2()
                .child(self.menu(format!("{id}/{field}/subject"), subject, subjects))
                .child(self.menu(format!("{id}/{field}/is"), is_title(comparison.is), tests))
                .child(self.button(
                    format!("{id}/{field}/remove"),
                    IconName::Trash,
                    t!("Npcs.Behavior.Remove").to_string(),
                    remove,
                )),
        );
        if let Some(value_type) =
            value_type.filter(|_| !matches!(comparison.is, Is::Set | Is::NotSet))
        {
            let set: Set = Rc::new(move |node, input| {
                let list = of_goal(node, goal, wants);
                if let Some(comparison) = list.and_then(|list| list.get_mut(index)) {
                    comparison.than = input;
                }
            });
            row = row.child(self.input(
                id,
                &format!("{field}/than"),
                behavior,
                &[value_type],
                comparison.than.as_ref(),
                set,
                window,
                cx,
            ));
        }
        row.into_any_element()
    }

    /// What the planner knows of an action: its cost and its effects.
    pub(super) fn action(
        &mut self,
        id: &str,
        node: &Node,
        behavior: &Behavior,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let data = node.action.clone().unwrap_or_default();
        let none = t!("Npcs.Behavior.None").to_string();
        let mut panel = section(t!("Npcs.Behavior.Plan.Action").to_string(), cx);
        let card = id.to_owned();
        let cost = self.number_field(
            format!("{id}/cost"),
            Some(f64::from(data.cost)),
            move |editor, value, cx| {
                if let Some(value) = value.filter(|&value| value >= 1.0) {
                    editor.edit_card("Edit cost", &card, "cost", cx, |node| {
                        action_of(node).cost = value as u32;
                    });
                }
            },
            window,
            cx,
        );
        panel = panel.child(line(t!("Npcs.Behavior.Plan.Cost").to_string(), cost, cx));

        let mut places = vec![(
            none.clone(),
            self.on_card(id, "near", |node| action_of(node).near = None),
        )];
        places.extend(
            behavior
                .memory
                .iter()
                .filter(|value| matches!(value.value_type, ValueType::Object | ValueType::Position))
                .map(|value| {
                    let memory = value.id.clone();
                    let choose = self.on_card(id, "near", move |node| {
                        action_of(node).near = Some(NearCost {
                            value: memory.clone(),
                            per_metre: PER_METRE,
                        })
                    });
                    (value.name.clone(), choose)
                }),
        );
        let near = data.near.as_ref().map_or_else(
            || none.clone(),
            |near| edit::memory_name(behavior, &near.value),
        );
        let menu = self.menu(format!("{id}/near"), near, places);
        panel = panel.child(line(t!("Npcs.Behavior.Plan.NearTo").to_string(), menu, cx));
        if let Some(near) = &data.near {
            let card = id.to_owned();
            let per = self.number_field(
                format!("{id}/per_metre"),
                Some(near.per_metre),
                move |editor, value, cx| {
                    if let Some(value) = value {
                        editor.edit_card("Edit cost", &card, "per_metre", cx, |node| {
                            if let Some(near) = &mut action_of(node).near {
                                near.per_metre = value;
                            }
                        });
                    }
                },
                window,
                cx,
            );
            panel = panel.child(line(t!("Npcs.Behavior.Plan.PerMetre").to_string(), per, cx));
        }

        panel = panel.child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(t!("Npcs.Behavior.Plan.Effects").to_string()),
        );
        self.effects(panel, id, node, behavior, false, window, cx)
    }

    /// What an action or a step changes, into `panel`. A step of a Task Network
    /// `counts`: it can add to a whole number.
    #[expect(clippy::too_many_arguments)]
    pub(super) fn effects(
        &mut self,
        mut panel: Div,
        id: &str,
        node: &Node,
        behavior: &Behavior,
        counts: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let effects = node.action.iter().flat_map(|action| &action.effects);
        for (index, effect) in effects.enumerate() {
            panel = panel.child(self.effect(id, behavior, index, effect, counts, window, cx));
        }
        let first = behavior.memory.first().map(|value| value.id.clone());
        let add = self.on_card(id, "effects/add", move |node| {
            action_of(node).effects.push(Effect {
                value: first.clone().unwrap_or_default(),
                to: Some(Value::Bool(true)),
                ..Effect::default()
            })
        });
        panel
            .child(self.add(
                format!("{id}/effects/add"),
                t!("Npcs.Behavior.Plan.AddEffect").to_string(),
                add,
            ))
            .into_any_element()
    }

    #[expect(clippy::too_many_arguments)]
    fn effect(
        &mut self,
        id: &str,
        behavior: &Behavior,
        index: usize,
        effect: &Effect,
        counts: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let field = format!("effects/{index}");
        let change = |this: &Self, change: Rc<dyn Fn(&mut Effect)>| -> Choose {
            this.on_card(id, &field, move |node| {
                if let Some(effect) = effect_of(node, index) {
                    change(effect);
                }
            })
        };
        let value = behavior
            .memory
            .iter()
            .find(|value| value.id == effect.value);
        let subjects = behavior
            .memory
            .iter()
            .map(|value| {
                let memory = value.id.clone();
                let pick = Rc::new(move |effect: &mut Effect| {
                    (effect.value, effect.to) = (memory.clone(), None);
                });
                (value.name.clone(), change(self, pick))
            })
            .collect();
        let is_whole = value.is_some_and(|value| value.value_type == ValueType::Integer);
        let does = [Does::Set, Does::Clear, Does::Fill, Does::Add]
            .into_iter()
            .filter(|does| *does != Does::Add || counts && is_whole)
            .map(|does| {
                let pick = Rc::new(move |effect: &mut Effect| {
                    effect.does = does;
                    if does == Does::Add {
                        // Only the planner knows how much it adds.
                        effect.made = Made::Written;
                        effect.keep = Keep::Memory;
                        effect.to = Some(json!(1));
                    }
                });
                (does_title(does), change(self, pick))
            })
            .collect();
        let made = [Made::Written, Made::Expected, Made::Hoped]
            .into_iter()
            .map(|made| {
                let pick = Rc::new(move |effect: &mut Effect| effect.made = made);
                (made_title(made), change(self, pick))
            })
            .collect();
        let remove = self.on_card(id, &field, move |node| {
            let effects = &mut action_of(node).effects;
            if index < effects.len() {
                effects.remove(index);
            }
        });
        let subject = value.map_or_else(
            || t!("Npcs.Behavior.Choose").to_string(),
            |value| value.name.clone(),
        );
        let mut row = v_flex()
            .w_full()
            .gap_1()
            .p_2()
            .rounded(theme.radius)
            .bg(theme.muted.opacity(0.4))
            .child(
                h_flex()
                    .gap_2()
                    .child(self.menu(format!("{id}/{field}/subject"), subject, subjects))
                    .child(self.menu(format!("{id}/{field}/does"), does_title(effect.does), does))
                    .child(self.button(
                        format!("{id}/{field}/remove"),
                        IconName::Trash,
                        t!("Npcs.Behavior.Remove").to_string(),
                        remove,
                    )),
            );
        if let Some(value) = value.filter(|_| matches!(effect.does, Does::Set | Does::Add)) {
            let value_type = value.value_type;
            let now = effect.to.as_ref().map(shown).unwrap_or_default();
            let control = if value_type == ValueType::YesNo {
                let options = [true, false]
                    .map(|yes| {
                        let pick = Rc::new(move |effect: &mut Effect| {
                            effect.to = Some(Value::Bool(yes));
                        });
                        (yes_no_title(yes), change(self, pick))
                    })
                    .into();
                self.menu(format!("{id}/{field}/to"), now, options)
            } else {
                let (card, owned) = (id.to_owned(), field.clone());
                let write: Write = Rc::new(move |editor, text, cx| {
                    let Some(to) = typed(value_type, &text) else {
                        return;
                    };
                    editor.edit_card("Edit effect", &card, &format!("{owned}/to"), cx, |node| {
                        if let Some(effect) = effect_of(node, index) {
                            effect.to = Some(to);
                        }
                    });
                });
                self.text(&format!("{id}/{field}/to"), &now, "", write, window, cx)
            };
            row = row.child(control);
        }
        if effect.does == Does::Add && effect.made == Made::Written {
            return row.into_any_element();
        }
        row = row.child(self.menu(format!("{id}/{field}/as"), made_title(effect.made), made));
        match effect.made {
            Made::Expected => {
                let (card, field) = (id.to_owned(), field.clone());
                let within = self.number_field(
                    format!("{id}/{field}/within"),
                    Some(effect.within.unwrap_or(EXPECTED_WITHIN)),
                    move |editor, value, cx| {
                        editor.edit_card("Edit effect", &card, &field, cx, |node| {
                            if let Some(effect) = effect_of(node, index) {
                                effect.within = value;
                            }
                        });
                    },
                    window,
                    cx,
                );
                row = row.child(line(
                    t!("Npcs.Behavior.Plan.Within").to_string(),
                    within,
                    cx,
                ));
            }
            Made::Written => {
                let (card, owned) = (id.to_owned(), field.clone());
                let kept = self.switch(
                    format!("{id}/{field}/keep"),
                    effect.keep == Keep::Plan,
                    move |editor, on, cx| {
                        editor.edit_card("Edit effect", &card, &owned, cx, |node| {
                            if let Some(effect) = effect_of(node, index) {
                                effect.keep = if on { Keep::Plan } else { Keep::Memory };
                            }
                        });
                    },
                );
                row = row.child(line(
                    t!("Npcs.Behavior.Plan.UntilPlanEnds").to_string(),
                    kept,
                    cx,
                ));
            }
            Made::Hoped => {}
        }
        row.into_any_element()
    }

    /// Set what the plan reads by hand, and see what each goal comes to.
    pub(super) fn try_it(
        &mut self,
        id: &str,
        editor: &Entity<BehaviorEditor>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let theme = cx.theme().clone();
        let (tree, trial) = {
            let editor = editor.read(cx);
            (editor.plan_tree()?, editor.trial.clone())
        };
        let card = tree.cards.iter().position(|card| card.id == id)?;
        let What::Plan(plan) = &tree.cards[card].what else {
            return None;
        };
        let (mut panel, memory) = self.trial(id, &tree, &trial, plan.reads(), window, cx);
        let mut far: Vec<usize> = plan
            .actions
            .iter()
            .filter_map(|action| action.near.map(|(slot, _)| slot))
            .collect();
        far.sort_unstable();
        far.dedup();
        for slot in far {
            let metres = self.number_field(
                format!("{id}/try/metres/{slot}"),
                trial.metres.get(&slot).copied(),
                move |editor, value, cx| {
                    match value {
                        Some(value) => drop(editor.trial.metres.insert(slot, value)),
                        None => drop(editor.trial.metres.remove(&slot)),
                    }
                    cx.notify();
                },
                window,
                cx,
            );
            let label = t!(
                "Npcs.Behavior.Plan.MetresTo",
                what = tree.memory[slot].name.clone()
            )
            .to_string();
            panel = panel.child(line(label, metres, cx));
        }
        for tried in plan.try_it(&memory, &trial.metres) {
            let goal = &plan.goals[tried.goal].name;
            let (said, bad) = match tried.outcome {
                Outcome::DoesNotApply => (t!("Npcs.Behavior.Plan.NotNow").to_string(), false),
                Outcome::Holds => (t!("Npcs.Behavior.Plan.Already").to_string(), false),
                Outcome::Plan { cards, cost } => {
                    let way: Vec<&str> = cards.iter().map(|&c| &*tree.cards[c].name).collect();
                    let cost = t!("Npcs.Behavior.Plan.Costs", cost = cost);
                    (format!("{} ({cost})", way.join(" → ")), false)
                }
                Outcome::NoPlan(found) => {
                    let object = |_| String::new();
                    (why::no_plan(&tree, card, found, &object), true)
                }
            };
            panel = panel.child(
                div()
                    .text_xs()
                    .text_color(if bad { theme.danger } else { theme.foreground })
                    .child(format!("{goal}: {said}")),
            );
        }
        Some(panel.into_any_element())
    }
}

impl PropertiesPanel {
    /// *Try it*, begun with a control for each memory value of `reads`; and the
    /// memory they make.
    fn trial(
        &mut self,
        id: &str,
        tree: &Tree,
        trial: &Trial,
        reads: impl IntoIterator<Item = usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Div, Vec<Held>) {
        let mut memory: Vec<Held> = tree
            .memory
            .iter()
            .map(|slot| slot.default.clone())
            .collect();
        for (name, value) in &trial.values {
            if let Some(slot) = tree.memory.iter().position(|slot| slot.id == *name) {
                memory[slot] = value.clone();
            }
        }
        let mut panel = section(t!("Npcs.Behavior.Plan.TryIt").to_string(), cx);
        for slot in reads {
            let known = &tree.memory[slot];
            let (name, value_type) = (known.id.clone(), known.value_type);
            let now = memory[slot].clone();
            let key = format!("{id}/try/{name}");
            let control = self.trial_control(&key, name, value_type, now, window, cx);
            panel = panel.child(line(known.name.clone(), control, cx));
        }
        (panel, memory)
    }

    /// Set what a Task Network reads by hand, and see its plan and why it takes
    /// no way that comes first.
    pub(super) fn try_network(
        &mut self,
        id: &str,
        editor: &Entity<BehaviorEditor>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let theme = cx.theme().clone();
        let (tree, trial) = {
            let editor = editor.read(cx);
            (editor.plan_tree()?, editor.trial.clone())
        };
        let card = tree.cards.iter().find(|card| card.id == id)?;
        let What::Network { spec, .. } = &card.what else {
            return None;
        };
        let (mut panel, memory) = self.trial(id, &tree, &trial, spec.reads(), window, cx);
        let (found, tried) = spec.trace(&memory, Default::default());
        let (said, bad) = match found {
            Ok(way) if way.steps.is_empty() => {
                (t!("Npcs.Behavior.Network.NothingToDo").to_string(), false)
            }
            Ok(way) => {
                let steps = way.steps.iter();
                let steps = steps.map(|&n| spec.steps[usize::from(n)].name.as_str());
                (steps.collect::<Vec<_>>().join(" → "), false)
            }
            Err(found) => (why::no_way(found), true),
        };
        panel = panel.child(
            div()
                .text_xs()
                .text_color(if bad { theme.danger } else { theme.foreground })
                .child(said),
        );
        let ways = why::ways(&tree, spec, &tried, &|_| String::new());
        let passed = ways.into_iter().filter_map(|way| {
            let why = way.stopped?;
            Some(format!("{}, {}: {why}", way.task, way.method))
        });
        let passed: Vec<String> = passed.collect();
        if !passed.is_empty() {
            let title = t!("Npcs.Behavior.Network.PassedOver").to_string();
            panel = panel.child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(title),
            );
        }
        let more = passed.len().saturating_sub(LISTED);
        for line in passed.into_iter().take(LISTED) {
            panel = panel.child(div().pl_2().text_xs().child(line));
        }
        if more > 0 {
            let text = t!("Npcs.Behavior.Network.More", count = more).to_string();
            panel = panel.child(div().pl_2().text_xs().child(text));
        }
        Some(panel.into_any_element())
    }

    /// A control for a value set by hand, to try or to test with.
    pub(super) fn trial_control(
        &mut self,
        key: &str,
        name: String,
        value_type: ValueType,
        now: Held,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let key = key.to_owned();
        match value_type {
            ValueType::YesNo => {
                let options = [Held::YesNo(true), Held::YesNo(false), Held::None]
                    .map(|held| {
                        let title = why::value(&held, &|_| String::new());
                        let name = name.clone();
                        let choose: Choose = Rc::new(move |editor, cx| {
                            editor.trial.values.insert(name.clone(), held.clone());
                            cx.notify();
                        });
                        (title, choose)
                    })
                    .into();
                let title = why::value(&now, &|_| String::new());
                self.menu(key, title, options)
            }
            ValueType::Number | ValueType::Integer | ValueType::Text => {
                let write: Write = Rc::new(move |editor, text, cx| {
                    let held = typed(value_type, &text)
                        .map_or(Held::None, |json| Held::read(value_type, &json));
                    editor.trial.values.insert(name.clone(), held);
                    cx.notify();
                });
                let text = match &now {
                    Held::Text(text) => text.clone(),
                    other => other.number().map(edit::number).unwrap_or_default(),
                };
                self.text(&key, &text, "", write, window, cx)
            }
            ValueType::Object | ValueType::Position => self
                .switch(key, now.is_set(), move |editor, on, cx| {
                    let held = match (on, value_type) {
                        (false, _) => Held::None,
                        (true, ValueType::Position) => Held::Position([0.0; 3]),
                        (true, _) => Held::Object(1),
                    };
                    editor.trial.values.insert(name.clone(), held);
                    cx.notify();
                })
                .into_any_element(),
        }
    }
}
