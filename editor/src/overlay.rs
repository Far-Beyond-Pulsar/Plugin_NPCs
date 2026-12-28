//! The navmesh and the path being tried, drawn on the level while the
//! Navigation mode is open; and how far a selected NPC senses and where a
//! selected route leads, drawn always.

use engine_backend::scene::Selected;
use engine_backend::subsystems::render::EditorLines;
use glam::DVec3;
use helio::WorldVertex;
use npcs_component::components::NavLinkComponent;
use npcs_component::navigation::{self, ForBody, Navigation};
use npcs_component::planets::Planets;
use npcs_component::probe::Tool;
use npcs_component::show::{self, Line, line, ring};
use npcs_component::types::NavTypes;
use npcs_nav::tile::{NO_POLYGON, PLAIN_GROUND, SWUM};
use pulsar_scenedb::World;

use crate::types::DEEP_WATER;

/// Lines, and vertices of triangles, drawn at most; what is nearest is drawn
/// first.
const LINES: usize = 20_000;
const TRIANGLES: usize = 48_000;
/// The surface floats this far above the ground, to be seen on it.
const LIFT: f64 = 0.04;

const PLAIN: [f32; 3] = [0.23, 0.51, 0.96];
const BOX: [f32; 4] = [0.23, 0.51, 0.96, 0.5];
const LINK: [f32; 4] = [0.29, 0.87, 0.5, 1.0];
const ROUTE: [f32; 4] = [1.0, 0.85, 0.2, 1.0];
const NO_WAY: [f32; 4] = [0.95, 0.3, 0.3, 1.0];

#[derive(Default)]
pub struct NavigationOverlay {
    /// What was drawn: the mesh's revision, the probe's, the level's and
    /// where it was seen from.
    drawn: Option<(u64, u64, u64, [i64; 3])>,
    triangles: Option<Vec<WorldVertex>>,
}

impl EditorLines for NavigationOverlay {
    fn poll(&mut self, world: &World) -> Option<Vec<WorldVertex>> {
        let navigation = navigation::of(world);
        // What is on the level after this poll, for `Navigation::needs_steps`.
        if let Some(navigation) = &navigation {
            let mut now = navigation.write();
            now.probe.drawn = now.probe.on.then(|| now.shown());
        }
        let navigation = navigation.as_ref().map(|navigation| navigation.read());
        let Some(now) = navigation.filter(|navigation| navigation.probe.on) else {
            self.triangles = self.drawn.take().map(|_| Vec::new());
            return self.triangles.clone();
        };
        let (revision, _) = now.shown();
        let eye = (now.probe.eye / 16.0).round().as_i64vec3().to_array();
        let state = (revision, now.probe.changes, now.level(), eye);
        if self.drawn == Some(state) {
            return None;
        }
        let mut lines = Vec::new();
        draw_probe(&now, &mut lines);
        draw_links(world, &now.planets, &mut lines);
        for place in now.places() {
            draw_box(&mut lines, place.low, place.high, BOX);
        }
        // The surface is the dear part, and the pointer does not change it.
        let same_ground = self
            .drawn
            .is_some_and(|(mesh, _, level, from)| (mesh, level, from) == (revision, state.2, eye));
        let mut triangles = Vec::new();
        draw_ground(&now, &mut lines, (!same_ground).then_some(&mut triangles));
        if !same_ground {
            self.triangles = Some(triangles);
        }
        self.drawn = Some(state);
        Some(vertices(&lines))
    }

    fn poll_triangles(&mut self, _world: &World) -> Option<Vec<WorldVertex>> {
        self.triangles.take()
    }
}

/// What the selected objects are set to sense, and their patrols.
#[derive(Default)]
pub struct SelectedOverlay {
    drawn: Vec<Line>,
}

impl EditorLines for SelectedOverlay {
    fn poll(&mut self, world: &World) -> Option<Vec<WorldVertex>> {
        let mut lines = Vec::new();
        for (object, _) in world.query::<&Selected>() {
            show::settings(world, object, &mut lines);
            show::route(world, object, &mut lines);
        }
        if lines == self.drawn {
            return None;
        }
        self.drawn = lines;
        Some(vertices(&self.drawn))
    }
}

fn vertices(lines: &[Line]) -> Vec<WorldVertex> {
    let ends = lines
        .iter()
        .flat_map(|line| [(line.from, line.color), (line.to, line.color)]);
    ends.map(|(at, color)| WorldVertex::new(at, color))
        .collect()
}

