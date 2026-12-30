// SPDX-License-Identifier: AGPL-3.0-only
//! A held rack or Rhythm control must be heard like the edit that its release saves.

use ndms_engine::{
    EffectId, EffectTarget, EffectTouch, NodeId, RackAddress, RackControl, Renderer,
};
use ndms_racks::{Chain, Child, EmbeddedSample, MacroMapping, Payload, RackKind, RackState};
use ndms_session::RhythmEdit;
use serde_json::{Value, json};

use super::super::child::{ChildAddress, Context as PageContext, Editors, PageMode};
use super::audition::{button, escape};
use super::{
    Action, Command, DesktopTest, DeviceKind, Duration, Event, Instant, Language, Modifiers,
    ProjectDocument, ProjectSession, RackEdit, egui,
};
use crate::control_automation::Request;
use crate::devices_editor::{Card, DeviceEditor, rack_macros, take_effect_previews};

const TRACK: NodeId = NodeId::Track(0);
const EFFECT_RACK: &str = "Audio Effect Rack";

fn child(kind: i32) -> Child {
    Child {
        kind,
        ..Child::default()
    }
}

fn mapping(chain: i32, device: i32, parameter: i32, max: f32) -> MacroMapping {
    MacroMapping {
        macro_index: 0,
        chain,
        device,
        parameter,
        min: 0.,
        max,
        curve: 0,
    }
}

fn rack(kind: RackKind, chain: Chain, device: i32) -> RackState {
    // The macro drives a second chain, so the first one keeps the values that are edited here.
    let trigger = if kind == RackKind::Drum { 38 } else { -1 };
    let mapped = Chain {
        name: "Mapped".into(),
        trigger,
        // Another pitch keeps the MIDI rack from merging the two chains' notes.
        transpose: 12,
        ..chain.clone()
    };
    RackState {
        chains: vec![
            Chain {
                name: "Lead".into(),
                ..chain
            },
            mapped,
        ],
        mappings: vec![mapping(1, device, 0, 1.)],
        macro_values: [0.5; 8],
        ..RackState::empty(kind)
    }
}

fn keys() -> RackState {
    RackState {
        mono: true,
        glide: 0.2,
        ..rack(
            RackKind::Instrument,
            Chain {
                instrument: child(0),
                midi: vec![child(4)],
                ..Chain::default()
            },
            -2,
        )
    }
}

fn kit() -> RackState {
    rack(
        RackKind::Drum,
        Chain {
            trigger: 36,
            instrument: child(0),
            decay: 0.6,
            ..Chain::default()
        },
        -2,
    )
}

fn outer() -> RackState {
    let voice = Child {
        kind: 4,
        payload: Payload::Rack(Box::new(kit())),
        ..Child::default()
    };
    rack(
        RackKind::Instrument,
        Chain {
            instrument: voice,
            ..Chain::default()
        },
        -2,
    )
}

fn insert() -> RackState {
    let mut state = rack(
        RackKind::Audio,
        Chain {
            effects: vec![child(4)],
            velocity: [0, 90],
            ..Chain::default()
        },
        -2,
    );
    state.dry_wet = 0.5;
    state
}

fn midi() -> RackState {
    rack(
        RackKind::Midi,
        Chain {
            midi: vec![child(4)],
            ..Chain::default()
        },
        -1000,
    )
}

