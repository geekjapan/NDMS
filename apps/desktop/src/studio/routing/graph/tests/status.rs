// SPDX-License-Identifier: AGPL-3.0-only

use super::{Surface, egui, json, pointer, project};
use ndms_session::ProjectSession;

fn shows(graph: &Surface, text: &str) -> bool {
    graph.tree.nodes.iter().any(|(_, node)| {
        node.label().is_some_and(|label| label.contains(text))
            || node.value().is_some_and(|value| value.contains(text))
    })
}

// One small song per signal keeps every jack inside the visible diagram.
fn audio() -> ProjectSession {
    ProjectSession::new(project(json!([
        {"type":0, "name":"Source"},
        {"type":0, "name":"Sink", "devices":[{"name":"Compressor", "builtinKind":1}]},
        {"type":2, "name":"Room", "returnIndex":0}
    ])))
}

fn midi() -> ProjectSession {
    ProjectSession::new(project(json!([
        {"type":1, "name":"Keys"},
        {"type":1, "name":"Lead", "instrument":{"kind":0,"name":"Voice"}, "midiFromTracks":[9]},
        {"type":0, "name":"Sink"}
    ])))
}

fn cv() -> ProjectSession {
    ProjectSession::new(project(json!([
        {"type":0, "name":"Source", "modulators":[{"id":1,"kind":4}]},
        {"type":0, "name":"Other", "modulators":[{"id":2,"kind":5}]}
    ])))
}

// Nota ModularView.GlobalMidi.cs, lines 12-19: every output says where its cable goes.
#[test]
fn every_patch_output_says_where_its_cable_goes() {
    for (session, from, expected) in [
        (
            audio(),
            "Source · Output · Main out",
            "another track’s audio input",
        ),
        (
            audio(),
            "Source · Output · Send out",
            "a return track’s audio input",
        ),
        (
            audio(),
            "Source · Output · Sidechain out",
            "the sidechain input",
        ),
        (
            midi(),
            "Keys · Input · MIDI out",
            "another instrument’s MIDI input",
        ),
        (cv(), "Macro 1 · CV out", "Drag to a CV input"),
    ] {
        let mut graph = Surface::new(&session);
        let from = graph.bounds(from).center();
        for events in [
            vec![egui::Event::PointerMoved(from)],
            vec![pointer(from, true)],
            vec![egui::Event::PointerMoved(from + egui::vec2(24.0, 12.0))],
            vec![egui::Event::PointerMoved(from + egui::vec2(48.0, 24.0))],
        ] {
            graph.frame(&session, events);
        }
        assert!(shows(&graph, expected), "{expected}");
    }
}

// Nota ModularView.GlobalRouting.cs, lines 99-170, GlobalMidi.cs, line 32, and
// GlobalCv.cs, lines 67-72.
#[test]
fn a_refused_cable_says_why_until_the_next_press() {
    const LOOP: &str = "This connection would make an audio loop.";
    const MAIN: &str = "Connect Main to another track’s audio input or to Master.";
    const SEND: &str = "Connect Send to a return track’s audio input.";
    let refused = |session: &ProjectSession, cables: &[(&str, &str, &str)]| {
        for (from, to, expected) in cables {
            let mut graph = Surface::new(session);
            assert!(graph.patch(session, from, to).is_empty(), "{from} → {to}");
            graph.frame(session, vec![]);
            assert!(shows(&graph, expected), "{from} → {to}");
        }
    };
    refused(
        &audio(),
        &[
            (
                "Source · Output · Main out",
                "Compressor · Sidechain in",
                MAIN,
            ),
            (
                "Source · Output · Main out",
                "Source · Input · Audio in",
                LOOP,
            ),
            (
                "Source · Output · Send out",
                "Sink · Input · Audio in",
                SEND,
            ),
            ("Room · Output · Send out", "Room · Input · Audio in", LOOP),
            (
                "Source · Output · Sidechain out",
                "Sink · Input · Audio in",
                "Connect Sidechain to the sidechain input of a device on another track.",
            ),
        ],
    );
    refused(
        &midi(),
        &[
            (
                "Keys · Input · MIDI out",
                "Sink · Input · Audio in",
                "Connect MIDI to another instrument’s MIDI input.",
            ),
            (
                "Keys · Input · MIDI out",
                "Voice · MIDI in",
                "This instrument has a missing MIDI source.",
            ),
        ],
    );
    refused(
        &cv(),
        &[(
            "Macro 1 · CV out",
            "Math 2 · CV A in",
            "This input takes CV from another modulator on the same track.",
        )],
    );

    let session = audio();
    let mut graph = Surface::new(&session);
    let from = graph.bounds("Source · Output · Main out").center();
    let empty = from + egui::vec2(24.0, 40.0);
    assert!(graph.drag(&session, from, empty).is_empty());
    graph.frame(&session, vec![]);
    assert!(shows(&graph, "Connection cancelled."));

    let connected = graph.patch(
        &session,
        "Source · Output · Main out",
        "Sink · Input · Audio in",
    );
    assert_eq!(connected.len(), 1);
    graph.frame(&session, vec![]);
    assert!(!shows(&graph, "Connection cancelled."));
}