fn draw_ground(
    now: &Navigation,
    lines: &mut Vec<Line>,
    mut triangles: Option<&mut Vec<WorldVertex>>,
) {
    let bodies = now.all_of(&now.probe.body);
    let tiles = bodies.flat_map(|body| {
        let ForBody { mesh, .. } = body;
        mesh.tiles().map(move |(key, tile)| {
            let origin = tile.origin(mesh.grid(), key) + DVec3::Y * LIFT;
            let away = body.on_map(origin).distance_squared(now.probe.eye);
            (away, body, origin, tile)
        })
    });
    let mut tiles: Vec<_> = tiles.collect();
    tiles.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (_, body, origin, tile) in tiles {
        let grid = body.mesh.grid();
        if let Some(triangles) = triangles
            .as_deref_mut()
            .filter(|t| t.len() + tile.triangles.len() * 3 <= TRIANGLES)
        {
            for polygon in &tile.polygons {
                let [r, g, b] = color_of(&now.types, polygon.ground);
                let corner = |&index: &u32| {
                    let at = glam::Vec3::from_array(tile.surface[index as usize]).as_dvec3();
                    WorldVertex::new(body.on_map(origin + at), [r, g, b, 0.28])
                };
                triangles.extend(tile.triangles_of(polygon).iter().flatten().map(corner));
            }
        }
        if lines.len() >= LINES {
            if triangles.is_none() {
                break;
            }
            continue;
        }
        // Only where the ground ends or changes kind: every polygon's edges
        // would say nothing to whoever is not building the navmesh.
        for polygon in &tile.polygons {
            let [r, g, b] = color_of(&now.types, polygon.ground);
            let corners = tile.corners_of(polygon);
            for (at, &beyond) in tile.neighbours_of(polygon).iter().enumerate() {
                let side = |vertex: u16| tile.vertices[usize::from(vertex)];
                let (a, b_) = (corners[at], corners[(at + 1) % corners.len()]);
                let border = [0, 2].into_iter().any(|axis| {
                    let edge = side(a)[axis];
                    edge == side(b_)[axis]
                        && (edge == 0 || edge as usize == npcs_nav::body::TILE_CELLS as usize)
                });
                let ends = if beyond == NO_POLYGON {
                    !border
                } else {
                    tile.polygons[usize::from(beyond)].ground < polygon.ground
                };
                if ends {
                    line(
                        lines,
                        body.on_map(origin + tile.local(grid, a).as_dvec3()),
                        body.on_map(origin + tile.local(grid, b_).as_dvec3()),
                        [r, g, b, 0.9],
                    );
                }
            }
        }
    }
}

fn draw_probe(now: &Navigation, lines: &mut Vec<Line>) {
    let probe = &now.probe;
    let no_way = matches!(&probe.route, Some(Err(_)));
    for end in [probe.from, probe.to].into_iter().flatten() {
        let color = if no_way { NO_WAY } else { ROUTE };
        let (radius, height) = now.body(&probe.body).map_or((0.4, 1.8), |b| {
            (f64::from(b.body.radius), f64::from(b.body.height))
        });
        let up = now.planets.up(end);
        ring(lines, end + up * LIFT, up, radius, color);
        ring(lines, end + up * height, up, radius, color);
        line(lines, end, end + up * height, color);
    }
    let over = |at: DVec3| at + now.planets.up(at) * 0.12;
    match &probe.route {
        Some(Ok(route)) => {
            for pair in route.points.windows(2) {
                let (from, to) = (over(pair[0].point), over(pair[1].point));
                if pair[0].crossing.is_some() {
                    arc(lines, from, to, now.planets.up(from), LINK)
                } else {
                    line(lines, from, to, ROUTE)
                }
            }
            if let (true, Some(last), Some(to)) = (route.partial, route.points.last(), probe.to) {
                line(lines, over(last.point), to, NO_WAY);
            }
        }
        Some(Err(_)) => {
            if let (Some(from), Some(to)) = (probe.from, probe.to) {
                line(lines, from, to, NO_WAY);
            }
        }
        None => {}
    }
    if let Some([a, b]) = probe.drag {
        match probe.tool {
            Tool::AddLink => arc(lines, a, b, now.planets.up(a), LINK),
            Tool::Adjust => {
                line(lines, a, b, ROUTE);
                ring(lines, b, now.planets.up(b), 0.3, ROUTE);
            }
            Tool::BlockArea => draw_box(lines, a.min(b), a.max(b) + DVec3::Y * 2.0, NO_WAY),
            _ => draw_box(lines, a.min(b), a.max(b) + DVec3::Y * 0.5, ROUTE),
        }
    }
}