/// The device under test on the first track, which is the only one that sounds.
fn song(place: Place) -> ProjectDocument {
    let mut document = ProjectDocument::new();
    let mut store = |state: &RackState| {
        let (next, path) = document
            .with_plugin_state(&state.encode().unwrap())
            .unwrap();
        document = next;
        json!(path)
    };
    let mut track = json!({"type":1,"name":"Under test","instrument":{"kind":0},
        "devices":[{"builtinKind":4}],
        "midiClips":[{"startBeat":0,"lengthBeats":16,"notes":[
            {"pitch":36,"start":0,"length":1.5,"velocity":0.8},
            {"pitch":38,"start":0.75,"length":1,"velocity":0.7},
            {"pitch":36,"start":2.25,"length":1,"velocity":0.6}]}]});
    let mut master = json!([]);
    match place {
        Place::Keys => track["instrument"] = json!({"kind":3,"state":store(&keys())}),
        Place::Kit => track["instrument"] = json!({"kind":4,"state":store(&kit())}),
        Place::Nested => track["instrument"] = json!({"kind":3,"state":store(&outer())}),
        Place::Insert => {
            track["devices"] = json!([{"builtinKind":5,"state":store(&insert())}]);
        }
        Place::Midi => track["midiEffects"] = json!([{"kind":6,"state":store(&midi())}]),
        Place::Rhythm => {
            track["instrument"] = json!({"kind":12});
            track["devices"] = json!([{"builtinKind":1}]);
        }
        Place::Master => master = json!([{"builtinKind":5,"state":store(&insert())}]),
    }
    document
        .with_manifest(
            json!({"formatVersion":39,"master":{"devices":master},"tracks":[track,
            {"type":1,"name":"Other","instrument":{"kind":0},"devices":[{"builtinKind":4}]}]}),
        )
        .unwrap()
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Place {
    Keys,
    Kit,
    Nested,
    Insert,
    Midi,
    Rhythm,
    Master,
}

pub(super) fn open(place: Place, path: &[&str]) -> DesktopTest {
    let mut test = DesktopTest::with_project(song(place));
    test.app.settings.current.language = Language::English;
    if place == Place::Rhythm {
        let track = test.session().track_id(0).unwrap();
        test.dispatch(vec![Action::PanelCommands(
            test.session().stamp(),
            vec![Command::EditRhythm {
                track,
                edit: RhythmEdit::AddVoiceFx { voice: 0, kind: 4 },
            }],
        )]);
    }
    if place == Place::Master {
        let workspace = test.app.workspace.as_mut().unwrap();
        workspace.arrangement.master_selected = true;
    }
    let mut docked = true;
    for label in path {
        test.open_control(label);
        if docked && test.app.device_editor.detached_target().is_some() {
            // The rack stays in the dock below its windows. Leave only the window on screen.
            docked = false;
            test.until_visible("Dock device editor");
            test.dispatch(vec![Action::SelectTrack(test.other_track)]);
        }
    }
    test
}

/// Scroll the numbered field or bar into the window and return its settled center.
pub(super) fn reveal(test: &mut DesktopTest, label: &str) -> egui::Pos2 {
    let mut last = egui::Pos2::ZERO;
    let deadline = Instant::now() + Duration::from_secs(3);
    for _ in 0..1000 {
        let (tree, _) = test.frame(vec![]);
        let named = |name: &str| {
            name == label
                || name
                    .strip_prefix(label)
                    .is_some_and(|r| r.starts_with(": "))
        };
        let Some((_, node)) = tree.nodes.iter().find(|(_, node)| {
            node.label().is_some_and(named)
                && (node.numeric_value().is_some() || node.role() == egui::accesskit::Role::Slider)
        }) else {
            // Rack details arrive from a worker.
            if Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
                continue;
            }
            let names: Vec<_> = tree.nodes.iter().filter_map(|(_, n)| n.label()).collect();
            panic!("Missing {label:?} in {names:?}")
        };
        let bounds = node.bounds().unwrap();
        let at = egui::pos2(
            ((bounds.x0 + bounds.x1) * 0.5) as f32,
            ((bounds.y0 + bounds.y1) * 0.5) as f32,
        );
        if at.y > 780. {
            test.frame(vec![
                Event::PointerMoved(egui::pos2(at.x, 500.)),
                Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0., -60.),
                    modifiers: Modifiers::NONE,
                },
            ]);
        } else if at == last {
            return at;
        }
        last = at;
    }
    panic!("{label:?} stayed outside the window at {last:?}");
}

fn frame(test: &mut DesktopTest, events: Vec<Event>) -> (Vec<Action>, Vec<EffectTouch>) {
    let (_, actions) = test.frame(events);
    let touches = take_effect_previews(&test.ctx, test.session());
    (actions, touches)
}

/// Press, move and rest. The last frame's touches are what playback keeps hearing.
fn hold(test: &mut DesktopTest, from: egui::Pos2, to: egui::Pos2) -> Vec<EffectTouch> {
    let mut touches = Vec::new();
    for events in [
        vec![Event::PointerMoved(from), button(from, true)],
        vec![Event::PointerMoved(to)],
        vec![],
    ] {
        let (actions, values) = frame(test, events);
        match actions.first() {
            None => {}
            Some(Action::PanelCommands(_, commands)) => panic!("saved while held: {commands:?}"),
            // The lane display follows the control that is touched. It changes no project data.
            Some(Action::ControlAutomation(_, Request::Follow(_))) if actions.len() == 1 => {}
            Some(_) => panic!("another action while held"),
        }
        touches = values;
    }
    touches
}

pub(super) fn play(document: &ProjectDocument, touches: &[EffectTouch]) -> Vec<[f32; 2]> {
    let mut renderer = Renderer::prepare(document, 48_000).unwrap();
    for &(target, parameter, value) in touches {
        let index = renderer
            .effect_parameter_previews()
            .position(|(id, index, range)| {
                id == target && index == parameter && range.contains(&value)
            })
            .unwrap_or_else(|| panic!("{target:?} {parameter} is not playing"));
        renderer.set_effect_parameter_preview(index, Some(value));
    }
    let mut output = vec![[0.; 2]; 64_000];
    for block in output.chunks_mut(128) {
        renderer.process(block);
    }
    output
}

