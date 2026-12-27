//! Following a way that something else steers along.

use glam::DVec3;
use npcs_nav::follow::Way;

fn at(x: f64, z: f64) -> DVec3 {
    DVec3::new(x, 0.0, z)
}

#[test]
fn a_way_needs_a_point() {
    assert!(Way::new(Vec::new()).is_none());
}

#[test]
fn points_that_are_near_are_passed_and_the_last_stays() {
    let mut way = Way::new(vec![at(0.0, 0.0), at(10.0, 0.0), at(10.0, 10.0)]).unwrap();
    let aim = way.advance(at(0.0, 0.0), 2.0, DVec3::Y);
    assert_eq!((aim.next, aim.then), (at(10.0, 0.0), at(10.0, 10.0)));
    assert_eq!(aim.left, 20.0);
    let aim = way.advance(at(9.0, 0.0), 2.0, DVec3::Y);
    assert_eq!((aim.next, aim.then), (at(10.0, 10.0), at(10.0, 10.0)));
    let aim = way.advance(at(10.0, 10.0), 2.0, DVec3::Y);
    assert_eq!((aim.next, aim.left), (at(10.0, 10.0), 0.0));
}

#[test]
fn a_point_driven_past_is_not_turned_back_for() {
    let mut way = Way::new(vec![at(0.0, 0.0), at(10.0, 0.0), at(30.0, 0.0)]).unwrap();
    way.advance(at(0.0, 0.0), 1.0, DVec3::Y);
    let aim = way.advance(at(11.5, 1.5), 1.0, DVec3::Y);
    assert_eq!(aim.next, at(30.0, 0.0));
}

#[test]
fn height_is_not_counted() {
    let mut way = Way::new(vec![at(0.0, 0.0), at(8.0, 0.0)]).unwrap();
    let aim = way.advance(DVec3::new(0.0, 1.0, 0.0), 0.5, DVec3::Y);
    assert_eq!(aim.left, 8.0);
    assert_eq!(way.aside(DVec3::new(4.0, 5.0, 3.0), DVec3::Y), 3.0);
}
