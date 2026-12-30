// SPDX-License-Identifier: AGPL-3.0-only
//! The Master's cards take a dropped effect at the same places as a track's cards.
//! Nota: DeviceChainView.Drop.cs:86-140 and DeviceInsertService.Place.

use eframe::egui::{Event, Modifiers, PointerButton, Pos2, RawInput, pos2, vec2};
use ndms_project::ProjectDocument;
use serde_json::json;

use super::*;
use crate::devices_editor::DeviceEditor;
use crate::settings::Language;

/// What a drop leaves: the chain and the question that is asked first.
type Outcome = Result<(Vec<Value>, Option<&'static str>), String>;

fn song() -> ProjectSession {
    let devices = json!([
        {"builtinKind":3,"params":[],"bypassed":false},
        {"builtinKind":5,"bypassed":false},
        {"builtinKind":2,"params":[],"bypassed":false},
    ]);
    let automation =
        json!([{"target":3,"deviceIndex":2,"paramIndex":0,"points":[{"beat":0.,"value":0.5}]}]);
    let manifest = json!({
        "formatVersion":39,
        "tracks":[{"type":0,"name":"Track","devices":devices,"automation":automation}],
        "master":{"devices":devices,"automation":automation},
    });
    ProjectSession::new(ProjectDocument::new().with_manifest(manifest).unwrap())
}

fn owner(session: &ProjectSession, master: bool) -> TrackId {
    if master {
        TrackId::MASTER
    } else {
        session.track_id(0).unwrap()
    }
}

/// Both owners store the same 32-bit values, but not always with the same digits.
fn singles(value: &mut Value) {
    match value {
        Value::Number(number) => *value = json!(number.as_f64().unwrap() as f32),
        Value::Array(items) => items.iter_mut().for_each(singles),
        Value::Object(fields) => fields.values_mut().for_each(singles),
        _ => {}
    }
}

/// Save the drop, check its history, and describe the chain that it leaves.
fn land(source: &Source, target: Target, master: bool) -> Outcome {
    let mut session = song();
    let request = Request {
        stamp: session.stamp(),
        source: source.clone(),
        target: match target {
            Target::Track {
                scene, placement, ..
            } => Target::Track {
                track: owner(&session, master),
                scene,
                placement,
            },
            target => target,
        },
    };
    let plan = request.plan(&session)?;
    let before = session.document().manifest().clone();
    session.apply_manual(plan.stamp, &plan.commands).unwrap();
    let after = session.document().manifest().clone();
    let node = if master {
        assert_eq!(after["tracks"], before["tracks"]);
        &after["master"]
    } else {
        assert_eq!(after["master"], before["master"]);
        &after["tracks"][0]
    };
    let mut rows = node["devices"].as_array().unwrap().clone();
    rows.push(node["automation"].clone());
    rows.iter_mut().for_each(singles);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &after);
    Ok((rows, plan.confirmation))
}

/// Every different result of dropping an equalizer somewhere on the chain, from left to right.
fn sweep(master: bool) -> Vec<Outcome> {
    let session = song();
    let track = owner(&session, master);
    let ctx = Context::default();
    crate::theme::install_offscreen(&ctx, false);
    let mut editor = DeviceEditor::default();
    let mut frame = |events: Vec<Event>| {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(2400., 400.))),
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut commands = Vec::new();
                editor.show_dock(ui, &session, Some(track), Language::English, &mut commands);
                assert!(commands.is_empty(), "{commands:?}");
            });
        });
    };
    let button = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    // Outside the panel, so that the press touches no control.
    let away = pos2(2399., 399.);
    let mut outcomes: Vec<Outcome> = Vec::new();
    for step in 0..145 {
        let at = pos2(8. + 16. * step as f32, 130.);
        frame(vec![Event::PointerMoved(away), button(away, true)]);
        let drag = Drag {
            stamp: session.stamp(),
            source: Source::Builtin(DeviceKind::Audio, 1),
        };
        egui::DragAndDrop::set_payload(&ctx, drag);
        frame(vec![Event::PointerMoved(at)]);
        frame(vec![button(at, false)]);
        let Some(request) = Request::take(&ctx) else {
            continue;
        };
        let outcome = land(&request.source, request.target, master);
        if outcomes.last() != Some(&outcome) {
            outcomes.push(outcome);
        }
    }
    outcomes
}

#[test]
fn an_effect_lands_between_or_replaces_master_cards_like_track_cards() {
    let [track, master] = [false, true].map(sweep);
    assert_eq!(master, track);
    let kinds: Vec<_> = track
        .iter()
        .map(|outcome| {
            outcome.as_ref().ok().map(|(rows, _)| {
                rows.iter()
                    .filter_map(|row| row["builtinKind"].as_f64())
                    .map(|kind| kind as i32)
                    .collect::<Vec<_>>()
            })
        })
        .collect();
    for expected in [
        Some(vec![1, 3, 5, 2]),
        Some(vec![1, 5, 2]),
        Some(vec![3, 1, 5, 2]),
        // DeviceInsertService.Place (506-519) replaces any card, including a rack.
        Some(vec![3, 1, 2]),
        Some(vec![3, 5, 1, 2]),
        Some(vec![3, 5, 1]),
        Some(vec![3, 5, 2, 1]),
    ] {
        assert!(kinds.contains(&expected), "{expected:?} in {kinds:?}");
    }
}

#[test]
fn presets_and_plugins_land_on_the_master_at_their_card() {
    let preset = ndms_session::preset::factory_catalog()
        .iter()
        .find(|row| row.kind == DeviceKind::Audio && row.placement_patch().is_some())
        .unwrap();
    let id = PluginId::Vst2(42);
    let plugin = Source::Plugin(DeviceKind::Audio, id, "Fixture".into());
    let state = ndms_plugins::PluginState::from_bytes(id, vec![0, 1, 2]).unwrap();
    let plugin_preset = Source::PluginPreset {
        stage: DeviceKind::Audio,
        plugin_name: "Fixture".into(),
        preset_name: "Saved fixture".into(),
        state: Arc::new(state),
    };
    let patch = preset.placement_patch().unwrap();
    let user = Source::User(patch, "Mine".into());
    for source in [Source::Factory(preset), user, plugin, plugin_preset] {
        for placement in [
            Placement::Insert(0),
            Placement::Insert(2),
            Placement::Insert(3),
            Placement::End,
            Placement::Replace(0),
            Placement::Replace(2),
        ] {
            let target = Target::Track {
                track: TrackId::MASTER,
                scene: 0,
                placement,
            };
            let [track, master] = [false, true].map(|master| land(&source, target, master));
            assert!(track.is_ok(), "{track:?}");
            assert_eq!(master, track);
            if matches!(placement, Placement::End) {
                assert_eq!(land(&source, Target::Master, true), track);
            }
        }
    }
}

#[test]
fn a_custom_effect_and_other_stages_do_not_land_on_a_master_card() {
    for source in [
        Source::Builtin(DeviceKind::Audio, 28),
        Source::Builtin(DeviceKind::Midi, 0),
        Source::Builtin(DeviceKind::Instrument, 0),
    ] {
        let target = Target::Track {
            track: TrackId::MASTER,
            scene: 0,
            placement: Placement::Insert(1),
        };
        assert!(land(&source, target, true).is_err());
    }
}