fn cancel(test: &mut DesktopTest, to: egui::Pos2, name: &str) {
    for events in [escape(), vec![button(to, false)]] {
        let (actions, touches) = frame(test, events);
        assert!(actions.is_empty() && touches.is_empty(), "{name}: Esc");
    }
}

fn check(place: Place, path: &[&str], label: &str, target: EffectTarget, parameter: u32) {
    let name = format!("{place:?} {path:?} {label:?}");
    let mut test = open(place, path);
    let undo_before = test.session().can_undo();
    let original = test.session().document().clone();
    let from = reveal(&mut test, label);
    let to = from + egui::vec2(24., 0.);

    let held = hold(&mut test, from, to);
    assert_eq!(held.len(), 1, "{name}: {held:?}");
    assert_eq!((held[0].0, held[0].1), (target, parameter), "{name}");
    // Instrument and MIDI panels finish a drag after Escape, on a track as in a rack.
    if path
        .last()
        .is_some_and(|last| last.ends_with("Dedicated device editor"))
        && matches!(place, Place::Keys)
    {
        test = open(place, path);
        reveal(&mut test, label);
    } else {
        cancel(&mut test, to, &name);
    }
    assert_eq!(test.session().can_undo(), undo_before);

    let held = hold(&mut test, from, to);
    let (actions, _) = frame(&mut test, vec![button(to, false)]);
    assert_eq!(actions.len(), 1, "{name}");
    test.dispatch(actions);
    let saved = test.session().document().clone();
    let heard = play(&original, &held);
    assert!(heard == play(&saved, &[]), "{name}: held and saved differ");
    // Some controls only matter to notes or modes that this song does not use.
    if !matches!(label, "Glide" | "Swing" | "Rack selector" | "selector") {
        assert!(heard != play(&original, &[]), "{name}: the hold was silent");
    }

    let edited = saved.manifest().clone();
    test.dispatch(vec![Action::Undo]);
    assert_eq!(test.session().document().manifest(), original.manifest());
    test.dispatch(vec![Action::Redo]);
    assert_eq!(test.session().document().manifest(), &edited, "{name}");
}

pub(super) fn at(rack: RackAddress, control: RackControl) -> EffectTarget {
    EffectTarget::RackControl {
        node: TRACK,
        rack,
        control,
    }
}

#[test]
fn instrument_rack_controls_are_heard_while_held() {
    use RackControl::*;
    let settings = ["Instrument Rack", "Rack settings"];
    let chain = ["Instrument Rack", "Lead", "Chain settings"];
    let macros = ["Instrument Rack", "Macros", "Macro 1"];
    let rack = |control| at(RackAddress::Instrument, control);
    check(Place::Keys, &settings, "Rack gain", rack(Volume), 0);
    check(Place::Keys, &settings, "Glide", rack(Glide), 0);
    check(Place::Keys, &chain, "Chain gain", rack(Gain(0)), 0);
    check(Place::Keys, &chain, "Chain pan", rack(Pan(0)), 0);
    check(Place::Keys, &macros, "Macro value", rack(Macro), 0);
    check(Place::Keys, &macros, "Macro level", rack(Macro), 0);
}

#[test]
fn drum_rack_controls_are_heard_while_held_at_both_levels() {
    use RackControl::*;
    for (place, address, base) in [
        (Place::Kit, RackAddress::Instrument, &["Drum Rack"][..]),
        (
            Place::Nested,
            RackAddress::Drum(0),
            &[
                "Instrument Rack",
                "Lead",
                "Drum Rack: Dedicated device editor",
            ][..],
        ),
    ] {
        let rack = |control| at(address, control);
        for (label, control) in [
            ("Chain gain", Gain(0)),
            ("Pad tune", Tune(0)),
            ("Pad decay", Decay(0)),
            ("Rack gain", Volume),
        ] {
            let mut path = base.to_vec();
            if label == "Rack gain" {
                path.push("Rack settings");
            }
            check(place, &path, label, rack(control), 0);
        }
        let mut path = base.to_vec();
        path.extend(["Macro", "Macro 1"]);
        check(place, &path, "Macro value", rack(Macro), 0);
    }
    let rack = |control| at(RackAddress::Instrument, control);
    check(Place::Kit, &["Drum Rack"], "Swing", rack(Swing), 0);
    check(Place::Kit, &["Drum Rack"], "Humanize", rack(Humanize), 0);
}

