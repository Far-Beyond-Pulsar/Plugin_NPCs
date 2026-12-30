//! Swimming in a liquid that flows.
//!
//! A swimmer is carried along and swims against that as well as it can, so it
//! keeps to its way: slower up a river and faster down it. A current that is
//! faster than it swims takes it along.

use glam::DVec3;

/// How fast one that swims at `speed` gets along `way`, of length 1, in a
/// current of `flow`, all metres a second: it may be nothing at all.
pub fn pace(way: DVec3, speed: f64, flow: DVec3) -> f64 {
    let along = flow.dot(way);
    let across = (flow - way * along).length_squared();
    (along + (speed * speed - across).max(0.0).sqrt()).max(0.0)
}

/// The velocity it has when it would have `wanted`.
pub fn carried(wanted: DVec3, speed: f64, flow: DVec3) -> DVec3 {
    flow + (wanted - flow).clamp_length_max(speed)
}

#[cfg(test)]
mod tests {
    use super::*;

    const WAY: DVec3 = DVec3::X;

    #[test]
    fn a_current_helps_down_it_and_holds_up_it() {
        for (flow, wanted) in [
            (DVec3::ZERO, 2.0),
            (DVec3::X, 3.0),
            (DVec3::NEG_X, 1.0),
            (DVec3::NEG_X * 3.0, 0.0),
            // Across it part of the speed goes into keeping to the way.
            (DVec3::Z * 1.2, 1.6),
        ] {
            assert!((pace(WAY, 2.0, flow) - wanted).abs() < 1e-9, "{flow}");
        }
    }

    #[test]
    fn it_keeps_to_its_way_unless_the_current_is_stronger() {
        for flow in [DVec3::X, DVec3::NEG_X, DVec3::new(0.5, 1.0, -1.0)] {
            let wanted = WAY * pace(WAY, 2.0, flow);
            assert!(carried(wanted, 2.0, flow).distance(wanted) < 1e-9, "{flow}");
            assert_eq!(carried(DVec3::ZERO, 2.0, flow), DVec3::ZERO);
        }
        let strong = DVec3::Z * 5.0;
        assert!(carried(DVec3::ZERO, 2.0, strong).distance(DVec3::Z * 3.0) < 1e-9);
    }
}
