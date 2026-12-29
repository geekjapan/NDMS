// SPDX-License-Identifier: AGPL-3.0-only
// Expected rows and ranges come from Nota ModularView.cs 1064-1260 at ea4778c2.

use super::{ProjectSession, Surface, accesskit, egui, json, pointer, project};
use ndms_session::Command;

fn song() -> ProjectSession {
    let modulators: Vec<_> = (0..7)
        .map(|kind| json!({"id": kind, "kind": kind}))
        .collect();
    ProjectSession::new(project(json!([
        {"type": 0, "name": "Drum bus", "modulators": modulators,
         "devices": [{"name": "Gain", "builtinKind": 4}],
         "cvLinks": [{"source": 4, "device": 0, "param": 0}]}
    ])))
}

fn track_diagram(session: &ProjectSession) -> Surface {
    let mut canvas = Surface::new(session);
    canvas.click(session, "Track diagram");
    canvas.frame(session, vec![]);
    // Seven wide nodes need more room than the window has.
    canvas.click(session, "Fit");
    canvas.frame(session, vec![]);
    canvas
}

impl Surface {
    pub(super) fn enter(
        &mut self,
        session: &ProjectSession,
        name: &str,
        value: f64,
    ) -> Vec<Command> {
        let request = accesskit::ActionRequest {
            action: accesskit::Action::SetValue,
            target: self.node(name).0,
            data: Some(accesskit::ActionData::NumericValue(value)),
        };
        self.frame(session, vec![egui::Event::AccessKitActionRequest(request)])
            .commands
    }

    fn key(&mut self, session: &ProjectSession, key: egui::Key) -> Vec<Command> {
        let press = egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        self.frame(session, vec![press]).commands
    }
}

fn apply(session: &mut ProjectSession, commands: &[Command]) {
    assert_eq!(commands.len(), 1, "{commands:?}");
    session.apply(session.stamp(), commands).unwrap();
}

#[test]
fn f0317_every_modulator_value_can_be_changed_on_its_node() {
    let mut session = song();
    let original = session.document().manifest().clone();
    let mut canvas = track_diagram(&session);
    // The control, the value to enter, the field in the song and its new value.
    let numbers = [
        (0, "LFO 0 · Rate", 2.0, "rateSyncBeats", 2.0),
        (0, "LFO 0 · Depth", 25.0, "depth", 0.25),
        (0, "LFO 0 · Phase", 90.0, "phase", 0.25),
        (1, "Envelope 1 · Attack", 30.0, "attack", 30.0),
        (1, "Envelope 1 · Release", 400.0, "release", 400.0),
        (1, "Envelope 1 · Depth", 50.0, "depth", 0.5),
        (2, "MIDI→CV 2 · Smooth", 80.0, "attack", 80.0),
        (2, "MIDI→CV 2 · Depth", 75.0, "depth", 0.75),
        (3, "ADSR 3 · Attack", 1500.0, "attack", 1500.0),
        (3, "ADSR 3 · Decay", 90.0, "decay", 90.0),
        (3, "ADSR 3 · Sustain", 40.0, "sustain", 0.4),
        (3, "ADSR 3 · Release", 3000.0, "release", 3000.0),
        (3, "ADSR 3 · Depth", 10.0, "depth", 0.1),
        (4, "Macro 4 · Macro", 35.0, "depth", 0.35),
        (5, "Math 5 · Gain", 1.5, "depth", 1.5),
        (5, "Math 5 · Offset", -0.25, "mathOffset", -0.25),
    ];
    let mut edits = 0;
    for (index, name, entered, field, stored) in numbers {
        let commands = canvas.enter(&session, name, entered);
        apply(&mut session, &commands);
        canvas.frame(&session, vec![]);
        let row = &session.document().manifest()["tracks"][0]["modulators"][index];
        assert_eq!(row[field], stored, "{name}");
        assert_eq!(canvas.node(name).1.numeric_value(), Some(entered));
        edits += 1;
    }
    for (index, name, field, stored) in [
        (0, "LFO 0 · Sqr", "waveform", json!(3)),
        (0, "LFO 0 · Sync", "tempoSync", json!(false)),
        (2, "MIDI→CV 2 · Note", "waveform", json!(2)),
    ] {
        let commands = canvas.click(&session, name).commands;
        apply(&mut session, &commands);
        canvas.frame(&session, vec![]);
        let row = &session.document().manifest()["tracks"][0]["modulators"][index];
        assert_eq!(row[field], stored);
        edits += 1;
    }
    // A free LFO shows its rate in hertz.
    let commands = canvas.enter(&session, "LFO 0 · Rate", 7.5);
    apply(&mut session, &commands);
    let row = &session.document().manifest()["tracks"][0]["modulators"][0];
    assert_eq!(
        (&row["rateHz"], &row["rateSyncBeats"]),
        (&json!(7.5), &json!(2.0))
    );

    canvas.frame(&session, vec![]);
    canvas.click(&session, "Math 5 · Operation");
    canvas.frame(&session, vec![]);
    let commands = canvas.click(&session, "Multiply").commands;
    apply(&mut session, &commands);
    let row = &session.document().manifest()["tracks"][0]["modulators"][5];
    assert_eq!(row["waveform"], 2);

    for _ in 0..edits + 2 {
        session.undo(session.stamp()).unwrap();
    }
    assert_eq!(*session.document().manifest(), original);
}

#[test]
fn f0317_the_bin_and_the_delete_key_remove_a_modulator() {
    let mut session = song();
    let original = session.document().manifest().clone();
    let mut canvas = track_diagram(&session);
    let ids = |session: &ProjectSession| -> Vec<_> {
        let track = &session.document().manifest()["tracks"][0];
        let rows = track["modulators"].as_array().unwrap().iter();
        rows.map(|row| row["id"].as_i64().unwrap()).collect()
    };
    let commands = canvas.click(&session, "Delete Macro 4").commands;
    apply(&mut session, &commands);
    canvas.frame(&session, vec![]);
    assert_eq!(ids(&session), [0, 1, 2, 3, 5, 6]);
    // Its cable goes with it.
    assert_eq!(
        session.document().manifest()["tracks"][0]["cvLinks"],
        json!([])
    );

    // The key needs a clicked node.
    assert!(canvas.key(&session, egui::Key::Delete).is_empty());
    let header = canvas.bounds("Scope 6").left_center() + egui::vec2(12.0, 0.0);
    let header = canvas.studio.routing.canvas_transform * header;
    for events in [vec![pointer(header, true)], vec![pointer(header, false)]] {
        let moved = egui::Event::PointerMoved(header);
        canvas.frame(&session, [vec![moved], events].concat());
    }
    let commands = canvas.key(&session, egui::Key::Delete);
    apply(&mut session, &commands);
    canvas.frame(&session, vec![]);
    assert_eq!(ids(&session), [0, 1, 2, 3, 5]);

    session.undo(session.stamp()).unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(*session.document().manifest(), original);
}

#[test]
fn f0317_a_locked_diagram_changes_no_modulator() {
    let session = song();
    let mut canvas = track_diagram(&session);
    canvas.editable = false;
    canvas.frame(&session, vec![]);
    assert!(canvas.enter(&session, "Macro 4 · Macro", 35.0).is_empty());
    assert!(canvas.click(&session, "LFO 0 · Sqr").commands.is_empty());
    assert!(canvas.click(&session, "Delete Macro 4").commands.is_empty());
}