#[test]
fn effect_and_midi_rack_controls_are_heard_while_held() {
    use RackControl::*;
    let audio = |control| at(RackAddress::Audio(0), control);
    let settings = ["Audio Effect Rack", "Rack settings"];
    let chain = ["Audio Effect Rack", "Lead", "Chain settings"];
    let macros = ["Audio Effect Rack", "Macros", "Macro 1"];
    for (label, control) in [
        ("Rack gain", Volume),
        ("Dry/Wet", DryWet),
        ("Rack selector", Selector),
    ] {
        check(Place::Insert, &settings, label, audio(control), 0);
    }
    let zones = ["Audio Effect Rack", "Select ranges"];
    check(Place::Insert, &zones, "selector", audio(Selector), 0);
    check(Place::Insert, &chain, "Chain gain", audio(Gain(0)), 0);
    check(Place::Insert, &chain, "Chain pan", audio(Pan(0)), 0);
    check(Place::Insert, &macros, "Macro level", audio(Macro), 0);

    let midi = |control| at(RackAddress::Midi(0), control);
    let chain = ["MIDI Effect Rack", "Lead", "Chain settings"];
    let macros = ["MIDI Effect Rack", "Macros", "Macro 1"];
    let scale = VelocityScale(0);
    check(Place::Midi, &chain, "Velocity scale", midi(scale), 0);
    check(Place::Midi, &chain, "Transpose", midi(Transpose(0)), 0);
    check(Place::Midi, &macros, "Macro value", midi(Macro), 0);
}

#[test]
fn master_rack_controls_and_devices_are_heard_while_held() {
    use RackControl::*;
    let rack = RackAddress::Audio(0);
    let node = NodeId::Master;
    let control = |control| EffectTarget::RackControl {
        node,
        rack,
        control,
    };
    let settings = [EFFECT_RACK, "Rack settings"];
    let chain = [EFFECT_RACK, "Lead", "Chain settings"];
    let macros = [EFFECT_RACK, "Macros", "Macro 1"];
    check(Place::Master, &settings, "Rack gain", control(Volume), 0);
    check(Place::Master, &settings, "Dry/Wet", control(DryWet), 0);
    check(Place::Master, &chain, "Chain gain", control(Gain(0)), 0);
    check(Place::Master, &macros, "Macro level", control(Macro), 0);

    let child = EffectTarget::Rack {
        host: EffectId {
            node,
            slot: Some(0),
        },
        child: ndms_racks::HostedEffectAddress {
            drum: None,
            chain: 0,
            slot: 0,
        },
    };
    for editor in ["Utility", "Utility: Device parameters"] {
        let path = [EFFECT_RACK, "Lead", editor];
        check(Place::Master, &path, "Gain", child, 0);
    }
    let editor = "Utility: Dedicated device editor";
    let mut test = open(Place::Master, &[EFFECT_RACK, "Lead", editor]);
    test.until_visible("Balance C");
    test.until_visible("Dock device editor");
}

#[test]
fn rack_instruments_and_midi_devices_are_heard_while_held() {
    use RackControl::{Instrument, Midi};
    let rack = |control| at(RackAddress::Instrument, control);
    let slot = Midi { chain: 0, slot: 0 };
    let lead = ["Instrument Rack", "Lead"];
    let inline = [&lead[..], &["Synth"]].concat();
    let window = [&lead[..], &["Synth: Device parameters"]].concat();
    let gui = [&lead[..], &["Synth: Dedicated device editor"]].concat();
    for path in [&inline, &window] {
        // The name in Synth.cpp:66 at ea4778c2.
        check(Place::Keys, path, "Cutoff", rack(Instrument(0)), 5);
    }
    check(Place::Keys, &gui, "Cutoff", rack(Instrument(0)), 5);
    let inline = [&lead[..], &["Velocity"]].concat();
    let window = [&lead[..], &["Velocity: Device parameters"]].concat();
    let gui = [&lead[..], &["Velocity: Dedicated device editor"]].concat();
    for path in [&inline, &window, &gui] {
        check(Place::Keys, path, "Drive", rack(slot), 0);
    }
    check(
        Place::Midi,
        &["MIDI Effect Rack", "Lead", "Velocity"],
        "Drive",
        at(RackAddress::Midi(0), slot),
        0,
    );
}

#[test]
fn rhythm_voice_effects_are_heard_while_held() {
    let target = EffectTarget::RhythmVoice {
        track: 0,
        voice: 0,
        slot: 0,
    };
    // Nota counts the voice's effects on the tab, RhythmInstrumentCard.cs line 364.
    let row = ["Rhythm", "FX 1", "Utility"];
    let window = [
        &row[..],
        &[
            "Utility: Open this device in a separate window",
            "Device parameters",
        ],
    ]
    .concat();
    for path in [&row[..], &window] {
        check(Place::Rhythm, path, "Gain", target, 0);
    }
}

