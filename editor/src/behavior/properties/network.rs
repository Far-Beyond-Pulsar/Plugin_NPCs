//! The properties of the cards of a Task Network: the parameters of a Task, and
//! which Task a Do card stands for.

use super::task::Holder;
use super::*;

/// What a card is to a Task Network.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Part {
    /// Nothing: a card of the tree, the network's own among them.
    Tree,
    /// A Task, or a Do card that stands for one.
    Task,
    Method,
    /// A task card under a method.
    Step,
}

impl Part {
    pub(super) fn of(behavior: &Behavior, id: &str) -> Self {
        match behavior.nodes[id].kind.as_str() {
            kinds::COMPOUND | kinds::USE => Self::Task,
            kinds::METHOD => Self::Method,
            _ if edit::is_step(behavior, id) => Self::Step,
            _ => Self::Tree,
        }
    }

    /// Whether it starts and ends, rather than only hold others.
    pub(super) fn runs(self) -> bool {
        matches!(self, Self::Tree | Self::Step)
    }

    pub(super) fn has_conditions(self) -> bool {
        self != Self::Task
    }

    pub(super) fn is_planned(self) -> bool {
        self != Self::Tree
    }
}

impl PropertiesPanel {
    /// The parameters of a Task.
    pub(super) fn task_params(
        &mut self,
        id: &str,
        node: &Node,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        self.list(
            Holder::Task(id.to_owned()),
            t!("Npcs.Behavior.Parameters").to_string(),
            t!("Npcs.Behavior.AddParameter").to_string(),
            "p",
            &node.task_params,
            window,
            cx,
        )
    }

    /// Which Task a Do card stands for, and what it gives its parameters.
    pub(super) fn stands_for(
        &mut self,
        id: &str,
        node: &Node,
        behavior: &Behavior,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let library = library::current();
        let own = self.own(cx);
        let mine = edit::tasks(behavior);
        let mine = mine.map(|(id, task)| (id.clone(), edit::title(behavior, task)));
        let theirs = library.other_network_tasks(&own).map(|(of, task)| {
            let file = npcs_behavior::library::split(&of).map_or(of.as_str(), |(file, _)| file);
            let file = npcs_behavior::library::stem(file);
            let name = format!("{file}: {}", edit::title(behavior, task));
            (of, name)
        });
        let tasks: Vec<(String, String)> = mine.chain(theirs).collect();
        let of = node.of.as_deref().unwrap_or_default();
        let named = tasks.iter().find(|(known, _)| known == of);
        let label = named.map_or_else(
            || t!("Npcs.Behavior.Choose").to_string(),
            |(_, name)| name.clone(),
        );
        let mut panel = section(t!("Npcs.Behavior.Settings").to_string(), cx);
        let control = if tasks.is_empty() {
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(t!("Npcs.Behavior.Network.NoTask").to_string())
                .into_any_element()
        } else {
            let options = tasks.into_iter().map(|(of, name)| {
                let choose = self.on_card(id, "of", move |node| {
                    if node.of.as_ref() != Some(&of) {
                        // Another Task has other parameters.
                        node.params.clear();
                        node.of = Some(of.clone());
                    }
                });
                (name, choose)
            });
            let options = options.collect();
            self.menu(format!("{id}/of"), label, options)
        };
        let title = t!("Npcs.Behavior.Network.StandsFor").to_string();
        panel = panel.child(line(title, control, cx));
        if let Some(task) = library.network_task(behavior, of) {
            let rows = self.params(
                id,
                "params",
                behavior,
                &task.task_params,
                &node.params,
                |node| Some(&mut node.params),
                window,
                cx,
            );
            for (label, control) in rows {
                panel = panel.child(line(label, control, cx));
            }
        }
        panel
    }
}
