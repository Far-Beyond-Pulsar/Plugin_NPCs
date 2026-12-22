//! Keeping out of each other's way.
//!
//! Optimal reciprocal collision avoidance (van den Berg et al., 2011): for
//! each neighbour, the half of the velocities that keeps clear of it for a
//! while if it does its half too; then the allowed velocity nearest the
//! wanted one. Two that meet share the detour, and neither knows the other's
//! plan.

use glam::DVec2;

/// Someone to keep clear of, or the one keeping clear.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Mover {
    pub position: DVec2,
    pub velocity: DVec2,
    pub radius: f64,
    /// How much of a detour it makes itself: one half for its equals, none
    /// for what does not look out (a player, a cart).
    pub gives_way: bool,
}

/// Everything left of `point` along `direction` is allowed.
#[derive(Clone, Copy)]
struct Limit {
    point: DVec2,
    direction: DVec2,
}

impl Limit {
    fn broken_by(&self, velocity: DVec2) -> f64 {
        self.direction.perp_dot(self.point - velocity)
    }
}

/// Seconds ahead that count.
const AHEAD: f64 = 1.5;

/// The velocity nearest `wanted`, no faster than `speed`, that keeps `me`
/// clear of `others`. `frame` is how long it will be held, seconds.
pub fn avoid(me: &Mover, wanted: DVec2, speed: f64, others: &[Mover], frame: f64) -> DVec2 {
    let limits: Vec<Limit> = others
        .iter()
        .map(|other| limit(me, other, frame.max(1e-3)))
        .collect();
    let mut velocity = wanted.clamp_length_max(speed);
    for (index, limit) in limits.iter().enumerate() {
        if limit.broken_by(velocity) > 0.0 {
            match on_limit(&limits[..index], *limit, speed, wanted, false) {
                Some(better) => velocity = better,
                // Too crowded to keep clear of all: break each a little.
                None => return least_bad(&limits, index, speed, velocity),
            }
        }
    }
    velocity
}

/// How long, seconds, someone has got nowhere although it wants to: what
/// [`patient`] goes by. Call it once a frame.
pub fn patience(slow: f64, velocity: DVec2, wanted: DVec2, frame: f64) -> f64 {
    let speed = wanted.length();
    let progress = velocity.dot(wanted.normalize_or_zero());
    if speed > 0.0 && progress < speed * 0.25 {
        (slow + frame).min(4.0)
    } else {
        (slow - frame * 2.0).max(0.0)
    }
}

/// [`avoid`] among `others`, whoever they are and however far. Keeps to the right,
/// and whoever is stuck squeezes through: two crowds that meet in a doorway
/// would otherwise hold each other there for good.
pub fn patient(
    me: &Mover,
    wanted: DVec2,
    speed: f64,
    slow: f64,
    others: impl IntoIterator<Item = Mover>,
    frame: f64,
) -> DVec2 {
    let squeeze = 1.0 - 0.5 * (slow / 2.0).min(1.0);
    let mut near: Vec<(f64, Mover)> = others
        .into_iter()
        .map(|other| {
            (
                other.position.distance_squared(me.position),
                Mover {
                    radius: other.radius * squeeze,
                    ..other
                },
            )
        })
        .filter(|(distance, other)| {
            *distance < (me.radius + other.radius + speed * AHEAD * 2.0).powi(2)
        })
        .collect();
    near.sort_by(|a, b| a.0.total_cmp(&b.0));
    near.truncate(10);
    let others: Vec<Mover> = near.into_iter().map(|(_, other)| other).collect();
    // Someone comes the other way, close ahead: a little to the right.
    let coming = others.iter().any(|other| {
        let to = other.position - me.position;
        to.dot(wanted) > 0.0 && other.velocity.dot(wanted) < -0.1 && to.length() < speed * 2.0
    });
    let right = DVec2::new(-wanted.y, wanted.x);
    let wanted = if coming {
        (wanted + right * 0.25).clamp_length_max(speed)
    } else {
        wanted
    };
    avoid(
        &Mover {
            radius: me.radius * squeeze,
            ..*me
        },
        wanted,
        speed,
        &others,
        frame,
    )
}

fn limit(me: &Mover, other: &Mover, frame: f64) -> Limit {
    let between = other.position - me.position;
    let closing = me.velocity - other.velocity;
    let reach = me.radius + other.radius;
    let apart = between.length_squared();
    let (direction, change);
    if apart > reach * reach {
        let w = closing - between / AHEAD;
        let along = w.dot(between);
        if along < 0.0 && along * along > reach * reach * w.length_squared() {
            // Past the round end of what is forbidden.
            let length = w.length();
            let out = w / length.max(1e-9);
            direction = DVec2::new(out.y, -out.x);
            change = out * (reach / AHEAD - length);
        } else {
            // Past one of its sides.
            let leg = (apart - reach * reach).sqrt();
            let side = if between.perp_dot(w) > 0.0 {
                DVec2::new(
                    between.x * leg - between.y * reach,
                    between.x * reach + between.y * leg,
                )
            } else {
                -DVec2::new(
                    between.x * leg + between.y * reach,
                    -between.x * reach + between.y * leg,
                )
            };
            direction = side / apart;
            change = direction * closing.dot(direction) - closing;
        }
    } else {
        // Already touching: apart within this frame.
        let w = closing - between / frame;
        let length = w.length();
        // Exactly on top of each other: any way will do, not both the same.
        let out = if length > 1e-9 { w / length } else { DVec2::X };
        direction = DVec2::new(out.y, -out.x);
        change = out * (reach / frame - length);
    }
    let share = if other.gives_way { 0.5 } else { 1.0 };
    Limit {
        point: me.velocity + change * share,
        direction,
    }
}