/// An edit from elsewhere ends the hold instead of saving over the new revision.
#[test]
fn a_held_rack_control_drops_out_when_the_project_changes() {
    let mut test = open(Place::Keys, &["Instrument Rack", "Macros", "Macro 1"]);
    let from = reveal(&mut test, "Macro value");
    let to = from + egui::vec2(24., 0.);
    assert_eq!(hold(&mut test, from, to).len(), 1);
    let track = test.session().track_id(1).unwrap();
    test.dispatch(vec![Action::PanelCommands(
        test.session().stamp(),
        vec![Command::SetVolume { track, value: 0.25 }],
    )]);
    let edited: Value = test.session().document().manifest().clone();
    for events in [
        vec![Event::PointerMoved(to + egui::vec2(8., 0.))],
        vec![button(to, false)],
    ] {
        let (actions, touches) = frame(&mut test, events);
        assert!(actions.is_empty() && touches.is_empty());
    }
    assert_eq!(test.session().document().manifest(), &edited);
}

/// Every number and graph on the panel of a chain's instrument or MIDI device.
fn panels_send_the_values_they_save(stage: DeviceKind, kinds: &[i32]) {
    sweep_panels(stage, kinds, false, None);
}

/// The same panels on a device of its own on a track, where Nota writes the engine as they move.
fn track_panels_send_the_values_they_save(stage: DeviceKind, kinds: &[i32]) {
    sweep_panels(stage, kinds, true, None);
}

/// With `pages`, only what these buttons add to the panel.
fn sweep_panels(stage: DeviceKind, kinds: &[i32], track: bool, pages: Option<&[&str]>) {
    let mut missing = Vec::new();
    for &kind in kinds {
        let mut state = keys();
        match stage {
            DeviceKind::Midi => state.chains[0].midi = vec![child(kind)],
            _ => {
                state.chains[0].instrument = child(kind);
                state.chains[0].sampler = (kind == 1).then(|| EmbeddedSample {
                    root: 60,
                    loop_enabled: true,
                    channels: 1,
                    frames: 9_600,
                    sample_rate: 48_000.,
                    samples: (0..9_600).map(|i| (i as f32 * 0.05).sin()).collect(),
                });
            }
        }
        let target = match stage {
            DeviceKind::Midi => RackControl::Midi { chain: 0, slot: 0 },
            _ => RackControl::Instrument(0),
        };
        let target = match stage {
            _ if !track => at(RackAddress::Instrument, target),
            DeviceKind::Midi => EffectTarget::Midi { track: 0, slot: 0 },
            _ => EffectTarget::Instrument { track: 0 },
        };
        let new = || {
            if track {
                Panel::on_track(stage, kind)
            } else {
                Panel::new(stage, &state)
            }
        };
        let name = format!("{stage:?} {kind}");
        let (mut seen, mut known) = (0, Vec::new());
        // Every button may be a tab. Its own command, if any, never reaches this session.
        let mut panel = new();
        assert!(panel.draw(vec![]).2, "{name} has a panel");
        let mut tabs = panel.tabs();
        if let Some(pages) = pages {
            tabs.retain(|(label, _)| pages.contains(&label.as_str()));
            assert_eq!(tabs.len(), pages.len(), "{name}: {tabs:?}");
            if !pages.is_empty() {
                known = panel.handles();
            }
        }
        let first = pages.is_none_or(<[_]>::is_empty).then_some(None);
        for tab in first.into_iter().chain(tabs.into_iter().map(Some)) {
            let mut panel = new();
            panel.settle();
            if let Some((_, at)) = tab {
                panel.commands(vec![Event::PointerMoved(at), button(at, true)]);
                panel.commands(vec![button(at, false)]);
            }
            for handle in panel.handles() {
                // A cable between two Consort jacks exists only once it is dropped.
                let jack = kind == 15
                    && ["· output", "· input"]
                        .iter()
                        .any(|j| handle.label.contains(j));
                if jack || known.contains(&handle) {
                    continue;
                }
                known.push(handle.clone());
                for from in handle.points {
                    for by in [egui::vec2(18., -14.), egui::vec2(-18., 14.)] {
                        let label = &handle.label;
                        let (early, held, mut saved) = panel.drag(from, from + by);
                        // Let go, the Twin's pad drops Z for a quarter of a second and then
                        // saves (TwinViews.cs:28,91-103 at ea4778c2).
                        if label.starts_with("Expression pad") {
                            saved.extend((0..3).flat_map(|_| panel.commands(vec![])));
                        }
                        if !saved_values(&early).is_empty() {
                            missing.push(format!("{name} {label:?} saved while held"));
                        }
                        for (index, value) in saved_values(&saved) {
                            if stage == DeviceKind::Instrument
                                && !ndms_instruments::supports_live_parameter(kind, index)
                            {
                                continue;
                            }
                            seen += 1;
                            if !held.contains(&(target, index as u32, value)) {
                                missing
                                    .push(format!("{name} {label:?} {index} = {value}: {held:?}"));
                            }
                        }
                    }
                }
            }
        }
        eprintln!("{name}: {seen} saved values");
        if seen == 0 {
            missing.push(format!("{name}: nothing was dragged"));
        }
    }
    missing.sort();
    missing.dedup();
    assert!(
        missing.is_empty(),
        "{} missing: {missing:#?}",
        missing.len()
    );
}

