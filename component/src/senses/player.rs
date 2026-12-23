//! The player is noticed without anyone having set it up.

use pulsar_scene_model::attachments;
use pulsar_scene_model::piloted::Piloted;
use pulsar_scenedb::{ChangeCursor, ChangeRead, Entity, World};
use pulsar_world_registry::{attach_value, component_id_for_class};

use super::NoticeableComponent;

/// What an object the player plays has: the input that is for it.
const PLAYED: &str = "PlayerInputComponent";
/// The side of a player nobody gave one.
pub const PLAYER_TEAM: &str = "Player";

/// Which of the level's objects the player plays, as they come.
#[derive(Default)]
pub(super) struct Players {
    cursor: Option<ChangeCursor>,
    /// All that are there.
    pub objects: Vec<Entity>,
}

impl Players {
    /// Those who came since this was last asked and cannot be noticed yet.
    pub fn new_ones(&mut self, world: &World) -> Vec<Entity> {
        let Some(class) = component_id_for_class(PLAYED) else {
            return Vec::new();
        };
        let mut changes = Vec::new();
        let known = self.cursor.as_mut().is_some_and(|cursor| {
            world.read_changes(cursor, &mut changes) != ChangeRead::Overflowed
        });
        let played: Vec<Entity> = if known {
            changes.iter().map(|change| change.entity).collect()
        } else {
            self.cursor = Some(world.open_change_cursor_id(class));
            let all = world.query::<&attachments::ComponentMeta>();
            all.filter(|(_, meta)| meta.class_name == PLAYED)
                .map(|(instance, _)| instance)
                .collect()
        };
        let objects = played
            .into_iter()
            .filter_map(|instance| attachments::owner_of(world, instance));
        // Those on other machines play what the server gave them.
        let far = world.query::<&Piloted>().map(|(object, _)| object);
        let far = far.filter(|object| !self.objects.contains(object));
        let mut objects: Vec<Entity> = objects.chain(far).collect();
        objects.sort_unstable_by_key(|object| object.bits());
        objects.dedup();
        self.objects.retain(|&object| world.is_alive(object));
        for &object in &objects {
            if !self.objects.contains(&object) {
                self.objects.push(object);
            }
        }
        objects.retain(|&object| {
            let instances = attachments::instances(world, object).into_iter();
            let mut known = instances.map(|i| world.get::<NoticeableComponent>(i));
            !known.any(|noticeable| noticeable.is_some())
        });
        objects
    }
}

/// Make `object` one that is noticed: a character's origin is the middle of
/// its body.
pub(super) fn make_noticeable(world: &mut World, object: Entity) {
    let player = NoticeableComponent {
        team: PLAYER_TEAM.into(),
        eye_height: 0.7,
        body_height: 0.0,
        ..NoticeableComponent::default()
    };
    if let Err(error) = attach_value(world, object, player) {
        tracing::warn!("NPCs will not notice the player: {error}");
    }
}