/// The best velocity on the line of `limit` that keeps `before`; the one
/// furthest along `wanted` when `furthest`.
fn on_limit(
    before: &[Limit],
    limit: Limit,
    speed: f64,
    wanted: DVec2,
    furthest: bool,
) -> Option<DVec2> {
    let along = limit.point.dot(limit.direction);
    let room = along * along + speed * speed - limit.point.length_squared();
    if room < 0.0 {
        return None;
    }
    let (mut low, mut high) = (-along - room.sqrt(), -along + room.sqrt());
    for other in before {
        let turn = limit.direction.perp_dot(other.direction);
        let gap = other.direction.perp_dot(limit.point - other.point);
        if turn.abs() < 1e-9 {
            if gap < 0.0 {
                return None;
            }
            continue;
        }
        let at = gap / turn;
        if turn >= 0.0 {
            high = high.min(at)
        } else {
            low = low.max(at)
        }
        if low > high {
            return None;
        }
    }
    let at = if furthest {
        if wanted.dot(limit.direction) > 0.0 {
            high
        } else {
            low
        }
    } else {
        limit.direction.dot(wanted - limit.point).clamp(low, high)
    };
    Some(limit.point + limit.direction * at)
}

/// The velocity that breaks the worst-broken limit the least, from the
/// `first` that could not be kept.
fn least_bad(limits: &[Limit], first: usize, speed: f64, start: DVec2) -> DVec2 {
    let mut velocity = start;
    let mut worst = 0.0;
    for (index, limit) in limits.iter().enumerate().skip(first) {
        if limit.broken_by(velocity) <= worst {
            continue;
        }
        let between: Vec<Limit> = limits[..index]
            .iter()
            .filter_map(|other| {
                let turn = limit.direction.perp_dot(other.direction);
                let point = if turn.abs() < 1e-9 {
                    if limit.direction.dot(other.direction) > 0.0 {
                        return None;
                    }
                    (limit.point + other.point) * 0.5
                } else {
                    limit.point
                        + limit.direction
                            * (other.direction.perp_dot(limit.point - other.point) / turn)
                };
                let direction = (other.direction - limit.direction).normalize_or_zero();
                Some(Limit { point, direction })
            })
            .collect();
        let inward = DVec2::new(-limit.direction.y, limit.direction.x);
        let mut best = inward * speed;
        let mut possible = true;
        for (at, other) in between.iter().enumerate() {
            if other.broken_by(best) > 0.0 {
                match on_limit(&between[..at], *other, speed, inward, true) {
                    Some(better) => best = better,
                    None => {
                        possible = false;
                        break;
                    }
                }
            }
        }
        if possible {
            velocity = best;
        }
        worst = limit.broken_by(velocity);
    }
    velocity
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mover(x: f64, y: f64, vx: f64) -> Mover {
        Mover {
            position: DVec2::new(x, y),
            velocity: DVec2::new(vx, 0.0),
            radius: 0.4,
            gives_way: true,
        }
    }

    #[test]
    fn alone_it_does_as_it_wants() {
        assert_eq!(
            avoid(&mover(0.0, 0.0, 0.0), DVec2::X, 2.0, &[], 0.1),
            DVec2::X
        );
        assert_eq!(
            avoid(
                &mover(0.0, 0.0, 0.0),
                DVec2::X * 9.0,
                2.0,
                &[mover(-5.0, 0.0, -1.0)],
                0.1
            ),
            DVec2::X * 2.0
        );
    }

    #[test]
    fn two_that_meet_pass_without_touching() {
        let mut both = [mover(-4.0, 0.0, 0.0), mover(4.0, 0.02, 0.0)];
        let mut least = f64::MAX;
        for _ in 0..240 {
            let wanted = [DVec2::X * 1.4, -DVec2::X * 1.4];
            let next = [
                avoid(&both[0], wanted[0], 1.4, &both[1..], 0.05),
                avoid(&both[1], wanted[1], 1.4, &both[..1], 0.05),
            ];
            for (one, velocity) in both.iter_mut().zip(next) {
                one.velocity = velocity;
                one.position += velocity * 0.05;
            }
            least = least.min(both[0].position.distance(both[1].position));
        }
        assert!(
            both[0].position.x > 4.0 && both[1].position.x < -4.0,
            "{both:?}"
        );
        assert!(least > 0.78, "{least}");
    }
}