#[test]
fn synth_and_wavetable_panels_in_a_rack_send_the_values_they_save() {
    panels_send_the_values_they_save(DeviceKind::Instrument, &[0, 5, 13, 18]);
}

#[test]
fn sample_and_modeled_panels_in_a_rack_send_the_values_they_save() {
    panels_send_the_values_they_save(DeviceKind::Instrument, &[1, 2, 17]);
}

#[test]
fn analog_panels_in_a_rack_send_the_values_they_save() {
    panels_send_the_values_they_save(DeviceKind::Instrument, &[6, 7, 8, 14]);
}

#[test]
fn operator_and_consort_panels_in_a_rack_send_the_values_they_save() {
    panels_send_the_values_they_save(DeviceKind::Instrument, &[9, 15]);
}

#[test]
fn grain_and_flux_panels_in_a_rack_send_the_values_they_save() {
    panels_send_the_values_they_save(DeviceKind::Instrument, &[10, 11]);
}

#[test]
fn keys_panel_in_a_rack_sends_the_values_it_saves() {
    panels_send_the_values_they_save(DeviceKind::Instrument, &[16]);
}

#[test]
fn midi_panels_in_a_rack_send_the_values_they_save() {
    panels_send_the_values_they_save(DeviceKind::Midi, &[0, 1, 2, 3, 4, 5]);
}

#[test]
fn synth_and_wavetable_panels_on_a_track_send_the_values_they_save() {
    track_panels_send_the_values_they_save(DeviceKind::Instrument, &[0, 5, 13]);
}

#[test]
fn sample_panels_on_a_track_send_the_values_they_save() {
    track_panels_send_the_values_they_save(DeviceKind::Instrument, &[1, 10, 17]);
}

#[test]
fn modeled_and_vector_panels_on_a_track_send_the_values_they_save() {
    track_panels_send_the_values_they_save(DeviceKind::Instrument, &[2, 11]);
}

/// Twin's pages one by one: its panel is too large to sweep again behind each of its buttons.
#[test]
fn twin_panel_on_a_track_sends_the_values_it_saves() {
    sweep_panels(DeviceKind::Instrument, &[18], true, Some(&[]));
}

#[test]
fn twin_sound_pages_on_a_track_send_the_values_they_save() {
    let pages = ["Osc", "Filter"];
    sweep_panels(DeviceKind::Instrument, &[18], true, Some(&pages));
}

#[test]
fn twin_envelope_and_lfo_pages_on_a_track_send_the_values_they_save() {
    let pages = ["Env", "LFO"];
    sweep_panels(DeviceKind::Instrument, &[18], true, Some(&pages));
}

#[test]
fn twin_effect_and_voice_pages_on_a_track_send_the_values_they_save() {
    let pages = ["FX", "Seq", "Voice", "Matrix"];
    sweep_panels(DeviceKind::Instrument, &[18], true, Some(&pages));
}

#[test]
fn analog_panels_on_a_track_send_the_values_they_save() {
    track_panels_send_the_values_they_save(DeviceKind::Instrument, &[6, 7, 8, 14]);
}

#[test]
fn operator_and_consort_panels_on_a_track_send_the_values_they_save() {
    track_panels_send_the_values_they_save(DeviceKind::Instrument, &[9, 15]);
}

#[test]
fn keys_and_rhythm_panels_on_a_track_send_the_values_they_save() {
    track_panels_send_the_values_they_save(DeviceKind::Instrument, &[12, 16]);
}

#[test]
fn midi_panels_on_a_track_send_the_values_they_save() {
    track_panels_send_the_values_they_save(DeviceKind::Midi, &[0, 1, 2, 3, 4, 5]);
}

fn saved_values(commands: &[Command]) -> Vec<(usize, f32)> {
    let mut values = Vec::new();
    for command in commands {
        if let Command::EditRack {
            edit:
                RackEdit::SetDeviceParameters { values: list, .. }
                | RackEdit::EditSampler { values: list, .. },
            ..
        } = command
        {
            values.extend(list);
        }
        match command {
            &Command::SetDeviceParameter { index, value, .. } => {
                values.push((index, value as f32));
            }
            Command::EditRhythm {
                edit: RhythmEdit::SetParameters { values: list },
                ..
            } => values.extend(list),
            _ => {}
        }
    }
    values
}

