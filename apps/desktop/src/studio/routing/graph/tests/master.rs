// SPDX-License-Identifier: AGPL-3.0-only

use ndms_session::{Command, CvEdit, CvOwner, TrackId};

use super::{ProjectSession, Surface, accesskit, json, project};

fn song() -> ProjectSession {
    let document = project(json!([
        {"type":0, "name":"Bass", "modulators":[{"id":1, "kind":0}],
         "devices":[{"name":"Bass Gain", "builtinKind":4}]}
    ]));
    let mut manifest = document.manifest().clone();
    manifest["master"]["modulators"] = json!([{"id":3, "kind":4}]);
    manifest["master"]["devices"] = json!([
        {"name":"Glue Gain", "builtinKind":4, "params":[-7.0, 0.0]},
        {"name":"Last Gain", "builtinKind":4}
    ]);
    ProjectSession::new(document.with_manifest(manifest).unwrap())
}

fn diagram(session: &ProjectSession) -> Surface {
    let mut canvas = Surface::new(session);
    canvas.selected = Some(TrackId::MASTER);
    canvas.click(session, "Track diagram");
    canvas.frame(session, vec![]);
    canvas
}

// ModularView.cs:444-528 draws the Master from its source to its output with its modulators.
#[test]
fn f0317_the_master_has_a_track_diagram() {
    let session = song();
    let mut canvas = diagram(&session);
    for name in [
        "Master",
        "Glue Gain",
        "Last Gain",
        "Master · Output",
        "Macro 3",
    ] {
        assert!(canvas.shows(name), "{name}");
    }
    for name in ["Bass · Input", "Bass Gain", "LFO 1"] {
        assert!(!canvas.shows(name), "{name}");
    }
    let left = |name: &str| canvas.bounds(name).left();
    assert!(left("Master") < left("Glue Gain"));
    assert!(left("Last Gain") < left("Master · Output"));
    assert!(canvas.bounds("Macro 3").top() > canvas.bounds("Glue Gain").bottom());

    canvas.selected = session.track_id(0);
    canvas.frame(&session, vec![]);
    canvas.frame(&session, vec![]);
    assert!(canvas.shows("Bass Gain") && !canvas.shows("Glue Gain"));
}

#[test]
fn f0317_the_master_diagram_edits_its_chain() {
    let mut session = song();
    let original = session.document().manifest().clone();
    let mut canvas = diagram(&session);
    let names = |session: &ProjectSession| {
        session.document().manifest()["master"]["devices"]
            .as_array()
            .unwrap()
            .iter()
            .map(|device| device["name"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };

    let bypass = canvas.click(&session, "Bypass Glue Gain").commands;
    session.apply(session.stamp(), &bypass).unwrap();
    canvas.frame(&session, vec![]);
    assert_eq!(
        canvas.node("Bypass Glue Gain").1.toggled(),
        Some(accesskit::Toggled::True)
    );

    canvas.click(&session, "Order Glue Gain");
    canvas.frame(&session, vec![]);
    let order = canvas.click(&session, "Move later").commands;
    session.apply(session.stamp(), &order).unwrap();
    assert_eq!(names(&session), ["Last Gain", "Glue Gain"]);
    canvas.frame(&session, vec![]);

    canvas.click(&session, "Actions Last Gain");
    canvas.frame(&session, vec![]);
    let removal = canvas.click(&session, "Remove").commands;
    session.apply(session.stamp(), &removal).unwrap();
    assert_eq!(names(&session), ["Glue Gain"]);

    for _ in 0..3 {
        session.undo(session.stamp()).unwrap();
    }
    assert_eq!(session.document().manifest(), &original);
}

#[test]
fn f0317_a_master_modulator_is_edited_and_connected_in_its_diagram() {
    let mut session = song();
    let mut canvas = diagram(&session);
    let depth = canvas.enter(&session, "Macro 3 · Macro", 25.0);
    session.apply(session.stamp(), &depth).unwrap();
    assert_eq!(
        session.document().manifest()["master"]["modulators"][0]["depth"],
        0.25
    );
    canvas.frame(&session, vec![]);

    canvas.patch(
        &session,
        "Macro 3 · CV out",
        "Glue Gain · CV parameter input",
    );
    canvas.frame(&session, vec![]);
    let link = canvas.click(&session, "Gain").commands;
    assert!(matches!(
        link.as_slice(),
        [Command::EditCv {
            edit: CvEdit::Connect { .. }
        }]
    ));
    session.apply(session.stamp(), &link).unwrap();
    canvas.frame(&session, vec![]);
    assert!(session.cv_link(CvOwner::Master, 0).is_some());

    let removal = canvas.click(&session, "Delete Macro 3").commands;
    session.apply(session.stamp(), &removal).unwrap();
    let master = &session.document().manifest()["master"];
    assert_eq!(master["modulators"], json!([]));
    assert_eq!(master["cvLinks"], json!([]));
}

// A click on a Master node selects the Master as a click on a track's node selects the track.
#[test]
fn f0317_the_overview_and_the_picker_select_the_master() {
    let session = song();
    let mut canvas = Surface::new(&session);
    let input = canvas.click(&session, "Glue Gain");
    assert!(input.select_master && input.select_track.is_none());

    let picker = canvas
        .tree
        .nodes
        .iter()
        .find(|(_, node)| node.role() == accesskit::Role::ComboBox)
        .map(|(id, _)| *id)
        .unwrap();
    let click = |target| {
        eframe::egui::Event::AccessKitActionRequest(accesskit::ActionRequest {
            action: accesskit::Action::Click,
            target,
            data: None,
        })
    };
    canvas.frame(&session, vec![click(picker)]);
    canvas.frame(&session, vec![]);
    let picked = canvas
        .tree
        .nodes
        .iter()
        .filter(|(_, node)| node.label() == Some("Master"))
        .map(|(id, _)| *id)
        .next_back()
        .unwrap();
    assert!(canvas.frame(&session, vec![click(picked)]).select_master);
}