fn draw_links(world: &World, planets: &Planets, lines: &mut Vec<Line>) {
    use engine_backend::scene::{attachments, hierarchy_transform::world_matrix_of};
    for (_, owner, link) in attachments::enabled_components::<NavLinkComponent>(world) {
        let Some(matrix) = world_matrix_of(world, owner) else {
            continue;
        };
        let at = |point: [f32; 3]| matrix.transform_point3(DVec3::from_array(point.map(f64::from)));
        let (from, to) = (at(link.from), at(link.to));
        let ups = [from, to].map(|end| planets.up(end));
        arc(lines, from, to, ups[0], LINK);
        ring(lines, from, ups[0], 0.25, LINK);
        ring(lines, to, ups[1], 0.25, LINK);
        // The end it leads to, and the start when it goes back as well.
        arrow(lines, from, to, ups[1]);
        if link.both_ways {
            arrow(lines, to, from, ups[0]);
        }
    }
}

fn arrow(lines: &mut Vec<Line>, from: DVec3, to: DVec3, up: DVec3) {
    let along = (from - to).reject_from_normalized(up);
    let along = along.normalize_or_zero() * 0.5;
    let across = along.cross(up) * 0.5;
    let tip = to + up * LIFT;
    line(lines, tip, tip + along + across, LINK);
    line(lines, tip, tip + along - across, LINK);
}

fn arc(lines: &mut Vec<Line>, from: DVec3, to: DVec3, up: DVec3, color: [f32; 4]) {
    let rise = 0.4 + from.distance(to) * 0.15;
    let at = |i: u32| {
        let along = f64::from(i) / 16.0;
        from.lerp(to, along) + up * (rise * 4.0 * along * (1.0 - along))
    };
    (0..16).for_each(|i| line(lines, at(i), at(i + 1), color));
}

fn draw_box(lines: &mut Vec<Line>, low: DVec3, high: DVec3, color: [f32; 4]) {
    let corner = |i: usize| {
        DVec3::new(
            [low.x, high.x][i & 1],
            [low.y, high.y][i >> 1 & 1],
            [low.z, high.z][i >> 2 & 1],
        )
    };
    for from in 0..8 {
        for axis in [1, 2, 4] {
            if from & axis == 0 {
                line(lines, corner(from), corner(from | axis), color);
            }
        }
    }
}

/// How `ground` is drawn: as the project's navigation types say.
fn color_of(types: &NavTypes, ground: u8) -> [f32; 3] {
    if ground == PLAIN_GROUND {
        return PLAIN;
    }
    let kind = types.grounds.get(usize::from(ground) - 1);
    let color = match ground {
        SWUM => Some(DEEP_WATER),
        _ => kind.map(|kind| kind.color.as_str()),
    };
    let hex = color.map(|color| color.trim_start_matches('#'));
    hex.and_then(|hex| u32::from_str_radix(hex, 16).ok())
        .map_or(PLAIN, |rgb| {
            [rgb >> 16, rgb >> 8, rgb].map(|part| (part & 255) as f32 / 255.0)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ground_has_the_projects_colour() {
        let types = NavTypes::parse(r##"{ "grounds": [{ "name": "Mud", "color": "#ff8000" }, { "name": "Odd", "color": "red" }] }"##).unwrap();
        assert_eq!(color_of(&types, 1), [1.0, 128.0 / 255.0, 0.0]);
        let water = color_of(&types, SWUM);
        assert!(water[1] > 2.0 * water[0], "{water:?}");
        assert_eq!(
            [
                color_of(&types, 0),
                color_of(&types, 2),
                color_of(&types, 9)
            ],
            [PLAIN; 3]
        );
    }

    #[test]
    fn a_box_has_twelve_edges() {
        let mut lines = Vec::new();
        draw_box(&mut lines, DVec3::ZERO, DVec3::ONE, BOX);
        assert_eq!(lines.len(), 12);
    }
}