/// One device page without the surrounding window, so that nothing is scrolled out of reach.
struct Panel {
    ctx: egui::Context,
    session: ProjectSession,
    address: ChildAddress,
    track: Option<Box<DeviceEditor>>,
    _samples: Option<tempfile::TempDir>,
    aurora: crate::devices_editor::aurora::Editor,
    grain: crate::devices_editor::grain::Editor,
    sampler: crate::devices_editor::sampler::Editor,
    mosaic: crate::devices_editor::mosaic::Editor,
}

impl Panel {
    fn new(stage: DeviceKind, state: &RackState) -> Self {
        let ctx = crate::devices_editor::tests::test_context();
        ctx.enable_accesskit();
        let (document, path) = ProjectDocument::new()
            .with_plugin_state(&state.encode().unwrap())
            .unwrap();
        let manifest = json!({"formatVersion":39,"tracks":[
            {"type":1,"instrument":{"kind":3,"state":path}}]});
        Self {
            ctx,
            session: ProjectSession::new(document.with_manifest(manifest).unwrap()),
            address: ChildAddress::Rack {
                outer_chain: None,
                chain: 0,
                stage,
                slot: 0,
            },
            track: None,
            _samples: None,
            aurora: Default::default(),
            grain: Default::default(),
            sampler: Default::default(),
            mosaic: Default::default(),
        }
    }

    fn on_track(stage: DeviceKind, kind: i32) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("held.nota");
        std::fs::create_dir_all(root.join("samples")).unwrap();
        ndms_media::Audio {
            sample_rate: 48_000,
            frames: (0..9_600)
                .map(|i| [(i as f32 * 0.05).sin() * 0.5; 2])
                .collect(),
        }
        .write_wav(&root.join("samples/tone.wav"))
        .unwrap();
        let track = match stage {
            DeviceKind::Midi => {
                json!({"type":1,"instrument":{"kind":0},"midiEffects":[{"kind":kind}]})
            }
            _ if kind == 1 => json!({"type":1,"instrument":{"kind":1,
                "sampler":{"sample":"samples/tone.wav","loop":true}}}),
            _ => json!({"type":1,"instrument":{"kind":kind}}),
        };
        let manifest = json!({"formatVersion":39,"tracks":[track]});
        std::fs::write(root.join("project.json"), manifest.to_string()).unwrap();
        Self {
            session: ProjectSession::new(ProjectDocument::open(&root).unwrap()),
            track: Some(Box::default()),
            _samples: Some(temp),
            ..Self::new(stage, &keys())
        }
    }

    fn draw_track(&mut self, events: Vec<Event>) -> (egui::FullOutput, Vec<Command>, bool) {
        let ChildAddress::Rack { stage, .. } = self.address else {
            unreachable!()
        };
        let editor = self.track.as_mut().unwrap();
        let session = &self.session;
        let tracks = session.document().manifest()["tracks"].as_array().unwrap();
        let track = session.track_id(0).unwrap();
        let chain = crate::devices_editor::Chain {
            session,
            track,
            tracks,
            node: &tracks[0],
            len: 1,
            language: Language::English,
        };
        let card = Card {
            id: session.device_id(track, stage, 0).unwrap(),
            stage,
            slot: 0,
            value: match stage {
                DeviceKind::Midi => &tracks[0]["midiEffects"][0],
                _ => &tracks[0]["instrument"],
            },
        };
        editor.refresh_device(session, Some(track), Some(card.id));
        let mut commands = Vec::new();
        let input = page_input(&self.ctx, events);
        let output = self.ctx.run(input, |ctx| {
            commands.clear();
            egui::CentralPanel::default().show(ctx, |ui| {
                editor.card_body(ui, card, chain, &mut commands, Default::default());
            });
        });
        (output, commands, true)
    }

    fn draw(&mut self, events: Vec<Event>) -> (egui::FullOutput, Vec<Command>, bool) {
        if self.track.is_some() {
            return self.draw_track(events);
        }
        let tracks = self.session.document().manifest()["tracks"]
            .as_array()
            .unwrap();
        let chain = crate::devices_editor::Chain {
            session: &self.session,
            track: self.session.track_id(0).unwrap(),
            tracks,
            node: &tracks[0],
            len: 1,
            language: Language::English,
        };
        let parent = Card {
            id: self
                .session
                .device_id(chain.track, DeviceKind::Instrument, 0)
                .unwrap(),
            stage: DeviceKind::Instrument,
            slot: 0,
            value: &tracks[0]["instrument"],
        };
        let page = self.address.resolve(parent, chain).expect("rack child");
        let mut commands = Vec::new();
        let input = page_input(&self.ctx, events);
        let output = self.ctx.run(input, |ctx| {
            commands.clear();
            egui::CentralPanel::default().show(ctx, |ui| {
                page.show(
                    ui,
                    PageMode::Gui,
                    PageContext {
                        address: self.address,
                        chain,
                        parent,
                        effect_request: &mut None,
                        meters: None,
                    },
                    &mut commands,
                    Editors {
                        aurora: &mut self.aurora,
                        grain: &mut self.grain,
                        sampler: &mut self.sampler,
                        mosaic: &mut self.mosaic,
                        playhead: 0.0,
                    },
                );
            });
        });
        (output, commands, page.has_gui())
    }

    fn commands(&mut self, events: Vec<Event>) -> Vec<Command> {
        self.draw(events).1
    }

    fn settle(&mut self) -> Vec<(egui::accesskit::NodeId, egui::accesskit::Node)> {
        self.draw(vec![]);
        let output = self.draw(vec![]).0;
        output.platform_output.accesskit_update.unwrap().nodes
    }

    fn tabs(&mut self) -> Vec<(String, egui::Pos2)> {
        self.settle()
            .iter()
            .filter(|(_, node)| node.role() == egui::accesskit::Role::Button && !node.is_disabled())
            .filter_map(|(_, node)| {
                let label = node.label().unwrap_or_default().to_owned();
                Some((label, rect(node)?.center()))
            })
            .collect()
    }

    fn drag(&mut self, from: egui::Pos2, to: egui::Pos2) -> Drag {
        let mut early = self.commands(vec![Event::PointerMoved(from), button(from, true)]);
        early.extend(self.commands(vec![Event::PointerMoved(to)]));
        take_effect_previews(&self.ctx, &self.session);
        early.extend(self.commands(vec![]));
        let held = take_effect_previews(&self.ctx, &self.session);
        let mut saved = self.commands(vec![button(to, false)]);
        saved.extend(self.commands(vec![Event::PointerMoved(egui::Pos2::ZERO)]));
        // The pressure of a Twin pad falls back before the gesture is saved.
        for _ in 0..4 {
            saved.extend(self.commands(vec![]));
        }
        take_effect_previews(&self.ctx, &self.session);
        (early, held, saved)
    }

    /// Numbers by their center, and a few places on every graph.
    fn handles(&mut self) -> Vec<Handle> {
        self.settle()
            .iter()
            .filter(|(_, node)| !node.is_disabled())
            .filter_map(|(_, node)| {
                let rect = rect(node)?;
                use egui::accesskit::Role;
                let points = match node.role() {
                    Role::Unknown if rect.width() > 48. => (1..16)
                        .flat_map(|x| (0..5).map(move |y| (x as f32 / 16., 0.1 + y as f32 / 5.)))
                        .map(|(x, y)| rect.min + egui::vec2(x, y) * rect.size())
                        .collect(),
                    Role::Unknown | Role::Slider | Role::SpinButton | Role::Button => {
                        vec![rect.center()]
                    }
                    _ => return None,
                };
                Some(Handle {
                    label: node.label().unwrap_or_default().to_owned(),
                    points,
                })
            })
            .collect()
    }
}

