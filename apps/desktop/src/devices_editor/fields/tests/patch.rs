// SPDX-License-Identifier: AGPL-3.0-only
//! Consort's patch bay and step lanes on a track. A drag there writes its control the whole time
//! (ConsortInstrumentCard.cs:189-199, 620-632, 688-697).

use super::*;
use crate::devices_editor::consort;

const JACK: f64 = 63.;
const CABLE: &str = "Filt out → Ext in depth, +50%";

fn patched() -> Rig {
    let mut rig = Rig::new(consort::KIND, 900.);
    for (id, value) in [
        ("c1src", 9. / JACK),
        ("c1dst", 19. / JACK),
        ("c1amt", 0.75),
        ("atten1", 0.75),
        ("atten2", 0.75),
    ] {
        rig.set(id, value);
    }
    rig
}

/// Up twenty points, down to thirty below the start, and let go there.
fn sweep(at: Pos2) -> [(f64, Vec<Event>); 4] {
    let down = at + egui::vec2(0., 30.);
    [
        (1., button(at, true)),
        (1.25, vec![Event::PointerMoved(at - egui::vec2(0., 20.))]),
        (1.5, vec![Event::PointerMoved(down)]),
        (1.75, button(down, false)),
    ]
}

#[test]
fn a_dragged_amount_writes_its_lane_as_it_moves() {
    for (view, label, id) in [
        ("Matrix", CABLE, "c1amt"),
        ("Matrix", "Atten 1 depth, +50%", "atten1"),
        ("Matrix", "Atten 2 depth, +50%", "atten2"),
        ("Cables", CABLE, "c1amt"),
    ] {
        let mut rig = patched();
        rig.click(view);
        let before = rig.session().document().manifest().clone();
        let at = rig.at(label);
        rig.record(sweep(at));
        let values = rig.lane(id);
        let name = format!("{view} {id}: {values:?}");
        assert_eq!(values.first(), Some(&0.75), "{name}");
        assert!(values.contains(&0.85), "{name}");
        assert_eq!(values.last(), Some(&0.6), "{name}");
        assert_eq!(rig.value(id), 0.6, "{name}");
        rig.undo();
        assert_eq!(rig.session().document().manifest(), &before, "{name}");
    }
}

#[test]
fn an_amount_dragged_back_to_its_start_keeps_the_way_it_took() {
    let mut rig = patched();
    rig.click("Cables");
    let at = rig.at(CABLE);
    let up = at - egui::vec2(0., 20.);
    rig.record([
        (1., button(at, true)),
        (1.25, vec![Event::PointerMoved(up)]),
        (1.5, vec![Event::PointerMoved(at)]),
        (1.75, button(at, false)),
    ]);
    let values = rig.lane("c1amt");
    assert!(values.contains(&0.85), "{values:?}");
    assert_eq!(values.last(), Some(&0.75), "{values:?}");
}

#[test]
fn a_cable_drawn_in_the_matrix_records_its_jacks_and_its_depth() {
    let mut rig = patched();
    rig.click("Matrix");
    let at = rig.at("LFO out → Osc pitch, unpatched");
    rig.record(sweep(at));
    let near = |values: Vec<f64>, wanted: f64| {
        let last = *values.last().unwrap();
        assert!((last - wanted).abs() < 1e-6, "{values:?} for {wanted}");
    };
    near(rig.lane("c2src"), 1. / JACK);
    near(rig.lane("c2dst"), 4. / JACK);
    let depth = rig.lane("c2amt");
    assert!(depth.contains(&0.85), "{depth:?}");
    near(depth, 0.6);
    assert!(rig.offered().contains(&rig.index("atten1")));
}

#[test]
fn cable_depths_and_attenuators_open_the_menu_of_their_control() {
    for (view, controls) in [
        (
            "Matrix",
            &[
                ("Atten 1 depth, +50%", "atten1"),
                ("Atten 2 depth, +50%", "atten2"),
            ][..],
        ),
        ("Cables", &[(CABLE, "c1amt")][..]),
        ("Expand", &[(CABLE, "c1amt")][..]),
    ] {
        for &(label, id) in controls {
            let mut rig = patched();
            rig.click(view);
            let index = rig.index(id);
            let at = rig.at(label);
            assert!(rig.press(at, PointerButton::Secondary).is_empty());
            assert_eq!(rig.hovered, Some(index), "{view} {id}");
            let show = rig.at("Show automation");
            assert!(rig.press(show, PointerButton::Primary).is_empty());
            let (_, device) = rig.device();
            let target = AutomationTarget::Device {
                device,
                param: index,
            };
            assert!(
                matches!(take(&rig.ctx), Some((_, Request::Show(Some(_), shown))) if shown == target),
                "{view} {id}"
            );
        }
    }
}

#[test]
fn step_types_and_pitches_write_their_lanes_while_they_are_drawn() {
    let mut rig = patched();
    rig.click("Sequencer");
    let before = rig.session().document().manifest().clone();
    let at = rig.at("Step 1 pitch · +0 st");
    rig.record(sweep(at));
    let pitches = rig.lane("sp1");
    assert!(pitches.iter().any(|value| *value > 0.6), "{pitches:?}");
    assert!(*pitches.last().unwrap() < 0.4, "{pitches:?}");
    rig.undo();
    assert_eq!(rig.session().document().manifest(), &before);

    rig.click("Tie");
    let step = |rig: &mut Rig, n: usize| {
        let (nodes, _) = rig.frame(vec![]);
        let name = format!("Step {n} · ");
        let node = nodes
            .iter()
            .find(|node| node.label().is_some_and(|label| label.starts_with(&name)));
        center(node.unwrap_or_else(|| panic!("no step {n}")))
    };
    let (first, second) = (step(&mut rig, 1), step(&mut rig, 2));
    rig.record([
        (2., button(first, true)),
        (2.25, vec![Event::PointerMoved(second)]),
        (2.75, button(second, false)),
    ]);
    // The first step is a tie from the press on, the second from the moment it is reached.
    let tie = f64::from(rig.value("st1"));
    assert!((tie - 2. / 3.).abs() < 1e-6, "{tie}");
    for (id, beat) in [("st1", 2.), ("st2", 2.25)] {
        assert_eq!(rig.lane(id).len(), 3, "{id}: {:?}", rig.points(id));
        assert_eq!(rig.points(id)[0], (beat, 0.), "{id}");
        for (point, beat) in rig.points(id)[1..].iter().zip([beat, 2.75]) {
            assert_eq!(point.0, beat, "{id}");
            assert!((point.1 - tie).abs() < 1e-6, "{id}: {point:?}");
        }
    }
    rig.undo();
    assert_eq!(rig.session().document().manifest(), &before);
}