fn page_input(ctx: &egui::Context, events: Vec<Event>) -> egui::RawInput {
    let size = egui::vec2(520., 3000.);
    egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
        time: Some(ctx.input(|input| input.time) + 0.1),
        events,
        ..Default::default()
    }
}

type Drag = (Vec<Command>, Vec<ndms_engine::EffectTouch>, Vec<Command>);

#[derive(Clone, PartialEq)]
struct Handle {
    label: String,
    points: Vec<egui::Pos2>,
}

fn rect(node: &egui::accesskit::Node) -> Option<egui::Rect> {
    let bounds = node.bounds()?;
    Some(egui::Rect::from_min_max(
        egui::pos2(bounds.x0 as f32, bounds.y0 as f32),
        egui::pos2(bounds.x1 as f32, bounds.y1 as f32),
    ))
}

#[test]
fn a_racks_macros_are_found_wherever_the_rack_stands() {
    for place in [
        Place::Keys,
        Place::Kit,
        Place::Insert,
        Place::Midi,
        Place::Master,
    ] {
        let document = song(place);
        let session = ProjectSession::new(document.clone());
        let track = session.track_id(0).unwrap();
        let rack = match place {
            Place::Insert => session.device_id(track, DeviceKind::Audio, 0),
            Place::Midi => session.device_id(track, DeviceKind::Midi, 0),
            Place::Master => session.master_audio_device_id(0),
            _ => session.device_id(track, DeviceKind::Instrument, 0),
        };
        let target = rack_macros(&session, rack.unwrap()).unwrap();
        let held = play(&document, &[(target, 0, 0.9)]);
        assert!(held != play(&document, &[]), "{place:?}: {target:?}");
    }
}
